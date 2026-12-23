mod app;
mod discord;
mod media;
mod model;
mod qr;
mod state;
mod terminal;
mod ui;
mod voice;

use std::env;
use std::fs::OpenOptions;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{Event, EventStream, KeyEventKind};
use futures_util::StreamExt;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::app::{App, AppAction};
use crate::discord::gateway::{GatewayCommand, run_gateway};
use crate::discord::remote_auth::run_qr_login;
use crate::discord::rest::{DiscordRest, MessagePageQuery};
use crate::discord::{clear_saved_token, config_dir, load_saved_token, save_token};
use crate::media::fetch_and_decode_media;
use crate::model::{AppEvent, AuthState};
use crate::state::{load_state, save_state};
use crate::terminal::{TuiTerminal, install_panic_hook};
use crate::voice::VoiceCoordinator;

struct CliOptions {
    demo: bool,
    ascii_qr: bool,
    logout: bool,
    show_help: bool,
}

fn parse_cli() -> CliOptions {
    let mut opts = CliOptions {
        demo: false,
        ascii_qr: false,
        logout: false,
        show_help: false,
    };
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--demo" => opts.demo = true,
            "--ascii-qr" => opts.ascii_qr = true,
            "--logout" => opts.logout = true,
            "-h" | "--help" => opts.show_help = true,
            _ => {}
        }
    }
    opts
}

fn print_help() {
    println!(
        "rustcord — Minimalist Discord Text & Voice TUI for Kitty and Ghostty\n\
         \n\
         USAGE:\n\
           rustcord [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --demo       Launch offline demo workspace (bento UI, VC toggle, audio menus)\n\
           --ascii-qr   Use Unicode half-block QR rendering instead of Kitty Graphics PNG\n\
           --logout     Clear saved Discord session token and start fresh QR login\n\
           -h, --help   Show this help message\n\
         \n\
         KEYBINDINGS:\n\
           Shift + ← / →     Switch bento boxes (DMs, Servers, Chat, Members)\n\
           Shift + ↑ / ↓     Move between DMs and Servers on the left rail\n\
           ↑ / ↓ + Enter     Navigate/select items (in Chat: Enter/i composes, r replies, @+Tab mentions)\n\
           Shift + S         Open Search Bar popup for the focused bento box\n\
           Shift + P         Toggle inline Image & GIF support for visible chat ([/] to cycle)\n\
           Shift + Z         Zoom / enlarge the selected image or GIF in a full lightbox\n\
           Shift + O         Open Audio Levels (Input & Output volume) sub-menu\n\
           Shift + A         Open rotational Mic & Speaker device sub-menu\n\
           Shift + V         Toggle right panel between VC Members and Server Members\n\
           Shift/Ctrl + M/D  Mute microphone / Deafen audio in voice chat\n\
           Shift/Ctrl + L    Disconnect from current voice channel\n\
           Shift/Ctrl + Q    Save state & quit"
    );
}

fn init_file_logging() {
    let Ok(dir) = config_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let log_path = dir.join("rustcord.log");
    let Ok(file) = OpenOptions::new().create(true).append(true).open(log_path) else {
        return;
    };
    let _ = tracing_subscriber::fmt()
        .with_writer(file)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("rustcord=info")),
        )
        .try_init();
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = parse_cli();
    if cli.show_help {
        print_help();
        return Ok(());
    }

    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    if cli.logout {
        clear_saved_token()?;
    }

    init_file_logging();
    install_panic_hook();

    let persisted = load_state();
    let mut tui = TuiTerminal::enter(cli.ascii_qr)?;
    let mut app = App::new(tui.caps.clone(), cli.demo, persisted);

    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<AppEvent>();
    let mut auth_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut gateway_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut gateway_cmd_tx: Option<mpsc::UnboundedSender<GatewayCommand>> = None;
    let mut rest_client: Option<Arc<DiscordRest>> = None;

    let init_in = app
        .audio_devices
        .current_input()
        .map(|d| d.id.clone())
        .unwrap_or_else(|| "default".into());
    let init_out = app
        .audio_devices
        .current_output()
        .map(|d| d.id.clone())
        .unwrap_or_else(|| "default".into());
    let mut voice_coordinator = VoiceCoordinator::new(
        init_in,
        init_out,
        app.input_volume_pct,
        app.output_volume_pct,
    );

    if !cli.demo {
        match load_saved_token() {
            Ok(Some(token)) => {
                info!("loaded saved session token");
                let actions = app.handle_event(AppEvent::Auth(AuthState::Authenticated { token }));
                execute_actions(
                    actions,
                    &app,
                    &event_tx,
                    &mut auth_task,
                    &mut gateway_task,
                    &mut gateway_cmd_tx,
                    &mut rest_client,
                    &mut voice_coordinator,
                );
            }
            _ => {
                let tx = event_tx.clone();
                auth_task = Some(tokio::spawn(async move {
                    run_qr_login(tx).await;
                }));
            }
        }
    }

    let mut term_events = EventStream::new();
    let mut gif_ticker = tokio::time::interval(Duration::from_millis(160));
    let mut should_quit = false;

    while !should_quit {
        tui.begin_sync()?;
        let mut draw_out = ui::DrawOutput::default();
        tui.terminal.draw(|frame| {
            draw_out = ui::draw(frame, &app);
        })?;
        app.visible_chat_rows = draw_out.visible_chat_rows;

        if let Some((fingerprint, png_bytes, area)) = draw_out.qr {
            let _ = tui.clear_media_graphics();
            let _ = tui.draw_qr_graphics(
                &fingerprint,
                &png_bytes,
                area.x,
                area.y,
                area.width,
                area.height,
            );
        } else {
            let _ = tui.clear_qr_graphics();
            if !draw_out.media.is_empty() {
                let _ = tui.sync_media_graphics(&draw_out.media);
            } else {
                let _ = tui.clear_media_graphics();
            }
        }
        tui.end_sync()?;

        tokio::select! {
            _ = gif_ticker.tick() => {
                let _ = app.tick_media_animation();
            }
            maybe_ev = term_events.next() => {
                let Some(Ok(ev)) = maybe_ev else {
                    break;
                };
                match ev {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let actions = app.handle_key(key);
                        if actions.iter().any(|a| matches!(a, AppAction::Quit)) {
                            execute_actions(
                                actions,
                                &app,
                                &event_tx,
                                &mut auth_task,
                                &mut gateway_task,
                                &mut gateway_cmd_tx,
                                &mut rest_client,
                                &mut voice_coordinator,
                            );
                            should_quit = true;
                        } else {
                            execute_actions(
                                actions,
                                &app,
                                &event_tx,
                                &mut auth_task,
                                &mut gateway_task,
                                &mut gateway_cmd_tx,
                                &mut rest_client,
                                &mut voice_coordinator,
                            );
                        }
                    }
                    Event::Resize(_, _) => {
                        let _ = tui.clear_qr_graphics();
                        let _ = tui.clear_media_graphics();
                    }
                    _ => {}
                }
            }
            maybe_app_ev = event_rx.recv() => {
                let Some(ev) = maybe_app_ev else {
                    break;
                };

                match &ev {
                    AppEvent::VoiceStateUpdated(vs) => {
                        if app.current_user.as_ref().map(|u| u.id.as_str()) == Some(vs.user_id.as_str()) {
                            if vs.channel_id.is_some() && !vs.session_id.is_empty() {
                                voice_coordinator.on_own_session_id(vs.session_id.clone(), &event_tx);
                            }
                        }
                    }
                    AppEvent::VoiceServerUpdated(info) => {
                        voice_coordinator.on_voice_server_update(info.clone(), &event_tx);
                    }
                    AppEvent::VoiceDisconnected(_) => {
                        let guild_id = app.voice_state.guild_id().map(ToString::to_string);
                        if let Some(tx) = gateway_cmd_tx.as_ref() {
                            let _ = tx.send(GatewayCommand::UpdateVoiceState {
                                guild_id,
                                channel_id: None,
                                self_mute: false,
                                self_deaf: false,
                            });
                        }
                    }
                    AppEvent::Auth(AuthState::Authenticated { token }) => {
                        if let Err(err) = save_token(token) {
                            warn!(error = %err, "could not persist session token");
                        }
                    }
                    _ => {}
                }

                let actions = app.handle_event(ev);
                if actions.iter().any(|a| matches!(a, AppAction::Quit)) {
                    should_quit = true;
                } else {
                    execute_actions(
                        actions,
                        &app,
                        &event_tx,
                        &mut auth_task,
                        &mut gateway_task,
                        &mut gateway_cmd_tx,
                        &mut rest_client,
                        &mut voice_coordinator,
                    );
                }
            }
        }
    }

    // Persist last placement, audio devices, and audio levels on shutdown.
    if !app.demo_mode {
        let _ = save_state(&app.snapshot_persisted_state());
    }

    voice_coordinator.disconnect();
    if let Some(tx) = gateway_cmd_tx {
        let _ = tx.send(GatewayCommand::Shutdown);
    }
    if let Some(h) = auth_task {
        h.abort();
    }
    if let Some(h) = gateway_task {
        h.abort();
    }
    tui.restore()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_actions(
    actions: Vec<AppAction>,
    app: &App,
    event_tx: &mpsc::UnboundedSender<AppEvent>,
    auth_task: &mut Option<tokio::task::JoinHandle<()>>,
    gateway_task: &mut Option<tokio::task::JoinHandle<()>>,
    gateway_cmd_tx: &mut Option<mpsc::UnboundedSender<GatewayCommand>>,
    rest_client: &mut Option<Arc<DiscordRest>>,
    voice_coordinator: &mut VoiceCoordinator,
) {
    for action in actions {
        match action {
            AppAction::Quit => {}
            AppAction::RefreshQr => {
                if let Some(h) = auth_task.take() {
                    h.abort();
                }
                let tx = event_tx.clone();
                *auth_task = Some(tokio::spawn(async move {
                    run_qr_login(tx).await;
                }));
            }
            AppAction::OpenBrowser { url } => {
                if let Err(err) = crate::discord::captcha::open_in_browser(&url) {
                    let _ = event_tx.send(AppEvent::ErrorNotice(format!(
                        "Could not open browser: {err} (open URL manually)"
                    )));
                }
            }
            AppAction::StartLiveSession { token } => {
                if let Some(h) = auth_task.take() {
                    h.abort();
                }
                if let Some(h) = gateway_task.take() {
                    h.abort();
                }
                match DiscordRest::new(token.clone()) {
                    Ok(client) => *rest_client = Some(Arc::new(client)),
                    Err(err) => {
                        let _ = event_tx.send(AppEvent::ErrorNotice(format!(
                            "REST client init failed: {err}"
                        )));
                    }
                }
                let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
                *gateway_cmd_tx = Some(cmd_tx);
                let tx = event_tx.clone();
                *gateway_task = Some(tokio::spawn(async move {
                    run_gateway(token, cmd_rx, tx).await;
                }));
            }
            AppAction::LoadMessages { channel_id } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        match client
                            .fetch_messages_page(&channel_id, MessagePageQuery::Latest { limit: 100 })
                            .await
                        {
                            Ok(page) => {
                                let _ = tx.send(AppEvent::MessagesLoaded {
                                    channel_id,
                                    messages: page.messages,
                                    reached_beginning: page.reached_beginning,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::ErrorNotice(format!(
                                    "Could not load messages: {err}"
                                )));
                            }
                        }
                    });
                }
            }
            AppAction::LoadOlderMessages {
                channel_id,
                before_id,
            } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        match client
                            .fetch_messages_page(
                                &channel_id,
                                MessagePageQuery::Before {
                                    message_id: before_id,
                                    limit: 100,
                                },
                            )
                            .await
                        {
                            Ok(page) => {
                                let _ = tx.send(AppEvent::OlderMessagesLoaded {
                                    channel_id,
                                    messages: page.messages,
                                    reached_beginning: page.reached_beginning,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::OlderMessagesLoaded {
                                    channel_id,
                                    messages: Vec::new(),
                                    reached_beginning: false,
                                });
                                let _ = tx.send(AppEvent::ErrorNotice(format!(
                                    "Could not load older history: {err}"
                                )));
                            }
                        }
                    });
                }
            }
            AppAction::LoadNewerMessages {
                channel_id,
                after_id,
            } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        match client
                            .fetch_messages_page(
                                &channel_id,
                                MessagePageQuery::After {
                                    message_id: after_id,
                                    limit: 100,
                                },
                            )
                            .await
                        {
                            Ok(page) => {
                                let _ = tx.send(AppEvent::NewerMessagesLoaded {
                                    channel_id,
                                    messages: page.messages,
                                    reached_end: page.reached_end,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::NewerMessagesLoaded {
                                    channel_id,
                                    messages: Vec::new(),
                                    reached_end: false,
                                });
                                let _ = tx.send(AppEvent::ErrorNotice(format!(
                                    "Could not load newer messages: {err}"
                                )));
                            }
                        }
                    });
                }
            }
            AppAction::JumpToMessage {
                channel_id,
                message_id,
            } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        match client
                            .fetch_messages_page(
                                &channel_id,
                                MessagePageQuery::Around {
                                    message_id: message_id.clone(),
                                    limit: 50,
                                },
                            )
                            .await
                        {
                            Ok(page) => {
                                let _ = tx.send(AppEvent::HistoricalJumpLoaded {
                                    channel_id,
                                    target_message_id: message_id,
                                    messages: page.messages,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::ErrorNotice(format!(
                                    "Jump to message failed: {err}"
                                )));
                            }
                        }
                    });
                }
            }
            AppAction::SearchHistory {
                request_id,
                scope,
                params,
            } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        let idx_tx = tx.clone();
                        match client
                            .search_messages(scope, &params, || {
                                let _ = idx_tx.send(AppEvent::SearchIndexing { request_id });
                            })
                            .await
                        {
                            Ok(res) => {
                                let _ = tx.send(AppEvent::SearchResultsLoaded {
                                    request_id,
                                    total_results: res.total_results,
                                    offset: res.offset,
                                    hits: res.hits,
                                });
                            }
                            Err(err) => {
                                let _ = tx.send(AppEvent::SearchFailed {
                                    request_id,
                                    error: err.to_string(),
                                });
                            }
                        }
                    });
                }
            }
            AppAction::SubscribeGuild {
                guild_id,
                channel_id,
            } => {
                if let Some(tx) = gateway_cmd_tx.as_ref() {
                    let _ = tx.send(GatewayCommand::SubscribeGuild {
                        guild_id,
                        channel_id,
                    });
                }
            }
            AppAction::SendMessage {
                channel_id,
                content,
                reply_to_message_id,
            } => {
                if let Some(client) = rest_client.clone() {
                    let tx = event_tx.clone();
                    tokio::spawn(async move {
                        if let Err(err) = client
                            .send_message(&channel_id, &content, reply_to_message_id.as_deref())
                            .await
                        {
                            let _ = tx.send(AppEvent::ErrorNotice(format!("Send failed: {err}")));
                        }
                    });
                }
            }
            AppAction::AckMessage {
                channel_id,
                message_id,
            } => {
                if let Some(client) = rest_client.clone() {
                    tokio::spawn(async move {
                        let _ = client.ack_message(&channel_id, &message_id).await;
                    });
                }
            }
            AppAction::JoinVoice {
                guild_id,
                channel_id,
                channel_name,
            } => {
                if let Some(user_id) = app.current_user.as_ref().map(|u| u.id.clone()) {
                    voice_coordinator.begin_join(
                        user_id,
                        guild_id.clone(),
                        channel_id.clone(),
                        channel_name,
                    );
                }
                if let Some(tx) = gateway_cmd_tx.as_ref() {
                    let _ = tx.send(GatewayCommand::UpdateVoiceState {
                        guild_id: Some(guild_id),
                        channel_id: Some(channel_id),
                        self_mute: false,
                        self_deaf: false,
                    });
                }
            }
            AppAction::LeaveVoice => {
                let guild_id = app.voice_state.guild_id().map(ToString::to_string);
                voice_coordinator.disconnect();
                if let Some(tx) = gateway_cmd_tx.as_ref() {
                    let _ = tx.send(GatewayCommand::UpdateVoiceState {
                        guild_id,
                        channel_id: None,
                        self_mute: false,
                        self_deaf: false,
                    });
                }
            }
            AppAction::UpdateVoiceFlags {
                guild_id,
                channel_id,
                self_mute,
                self_deaf,
            } => {
                voice_coordinator.set_muted(self_mute);
                voice_coordinator.set_deafened(self_deaf);
                if let Some(tx) = gateway_cmd_tx.as_ref() {
                    let _ = tx.send(GatewayCommand::UpdateVoiceState {
                        guild_id: Some(guild_id),
                        channel_id: Some(channel_id),
                        self_mute,
                        self_deaf,
                    });
                }
            }
            AppAction::ApplyAudioDevices {
                input_id,
                output_id,
            } => {
                voice_coordinator.set_devices(input_id, output_id);
            }
            AppAction::ApplyAudioLevels {
                input_volume_pct,
                output_volume_pct,
            } => {
                voice_coordinator.set_levels(input_volume_pct, output_volume_pct);
            }
            AppAction::FetchMedia { url, label, is_gif } => {
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    match fetch_and_decode_media(url.clone(), label, is_gif).await {
                        Ok(decoded) => {
                            let _ = tx.send(AppEvent::MediaLoaded {
                                url,
                                media: Arc::new(decoded),
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::MediaFailed {
                                url,
                                error: err.to_string(),
                            });
                        }
                    }
                });
            }
            AppAction::SaveState(st) => {
                if !app.demo_mode {
                    if let Err(err) = save_state(&st) {
                        warn!(error = %err, "failed to persist UI state");
                    }
                }
            }
        }
    }
}
