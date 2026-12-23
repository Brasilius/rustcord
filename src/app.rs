use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::media::{DecodedMedia, demo_animated_preview};
use crate::model::{
    ActiveChat, AppEvent, AuthState, Channel, ChannelKind, DmChannel, Guild, MediaAttachment,
    Member, Message, OnlineStatus, User, VoiceConnectionState, VoiceParticipant, VoiceStatePayload,
};
use crate::qr::QrGraphic;
use crate::state::{PersistedState, SavedChatPlacement, SavedFocus};
use crate::terminal::TerminalCapabilities;
use crate::voice::devices::AudioDeviceManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Login,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Dms,
    Servers,
    Chat,
    Members,
}

impl FocusPane {
    pub fn next(self) -> Self {
        match self {
            Self::Dms => Self::Servers,
            Self::Servers => Self::Chat,
            Self::Chat => Self::Members,
            Self::Members => Self::Dms,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Dms => Self::Members,
            Self::Servers => Self::Dms,
            Self::Chat => Self::Servers,
            Self::Members => Self::Chat,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dms => "DMs",
            Self::Servers => "Servers",
            Self::Chat => "Chat",
            Self::Members => "Members",
        }
    }

    pub fn to_saved(self) -> SavedFocus {
        match self {
            Self::Dms => SavedFocus::Dms,
            Self::Servers => SavedFocus::Servers,
            Self::Chat => SavedFocus::Chat,
            Self::Members => SavedFocus::Members,
        }
    }

    pub fn from_saved(saved: SavedFocus) -> Self {
        match saved {
            SavedFocus::Dms => Self::Dms,
            SavedFocus::Servers => Self::Servers,
            SavedFocus::Chat => Self::Chat,
            SavedFocus::Members => Self::Members,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembersView {
    ServerMembers,
    VoiceChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMenuRow {
    Microphone,
    Speaker,
}

impl AudioMenuRow {
    pub fn toggle(self) -> Self {
        match self {
            Self::Microphone => Self::Speaker,
            Self::Speaker => Self::Microphone,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioMenuState {
    pub open: bool,
    pub active_row: AudioMenuRow,
    pub preview_input_idx: usize,
    pub preview_output_idx: usize,
}

impl AudioMenuState {
    pub fn new(devices: &AudioDeviceManager) -> Self {
        Self {
            open: false,
            active_row: AudioMenuRow::Microphone,
            preview_input_idx: devices.selected_input,
            preview_output_idx: devices.selected_output,
        }
    }
}

/// Sub-menu accessed via `Shift + O` to adjust Input (Mic) & Output (Speaker) volume levels.
#[derive(Debug, Clone)]
pub struct AudioLevelsMenuState {
    pub open: bool,
    pub active_row: AudioMenuRow,
}

impl Default for AudioLevelsMenuState {
    fn default() -> Self {
        Self {
            open: false,
            active_row: AudioMenuRow::Microphone,
        }
    }
}

/// Search popup accessed via `Shift + S` to filter items in the currently focused bento box.
#[derive(Debug, Clone)]
pub struct SearchPopupState {
    pub open: bool,
    pub scope: FocusPane,
    pub query: String,
    pub selected: usize,
}

impl Default for SearchPopupState {
    fn default() -> Self {
        Self {
            open: false,
            scope: FocusPane::Chat,
            query: String::new(),
            selected: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SearchTarget {
    Dm {
        dm_idx: usize,
    },
    Guild {
        guild_idx: usize,
    },
    GuildChannel {
        guild_idx: usize,
        channel_idx: usize,
    },
    ChatMessage {
        msg_idx: usize,
    },
    Member {
        member_idx: usize,
    },
}

#[derive(Debug, Clone)]
pub struct SearchMatch {
    pub label: String,
    pub detail: String,
    pub target: SearchTarget,
}

/// Flattened row inside the bottom-left Servers bento box.
#[derive(Debug, Clone)]
pub enum ServerRow {
    GuildHeader {
        guild_idx: usize,
    },
    Channel {
        guild_idx: usize,
        channel_idx: usize,
    },
}

/// Side-effect actions produced by the pure UI/input state machine for `main.rs`
/// to execute asynchronously (network, voice, auth, media, state persistence, exit).
#[derive(Debug, Clone)]
pub enum AppAction {
    Quit,
    RefreshQr,
    OpenBrowser {
        url: String,
    },
    StartLiveSession {
        token: String,
    },
    LoadMessages {
        channel_id: String,
    },
    SubscribeGuild {
        guild_id: String,
        channel_id: String,
    },
    SendMessage {
        channel_id: String,
        content: String,
    },
    JoinVoice {
        guild_id: String,
        channel_id: String,
        channel_name: String,
    },
    LeaveVoice,
    UpdateVoiceFlags {
        guild_id: String,
        channel_id: String,
        self_mute: bool,
        self_deaf: bool,
    },
    ApplyAudioDevices {
        input_id: String,
        output_id: String,
    },
    ApplyAudioLevels {
        input_volume_pct: u16,
        output_volume_pct: u16,
    },
    FetchMedia {
        url: String,
        label: String,
        is_gif: bool,
    },
    SaveState(PersistedState),
}

pub struct App {
    pub screen: Screen,
    pub demo_mode: bool,
    pub caps: TerminalCapabilities,
    pub use_kitty_qr: bool,
    pub saved_state: PersistedState,

    // Auth / QR state
    pub auth_state: AuthState,
    pub qr_graphic: Option<QrGraphic>,

    // Discord data
    pub current_user: Option<User>,
    pub dms: Vec<DmChannel>,
    pub guilds: Vec<Guild>,
    pub messages_by_channel: HashMap<String, Vec<Message>>,
    /// channel_id -> list of participants in that voice channel
    pub voice_participants: HashMap<String, Vec<VoiceParticipant>>,

    // Navigation & layout state
    pub focus: FocusPane,
    pub chat_composing: bool,
    pub selected_dm: usize,
    pub selected_server_row: usize,
    pub selected_member: usize,
    pub active_chat: Option<ActiveChat>,
    pub chat_scroll: usize,
    pub highlighted_message_id: Option<String>,
    pub input_buffer: String,
    pub input_cursor: usize,

    // Voice & right-panel mode
    pub voice_state: VoiceConnectionState,
    pub members_view: MembersView,

    // Live TX/RX audio meters (0.0..=1.0)
    pub local_audio_level: f32,
    pub local_speaking: bool,
    pub remote_audio_level: f32,

    // Audio devices & audio volume levels (0..=200%)
    pub audio_devices: AudioDeviceManager,
    pub audio_menu: AudioMenuState,
    pub audio_levels_menu: AudioLevelsMenuState,
    pub input_volume_pct: u16,
    pub output_volume_pct: u16,

    // Search popup (`Shift + S`)
    pub search_popup: SearchPopupState,

    // Image & GIF support (default OFF, toggled via `Shift + P`)
    pub media_enabled: bool,
    pub media_cache: HashMap<String, Arc<DecodedMedia>>,
    pub media_loading: HashSet<String>,
    pub media_frame_idx: usize,
    pub selected_media_idx: usize,

    // Status banner
    pub status_message: String,
    pub status_is_error: bool,
}

impl App {
    pub fn new(caps: TerminalCapabilities, demo_mode: bool, persisted: PersistedState) -> Self {
        let mut audio_devices = AudioDeviceManager::discover();
        if let Some(saved_in) = persisted.selected_input_device_id.as_deref() {
            if let Some(idx) = audio_devices.inputs.iter().position(|d| d.id == saved_in) {
                audio_devices.selected_input = idx;
            }
        }
        if let Some(saved_out) = persisted.selected_output_device_id.as_deref() {
            if let Some(idx) = audio_devices.outputs.iter().position(|d| d.id == saved_out) {
                audio_devices.selected_output = idx;
            }
        }

        let audio_menu = AudioMenuState::new(&audio_devices);
        let use_kitty_qr = caps.supports_kitty_graphics;
        let initial_focus = FocusPane::from_saved(persisted.focus);
        let input_volume_pct = persisted.input_volume_pct.min(200);
        let output_volume_pct = persisted.output_volume_pct.min(200);

        let mut app = Self {
            screen: if demo_mode {
                Screen::Main
            } else {
                Screen::Login
            },
            demo_mode,
            caps,
            use_kitty_qr,
            saved_state: persisted,
            auth_state: AuthState::Connecting,
            qr_graphic: None,
            current_user: None,
            dms: Vec::new(),
            guilds: Vec::new(),
            messages_by_channel: HashMap::new(),
            voice_participants: HashMap::new(),
            focus: initial_focus,
            chat_composing: false,
            selected_dm: 0,
            selected_server_row: 0,
            selected_member: 0,
            active_chat: None,
            chat_scroll: 0,
            highlighted_message_id: None,
            input_buffer: String::new(),
            input_cursor: 0,
            voice_state: VoiceConnectionState::Disconnected,
            members_view: MembersView::ServerMembers,
            local_audio_level: 0.0,
            local_speaking: false,
            remote_audio_level: 0.0,
            audio_devices,
            audio_menu,
            audio_levels_menu: AudioLevelsMenuState::default(),
            input_volume_pct,
            output_volume_pct,
            search_popup: SearchPopupState::default(),
            media_enabled: false, // Explicitly OFF by default; toggled via Shift+P
            media_cache: HashMap::new(),
            media_loading: HashSet::new(),
            media_frame_idx: 0,
            selected_media_idx: 0,
            status_message: "Ready".to_string(),
            status_is_error: false,
        };

        if demo_mode {
            app.load_demo_workspace();
        }
        app
    }

    pub fn snapshot_persisted_state(&self) -> PersistedState {
        let active_chat = match &self.active_chat {
            Some(ActiveChat::Dm { channel_id, .. }) => Some(SavedChatPlacement::Dm {
                channel_id: channel_id.clone(),
            }),
            Some(ActiveChat::GuildChannel {
                guild_id,
                channel_id,
                ..
            }) => Some(SavedChatPlacement::GuildChannel {
                guild_id: guild_id.clone(),
                channel_id: channel_id.clone(),
            }),
            None => self.saved_state.active_chat.clone(),
        };

        let expanded_guild_ids = if self.guilds.is_empty() {
            self.saved_state.expanded_guild_ids.clone()
        } else {
            self.guilds
                .iter()
                .filter(|g| g.expanded)
                .map(|g| g.id.clone())
                .collect()
        };

        let selected_dm_id = self
            .dms
            .get(self.selected_dm)
            .map(|d| d.id.clone())
            .or_else(|| self.saved_state.selected_dm_id.clone());

        PersistedState {
            active_chat,
            focus: self.focus.to_saved(),
            expanded_guild_ids,
            selected_dm_id,
            selected_input_device_id: self.audio_devices.current_input().map(|d| d.id.clone()),
            selected_output_device_id: self.audio_devices.current_output().map(|d| d.id.clone()),
            input_volume_pct: self.input_volume_pct,
            output_volume_pct: self.output_volume_pct,
        }
    }

    pub fn has_modal_open(&self) -> bool {
        self.audio_menu.open || self.audio_levels_menu.open || self.search_popup.open
    }

    pub fn load_demo_workspace(&mut self) {
        self.demo_mode = true;
        self.screen = Screen::Main;
        self.current_user = Some(User {
            id: "u_me".into(),
            username: "operator".into(),
            global_name: Some("Operator".into()),
            discriminator: None,
            status: OnlineStatus::Online,
        });

        self.dms = vec![
            DmChannel {
                id: "dm_alex".into(),
                name: "Alex".into(),
                is_group: false,
                recipient_ids: vec!["u_alex".into()],
                status: OnlineStatus::Online,
                unread: true,
            },
            DmChannel {
                id: "dm_core".into(),
                name: "Rust TUI Squad".into(),
                is_group: true,
                recipient_ids: vec!["u_alex".into(), "u_maya".into(), "u_kai".into()],
                status: OnlineStatus::Online,
                unread: false,
            },
            DmChannel {
                id: "dm_maya".into(),
                name: "Maya".into(),
                is_group: false,
                recipient_ids: vec!["u_maya".into()],
                status: OnlineStatus::Idle,
                unread: false,
            },
        ];

        self.guilds = vec![
            Guild {
                id: "g_rust".into(),
                name: "Rust Systems".into(),
                expanded: true,
                channels: vec![
                    Channel {
                        id: "c_general".into(),
                        guild_id: Some("g_rust".into()),
                        name: "general".into(),
                        kind: ChannelKind::Text,
                        position: 0,
                    },
                    Channel {
                        id: "c_tui".into(),
                        guild_id: Some("g_rust".into()),
                        name: "ratatui-dev".into(),
                        kind: ChannelKind::Text,
                        position: 1,
                    },
                    Channel {
                        id: "vc_lounge".into(),
                        guild_id: Some("g_rust".into()),
                        name: "Voice Lounge".into(),
                        kind: ChannelKind::Voice,
                        position: 2,
                    },
                    Channel {
                        id: "vc_standup".into(),
                        guild_id: Some("g_rust".into()),
                        name: "Standup".into(),
                        kind: ChannelKind::Voice,
                        position: 3,
                    },
                ],
                members: vec![
                    Member {
                        user_id: "u_me".into(),
                        display_name: "Operator".into(),
                        username: "operator".into(),
                        status: OnlineStatus::Online,
                    },
                    Member {
                        user_id: "u_alex".into(),
                        display_name: "Alex".into(),
                        username: "alex_rs".into(),
                        status: OnlineStatus::Online,
                    },
                    Member {
                        user_id: "u_maya".into(),
                        display_name: "Maya".into(),
                        username: "maya".into(),
                        status: OnlineStatus::Idle,
                    },
                    Member {
                        user_id: "u_kai".into(),
                        display_name: "Kai".into(),
                        username: "kai_dev".into(),
                        status: OnlineStatus::Dnd,
                    },
                    Member {
                        user_id: "u_sam".into(),
                        display_name: "Sam".into(),
                        username: "sam".into(),
                        status: OnlineStatus::Offline,
                    },
                ],
            },
            Guild {
                id: "g_gaming".into(),
                name: "Night Owls".into(),
                expanded: false,
                channels: vec![
                    Channel {
                        id: "c_lobby".into(),
                        guild_id: Some("g_gaming".into()),
                        name: "lobby".into(),
                        kind: ChannelKind::Text,
                        position: 0,
                    },
                    Channel {
                        id: "vc_squad".into(),
                        guild_id: Some("g_gaming".into()),
                        name: "Squad Comms".into(),
                        kind: ChannelKind::Voice,
                        position: 1,
                    },
                ],
                members: vec![
                    Member {
                        user_id: "u_me".into(),
                        display_name: "Operator".into(),
                        username: "operator".into(),
                        status: OnlineStatus::Online,
                    },
                    Member {
                        user_id: "u_kai".into(),
                        display_name: "Kai".into(),
                        username: "kai_dev".into(),
                        status: OnlineStatus::Online,
                    },
                ],
            },
        ];

        self.voice_participants.insert(
            "vc_lounge".into(),
            vec![
                VoiceParticipant {
                    user_id: "u_alex".into(),
                    display_name: "Alex".into(),
                    self_mute: false,
                    self_deaf: false,
                    server_mute: false,
                    server_deaf: false,
                    speaking: true,
                },
                VoiceParticipant {
                    user_id: "u_maya".into(),
                    display_name: "Maya".into(),
                    self_mute: true,
                    self_deaf: false,
                    server_mute: false,
                    server_deaf: false,
                    speaking: false,
                },
            ],
        );

        self.messages_by_channel.insert(
            "c_general".into(),
            vec![
                Message {
                    id: "m1".into(),
                    channel_id: "c_general".into(),
                    author_id: "u_alex".into(),
                    author_name: "Alex".into(),
                    content: "Welcome to rustcord — Shift+←/→ switches boxes, Enter in Chat composes.".into(),
                    timestamp: "15:20".into(),
                    edited: false,
                    reply_to: None,
                    media: Vec::new(),
                },
                Message {
                    id: "m2".into(),
                    channel_id: "c_general".into(),
                    author_id: "u_maya".into(),
                    author_name: "Maya".into(),
                    content: "Press Shift+S to search the focused box, Shift+O for audio volume levels, Shift+A for mic/speaker devices.".into(),
                    timestamp: "15:22".into(),
                    edited: false,
                    reply_to: None,
                    media: Vec::new(),
                },
                Message {
                    id: "m3".into(),
                    channel_id: "c_general".into(),
                    author_id: "u_kai".into(),
                    author_name: "Kai".into(),
                    content: "Check out this animated demo preview! (Press Shift+P to toggle images & GIFs)".into(),
                    timestamp: "15:25".into(),
                    edited: false,
                    reply_to: Some("Maya".into()),
                    media: vec![MediaAttachment {
                        url: "demo://wave.gif".into(),
                        filename: "wave.gif".into(),
                        is_gif: true,
                    }],
                },
            ],
        );

        self.messages_by_channel.insert(
            "dm_alex".into(),
            vec![Message {
                id: "m_dm1".into(),
                channel_id: "dm_alex".into(),
                author_id: "u_alex".into(),
                author_name: "Alex".into(),
                content: "Hey! Ready to hop in Voice Lounge?".into(),
                timestamp: "15:18".into(),
                edited: false,
                reply_to: None,
                media: Vec::new(),
            }],
        );

        self.media_cache.insert(
            "demo://wave.gif".into(),
            Arc::new(demo_animated_preview("demo://wave.gif", "wave.gif")),
        );

        let _ = self.restore_saved_placement();
        if self.active_chat.is_none() {
            self.active_chat = Some(ActiveChat::GuildChannel {
                guild_id: "g_rust".into(),
                guild_name: "Rust Systems".into(),
                channel_id: "c_general".into(),
                channel_name: "general".into(),
            });
        }
        self.status_message =
            "Demo mode — Shift+←/→: boxes | Shift+S: search | Shift+O: levels | Shift+P: media"
                .into();
        self.status_is_error = false;
    }

    /// Restores previously saved guild expansion, DM selection, focus, and active chat.
    /// Returns any network load/subscribe actions required for the restored chat.
    fn restore_saved_placement(&mut self) -> Vec<AppAction> {
        let mut actions = Vec::new();
        let saved = self.saved_state.clone();

        if !saved.expanded_guild_ids.is_empty() {
            for g in &mut self.guilds {
                g.expanded = saved.expanded_guild_ids.iter().any(|id| id == &g.id);
            }
        }

        if let Some(dm_id) = saved.selected_dm_id.as_deref() {
            if let Some(idx) = self.dms.iter().position(|d| d.id == dm_id) {
                self.selected_dm = idx;
            }
        }

        self.focus = FocusPane::from_saved(saved.focus);

        match saved.active_chat {
            Some(SavedChatPlacement::Dm { channel_id }) => {
                if let Some((idx, dm)) = self
                    .dms
                    .iter()
                    .enumerate()
                    .find(|(_, d)| d.id == channel_id)
                {
                    self.selected_dm = idx;
                    self.active_chat = Some(ActiveChat::Dm {
                        channel_id: dm.id.clone(),
                        title: dm.name.clone(),
                        is_group: dm.is_group,
                    });
                    if !self.demo_mode {
                        actions.push(AppAction::LoadMessages {
                            channel_id: dm.id.clone(),
                        });
                    }
                }
            }
            Some(SavedChatPlacement::GuildChannel {
                guild_id,
                channel_id,
            }) => {
                if let Some((g_idx, g)) = self
                    .guilds
                    .iter_mut()
                    .enumerate()
                    .find(|(_, g)| g.id == guild_id)
                {
                    g.expanded = true;
                    if let Some((c_idx, ch)) = g
                        .channels
                        .iter()
                        .enumerate()
                        .find(|(_, c)| c.id == channel_id && c.kind == ChannelKind::Text)
                    {
                        let g_name = g.name.clone();
                        let ch_name = ch.name.clone();
                        self.active_chat = Some(ActiveChat::GuildChannel {
                            guild_id: guild_id.clone(),
                            guild_name: g_name,
                            channel_id: channel_id.clone(),
                            channel_name: ch_name,
                        });
                        // Point Servers selection at the restored channel row
                        let rows = self.server_rows();
                        if let Some(row_idx) = rows.iter().position(|r| {
                            matches!(
                                r,
                                ServerRow::Channel {
                                    guild_idx,
                                    channel_idx
                                } if *guild_idx == g_idx && *channel_idx == c_idx
                            )
                        }) {
                            self.selected_server_row = row_idx;
                        }
                        if !self.demo_mode {
                            actions.push(AppAction::LoadMessages {
                                channel_id: channel_id.clone(),
                            });
                            actions.push(AppAction::SubscribeGuild {
                                guild_id,
                                channel_id,
                            });
                        }
                    }
                }
            }
            None => {}
        }

        actions
    }

    pub fn server_rows(&self) -> Vec<ServerRow> {
        let mut rows = Vec::new();
        for (guild_idx, guild) in self.guilds.iter().enumerate() {
            rows.push(ServerRow::GuildHeader { guild_idx });
            if guild.expanded {
                for channel_idx in 0..guild.channels.len() {
                    rows.push(ServerRow::Channel {
                        guild_idx,
                        channel_idx,
                    });
                }
            }
        }
        rows
    }

    pub fn active_messages(&self) -> &[Message] {
        self.active_chat
            .as_ref()
            .and_then(|c| self.messages_by_channel.get(c.channel_id()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Returns all media attachments present in the active chat (newest-last).
    pub fn active_channel_media(&self) -> Vec<(String, MediaAttachment)> {
        let mut out = Vec::new();
        for m in self.active_messages() {
            for att in &m.media {
                out.push((m.author_name.clone(), att.clone()));
            }
        }
        out
    }

    /// Returns the currently previewed media item (defaults to latest media in channel).
    pub fn current_preview_media(&self) -> Option<(String, MediaAttachment, Option<Arc<DecodedMedia>>)> {
        if !self.media_enabled {
            return None;
        }
        let all = self.active_channel_media();
        if all.is_empty() {
            return None;
        }
        let idx = all
            .len()
            .saturating_sub(1)
            .saturating_sub(self.selected_media_idx.min(all.len() - 1));
        let (author, att) = all[idx].clone();
        let decoded = self.media_cache.get(&att.url).cloned();
        Some((author, att, decoded))
    }

    /// Advances animated GIF frame index if the currently previewed media is animated.
    pub fn tick_media_animation(&mut self) -> bool {
        if !self.media_enabled || self.has_modal_open() {
            return false;
        }
        if let Some((_, _, Some(decoded))) = self.current_preview_media() {
            if decoded.frames.len() > 1 {
                self.media_frame_idx = (self.media_frame_idx + 1) % decoded.frames.len();
                return true;
            }
        }
        false
    }

    fn queue_media_fetches_for_active_chat(&mut self) -> Vec<AppAction> {
        if !self.media_enabled {
            return Vec::new();
        }
        let mut actions = Vec::new();
        for (_, att) in self.active_channel_media() {
            if !self.media_cache.contains_key(&att.url) && !self.media_loading.contains(&att.url) {
                self.media_loading.insert(att.url.clone());
                actions.push(AppAction::FetchMedia {
                    url: att.url,
                    label: att.filename,
                    is_gif: att.is_gif,
                });
            }
        }
        actions
    }

    pub fn active_server_members(&self) -> Vec<Member> {
        if let Some(guild_id) = self.active_chat.as_ref().and_then(ActiveChat::guild_id) {
            if let Some(g) = self.guilds.iter().find(|g| g.id == guild_id) {
                return g.members.clone();
            }
        }
        if let Some(ActiveChat::Dm { channel_id, .. }) = &self.active_chat {
            if let Some(dm) = self.dms.iter().find(|d| &d.id == channel_id) {
                return vec![Member {
                    user_id: dm.recipient_ids.first().cloned().unwrap_or_default(),
                    display_name: dm.name.clone(),
                    username: dm.name.clone(),
                    status: dm.status,
                }];
            }
        }
        self.guilds
            .first()
            .map(|g| g.members.clone())
            .unwrap_or_default()
    }

    pub fn active_vc_participants(&self) -> &[VoiceParticipant] {
        self.voice_state
            .channel_id()
            .and_then(|cid| self.voice_participants.get(cid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn vc_count_for_channel(&self, channel_id: &str) -> usize {
        self.voice_participants
            .get(channel_id)
            .map_or(0, Vec::len)
    }

    /// Computes live filtered search matches for the currently focused bento box.
    pub fn search_matches(&self) -> Vec<SearchMatch> {
        let q = self.search_popup.query.trim().to_ascii_lowercase();
        let mut out = Vec::new();

        match self.search_popup.scope {
            FocusPane::Dms => {
                for (idx, dm) in self.dms.iter().enumerate() {
                    if q.is_empty() || dm.name.to_ascii_lowercase().contains(&q) {
                        out.push(SearchMatch {
                            label: dm.name.clone(),
                            detail: if dm.is_group {
                                "Group DM".into()
                            } else {
                                "Direct Message".into()
                            },
                            target: SearchTarget::Dm { dm_idx: idx },
                        });
                    }
                }
            }
            FocusPane::Servers => {
                for (g_idx, g) in self.guilds.iter().enumerate() {
                    let guild_match = q.is_empty() || g.name.to_ascii_lowercase().contains(&q);
                    if guild_match {
                        out.push(SearchMatch {
                            label: g.name.clone(),
                            detail: "Server".into(),
                            target: SearchTarget::Guild { guild_idx: g_idx },
                        });
                    }
                    for (c_idx, ch) in g.channels.iter().enumerate() {
                        if q.is_empty()
                            || ch.name.to_ascii_lowercase().contains(&q)
                            || g.name.to_ascii_lowercase().contains(&q)
                        {
                            let prefix = match ch.kind {
                                ChannelKind::Voice => "🔊 ",
                                _ => "# ",
                            };
                            out.push(SearchMatch {
                                label: format!("{prefix}{}", ch.name),
                                detail: g.name.clone(),
                                target: SearchTarget::GuildChannel {
                                    guild_idx: g_idx,
                                    channel_idx: c_idx,
                                },
                            });
                        }
                    }
                }
            }
            FocusPane::Chat => {
                for (m_idx, m) in self.active_messages().iter().enumerate().rev() {
                    if q.is_empty()
                        || m.content.to_ascii_lowercase().contains(&q)
                        || m.author_name.to_ascii_lowercase().contains(&q)
                    {
                        out.push(SearchMatch {
                            label: format!("{} {}: {}", m.timestamp, m.author_name, m.content),
                            detail: String::new(),
                            target: SearchTarget::ChatMessage { msg_idx: m_idx },
                        });
                    }
                }
            }
            FocusPane::Members => {
                if self.voice_state.is_active() && self.members_view == MembersView::VoiceChannel {
                    for (idx, p) in self.active_vc_participants().iter().enumerate() {
                        if q.is_empty() || p.display_name.to_ascii_lowercase().contains(&q) {
                            out.push(SearchMatch {
                                label: p.display_name.clone(),
                                detail: if p.speaking {
                                    "Speaking".into()
                                } else {
                                    "In Voice".into()
                                },
                                target: SearchTarget::Member { member_idx: idx },
                            });
                        }
                    }
                } else {
                    for (idx, m) in self.active_server_members().iter().enumerate() {
                        if q.is_empty()
                            || m.display_name.to_ascii_lowercase().contains(&q)
                            || m.username.to_ascii_lowercase().contains(&q)
                        {
                            out.push(SearchMatch {
                                label: m.display_name.clone(),
                                detail: format!("@{}", m.username),
                                target: SearchTarget::Member { member_idx: idx },
                            });
                        }
                    }
                }
            }
        }
        out
    }

    pub fn handle_event(&mut self, event: AppEvent) -> Vec<AppAction> {
        let mut actions = Vec::new();
        match event {
            AppEvent::Auth(state) => {
                match &state {
                    AuthState::AwaitingScan { url, .. } => {
                        match QrGraphic::from_url(url) {
                            Ok(qr) => self.qr_graphic = Some(qr),
                            Err(err) => {
                                self.status_message = format!("QR error: {err}");
                                self.status_is_error = true;
                            }
                        }
                        self.status_message = "Scan QR code with the Discord mobile app".into();
                        self.status_is_error = false;
                    }
                    AuthState::Scanned { username } => {
                        self.status_message =
                            format!("Scanned by {username} — approve login on your phone");
                        self.status_is_error = false;
                    }
                    AuthState::AwaitingCaptcha { service, .. } => {
                        self.qr_graphic = None;
                        self.status_message = format!(
                            "Complete {service} verification in your browser (press 'b' to reopen)"
                        );
                        self.status_is_error = false;
                    }
                    AuthState::ExchangingTicket => {
                        self.status_message = "Completing sign-in...".into();
                    }
                    AuthState::Authenticated { token } => {
                        self.screen = Screen::Main;
                        self.status_message = "Signed in! Connecting to Discord Gateway...".into();
                        self.status_is_error = false;
                        actions.push(AppAction::StartLiveSession {
                            token: token.clone(),
                        });
                    }
                    AuthState::Error(msg) => {
                        self.status_message = msg.clone();
                        self.status_is_error = true;
                    }
                    AuthState::Connecting => {
                        self.status_message = "Connecting to Discord Remote Auth...".into();
                        self.status_is_error = false;
                    }
                }
                self.auth_state = state;
            }
            AppEvent::GatewayReady {
                user,
                dms,
                guilds,
                voice_states,
            } => {
                let uname = user.display_name().to_string();
                self.current_user = Some(user);
                self.dms = dms;
                self.guilds = guilds;
                self.voice_participants.clear();
                for vs in voice_states {
                    self.apply_voice_state(vs);
                }

                // First try resuming the exact previously saved placement!
                actions.extend(self.restore_saved_placement());

                // Fallback to first text channel / DM only if nothing was restored.
                if self.active_chat.is_none() {
                    if let Some(g) = self.guilds.first() {
                        if let Some(ch) = g.channels.iter().find(|c| c.kind == ChannelKind::Text) {
                            self.active_chat = Some(ActiveChat::GuildChannel {
                                guild_id: g.id.clone(),
                                guild_name: g.name.clone(),
                                channel_id: ch.id.clone(),
                                channel_name: ch.name.clone(),
                            });
                            actions.push(AppAction::LoadMessages {
                                channel_id: ch.id.clone(),
                            });
                            actions.push(AppAction::SubscribeGuild {
                                guild_id: g.id.clone(),
                                channel_id: ch.id.clone(),
                            });
                        }
                    } else if let Some(dm) = self.dms.first() {
                        self.active_chat = Some(ActiveChat::Dm {
                            channel_id: dm.id.clone(),
                            title: dm.name.clone(),
                            is_group: dm.is_group,
                        });
                        actions.push(AppAction::LoadMessages {
                            channel_id: dm.id.clone(),
                        });
                    }
                }

                self.status_message = format!("Connected as {uname}");
                self.status_is_error = false;
            }
            AppEvent::MessagesLoaded {
                channel_id,
                messages,
            } => {
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(channel_id.as_str());
                self.messages_by_channel.insert(channel_id, messages);
                if is_active {
                    self.chat_scroll = 0;
                    self.selected_media_idx = 0;
                    self.media_frame_idx = 0;
                    actions.extend(self.queue_media_fetches_for_active_chat());
                }
            }
            AppEvent::MessageCreated(msg) => {
                let ch_id = msg.channel_id.clone();
                let list = self.messages_by_channel.entry(ch_id.clone()).or_default();
                if !list.iter().any(|m| m.id == msg.id) {
                    list.push(msg);
                }
                if self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(ch_id.as_str()) {
                    actions.extend(self.queue_media_fetches_for_active_chat());
                } else if let Some(dm) = self.dms.iter_mut().find(|d| d.id == ch_id) {
                    dm.unread = true;
                }
            }
            AppEvent::MessageUpdated {
                channel_id,
                message_id,
                content,
            } => {
                if let Some(list) = self.messages_by_channel.get_mut(&channel_id) {
                    if let Some(m) = list.iter_mut().find(|m| m.id == message_id) {
                        m.content = content;
                        m.edited = true;
                    }
                }
            }
            AppEvent::MessageDeleted {
                channel_id,
                message_id,
            } => {
                if let Some(list) = self.messages_by_channel.get_mut(&channel_id) {
                    list.retain(|m| m.id != message_id);
                }
            }
            AppEvent::GuildMembersLoaded { guild_id, members } => {
                if let Some(g) = self.guilds.iter_mut().find(|g| g.id == guild_id) {
                    for m in members {
                        if let Some(existing) =
                            g.members.iter_mut().find(|e| e.user_id == m.user_id)
                        {
                            *existing = m;
                        } else {
                            g.members.push(m);
                        }
                    }
                }
            }
            AppEvent::VoiceStateUpdated(vs) => {
                self.apply_voice_state(vs);
            }
            AppEvent::VoiceServerUpdated(_) => {}
            AppEvent::VoiceConnected {
                guild_id,
                channel_id,
                channel_name,
            } => {
                let (muted, deafened) = match &self.voice_state {
                    VoiceConnectionState::Connected {
                        muted, deafened, ..
                    } => (*muted, *deafened),
                    _ => (false, false),
                };
                self.voice_state = VoiceConnectionState::Connected {
                    guild_id,
                    channel_id,
                    channel_name: channel_name.clone(),
                    muted,
                    deafened,
                };
                self.members_view = MembersView::VoiceChannel;
                self.status_message = format!("Connected to voice: {channel_name}");
                self.status_is_error = false;
            }
            AppEvent::VoiceDisconnected(reason) => {
                self.voice_state = VoiceConnectionState::Disconnected;
                self.members_view = MembersView::ServerMembers;
                self.local_audio_level = 0.0;
                self.local_speaking = false;
                self.remote_audio_level = 0.0;
                if let Some(r) = reason {
                    self.status_message = format!("Voice disconnected: {r}");
                    self.status_is_error = true;
                } else {
                    self.status_message = "Disconnected from voice".into();
                    self.status_is_error = false;
                }
            }
            AppEvent::VoiceSpeaking { user_id, speaking } => {
                for participants in self.voice_participants.values_mut() {
                    for p in participants.iter_mut() {
                        if p.user_id == user_id {
                            p.speaking = speaking;
                        }
                    }
                }
            }
            AppEvent::VoiceAudioTelemetry {
                local_level,
                local_speaking,
                remote_level,
            } => {
                self.local_audio_level = local_level;
                self.local_speaking = local_speaking;
                self.remote_audio_level = remote_level;
                if let Some(me_id) = self.current_user.as_ref().map(|u| u.id.clone()) {
                    if let Some(cid) = self.voice_state.channel_id().map(ToString::to_string) {
                        if let Some(list) = self.voice_participants.get_mut(&cid) {
                            if let Some(p) = list.iter_mut().find(|p| p.user_id == me_id) {
                                p.speaking = local_speaking;
                            }
                        }
                    }
                }
            }
            AppEvent::MediaLoaded { url, media } => {
                self.media_loading.remove(&url);
                self.media_cache.insert(url, media);
                self.media_frame_idx = 0;
            }
            AppEvent::MediaFailed { url, error } => {
                self.media_loading.remove(&url);
                self.status_message = format!("Media preview failed: {error}");
                self.status_is_error = true;
            }
            AppEvent::StatusNotice(msg) => {
                self.status_message = msg;
                self.status_is_error = false;
            }
            AppEvent::ErrorNotice(msg) => {
                self.status_message = msg;
                self.status_is_error = true;
            }
        }
        actions
    }

    fn apply_voice_state(&mut self, vs: VoiceStatePayload) {
        for list in self.voice_participants.values_mut() {
            list.retain(|p| p.user_id != vs.user_id);
        }

        if let Some(channel_id) = vs.channel_id {
            let resolved_name = vs
                .display_name
                .or_else(|| self.resolve_username(&vs.user_id, vs.guild_id.as_deref()))
                .unwrap_or_else(|| vs.user_id.clone());

            self.voice_participants
                .entry(channel_id)
                .or_default()
                .push(VoiceParticipant {
                    user_id: vs.user_id,
                    display_name: resolved_name,
                    self_mute: vs.self_mute,
                    self_deaf: vs.self_deaf,
                    server_mute: vs.mute,
                    server_deaf: vs.deaf,
                    speaking: false,
                });
        }
    }

    fn resolve_username(&self, user_id: &str, guild_id: Option<&str>) -> Option<String> {
        if let Some(me) = &self.current_user {
            if me.id == user_id {
                return Some(me.display_name().to_string());
            }
        }
        if let Some(gid) = guild_id {
            if let Some(g) = self.guilds.iter().find(|g| g.id == gid) {
                if let Some(m) = g.members.iter().find(|m| m.user_id == user_id) {
                    return Some(m.display_name.clone());
                }
            }
        }
        for g in &self.guilds {
            if let Some(m) = g.members.iter().find(|m| m.user_id == user_id) {
                return Some(m.display_name.clone());
            }
        }
        None
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        // Modifier keys alone (Shift, Ctrl, Alt) must NEVER perform any action on their own!
        if matches!(key.code, KeyCode::Modifier(_)) {
            return Vec::new();
        }

        // Universal Ctrl+C / Ctrl+Q quit
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
        {
            return vec![AppAction::SaveState(self.snapshot_persisted_state()), AppAction::Quit];
        }

        match self.screen {
            Screen::Login => self.handle_login_key(key),
            Screen::Main => self.handle_main_key(key),
        }
    }

    fn handle_login_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => vec![AppAction::Quit],
            KeyCode::Char('r') | KeyCode::Char('R') => {
                self.qr_graphic = None;
                self.auth_state = AuthState::Connecting;
                self.status_message = "Refreshing QR code...".into();
                vec![AppAction::RefreshQr]
            }
            KeyCode::Char('b') | KeyCode::Char('B') => {
                if let AuthState::AwaitingCaptcha { url, .. } = &self.auth_state {
                    self.status_message = "Re-opening verification page in browser...".into();
                    vec![AppAction::OpenBrowser { url: url.clone() }]
                } else {
                    Vec::new()
                }
            }
            KeyCode::Char('g') | KeyCode::Char('G') => {
                self.use_kitty_qr = !self.use_kitty_qr;
                self.status_message = if self.use_kitty_qr {
                    "QR renderer: Kitty/Ghostty Graphics PNG".into()
                } else {
                    "QR renderer: Unicode Half-Blocks".into()
                };
                Vec::new()
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                self.load_demo_workspace();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_main_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        // Route keys to active modal sub-menus first (Shift alone never swaps boxes while open)
        if self.search_popup.open {
            return self.handle_search_key(key);
        }
        if self.audio_levels_menu.open {
            return self.handle_audio_levels_key(key);
        }
        if self.audio_menu.open {
            return self.handle_audio_menu_key(key);
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // Shift + Arrow keys: controlled bento box navigation (replaces Tab)
        if shift && !ctrl {
            match key.code {
                KeyCode::Right => {
                    self.chat_composing = false;
                    self.focus = self.focus.next();
                    return vec![AppAction::SaveState(self.snapshot_persisted_state())];
                }
                KeyCode::Left => {
                    self.chat_composing = false;
                    self.focus = self.focus.prev();
                    return vec![AppAction::SaveState(self.snapshot_persisted_state())];
                }
                KeyCode::Up if self.focus == FocusPane::Servers => {
                    self.focus = FocusPane::Dms;
                    return vec![AppAction::SaveState(self.snapshot_persisted_state())];
                }
                KeyCode::Down if self.focus == FocusPane::Dms => {
                    self.focus = FocusPane::Servers;
                    return vec![AppAction::SaveState(self.snapshot_persisted_state())];
                }
                _ => {}
            }
        }

        // Ctrl hotkeys work everywhere (including VC controls while typing in Chat)
        if ctrl {
            match key.code {
                KeyCode::Char('m') => return self.toggle_mute(),
                KeyCode::Char('d') => return self.toggle_deafen(),
                KeyCode::Char('l') => return self.leave_voice(),
                KeyCode::Char('a') => {
                    self.open_audio_menu();
                    return Vec::new();
                }
                KeyCode::Char('o') => {
                    self.open_audio_levels_menu();
                    return Vec::new();
                }
                KeyCode::Char('v') => {
                    self.toggle_members_view();
                    return Vec::new();
                }
                KeyCode::Char('s') => {
                    self.open_search_popup();
                    return Vec::new();
                }
                KeyCode::Char('p') => return self.toggle_media_support(),
                _ => {}
            }
        }

        // Shift + <key> commands when NOT actively composing a message in Chat
        if !(self.focus == FocusPane::Chat && self.chat_composing) {
            if is_shift_char(key, 'S') {
                self.open_search_popup();
                return Vec::new();
            }
            if is_shift_char(key, 'P') {
                return self.toggle_media_support();
            }
            if is_shift_char(key, 'O') {
                self.open_audio_levels_menu();
                return Vec::new();
            }
            if is_shift_char(key, 'A') {
                self.open_audio_menu();
                return Vec::new();
            }
            if is_shift_char(key, 'V') {
                self.toggle_members_view();
                return Vec::new();
            }
            if is_shift_char(key, 'M') {
                return self.toggle_mute();
            }
            if is_shift_char(key, 'D') {
                return self.toggle_deafen();
            }
            if is_shift_char(key, 'L') {
                return self.leave_voice();
            }
            if is_shift_char(key, 'Q') {
                return vec![
                    AppAction::SaveState(self.snapshot_persisted_state()),
                    AppAction::Quit,
                ];
            }
        }

        match self.focus {
            FocusPane::Dms => self.handle_dms_key(key),
            FocusPane::Servers => self.handle_servers_key(key),
            FocusPane::Chat => self.handle_chat_key(key),
            FocusPane::Members => self.handle_members_key(key),
        }
    }

    pub fn open_search_popup(&mut self) {
        self.search_popup.open = true;
        self.search_popup.scope = self.focus;
        self.search_popup.query.clear();
        self.search_popup.selected = 0;
    }

    fn handle_search_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let matches = self.search_matches();
        match key.code {
            KeyCode::Esc => {
                self.search_popup.open = false;
                Vec::new()
            }
            KeyCode::Up => {
                self.search_popup.selected = self.search_popup.selected.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Down => {
                if self.search_popup.selected + 1 < matches.len() {
                    self.search_popup.selected += 1;
                }
                Vec::new()
            }
            KeyCode::Backspace => {
                self.search_popup.query.pop();
                self.search_popup.selected = 0;
                Vec::new()
            }
            KeyCode::Enter => {
                let chosen = matches
                    .get(self.search_popup.selected)
                    .map(|m| m.target.clone());
                self.search_popup.open = false;
                let Some(target) = chosen else {
                    return Vec::new();
                };
                self.apply_search_target(target)
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.search_popup.query.push(c);
                self.search_popup.selected = 0;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn apply_search_target(&mut self, target: SearchTarget) -> Vec<AppAction> {
        let mut actions = Vec::new();
        match target {
            SearchTarget::Dm { dm_idx } => {
                if let Some(dm) = self.dms.get_mut(dm_idx) {
                    self.selected_dm = dm_idx;
                    dm.unread = false;
                    let cid = dm.id.clone();
                    self.active_chat = Some(ActiveChat::Dm {
                        channel_id: cid.clone(),
                        title: dm.name.clone(),
                        is_group: dm.is_group,
                    });
                    self.chat_scroll = 0;
                    self.selected_media_idx = 0;
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    if !self.demo_mode && !self.messages_by_channel.contains_key(&cid) {
                        actions.push(AppAction::LoadMessages { channel_id: cid });
                    }
                    actions.extend(self.queue_media_fetches_for_active_chat());
                    actions.push(AppAction::SaveState(self.snapshot_persisted_state()));
                }
            }
            SearchTarget::Guild { guild_idx } => {
                if let Some(g) = self.guilds.get_mut(guild_idx) {
                    g.expanded = true;
                }
                let rows = self.server_rows();
                if let Some(idx) = rows.iter().position(|r| {
                    matches!(r, ServerRow::GuildHeader { guild_idx: gi } if *gi == guild_idx)
                }) {
                    self.selected_server_row = idx;
                }
                self.focus = FocusPane::Servers;
                actions.push(AppAction::SaveState(self.snapshot_persisted_state()));
            }
            SearchTarget::GuildChannel {
                guild_idx,
                channel_idx,
            } => {
                if let Some(g) = self.guilds.get_mut(guild_idx) {
                    g.expanded = true;
                }
                let rows = self.server_rows();
                if let Some(idx) = rows.iter().position(|r| {
                    matches!(
                        r,
                        ServerRow::Channel {
                            guild_idx: gi,
                            channel_idx: ci
                        } if *gi == guild_idx && *ci == channel_idx
                    )
                }) {
                    self.selected_server_row = idx;
                }
                actions.extend(self.activate_guild_channel(guild_idx, channel_idx));
            }
            SearchTarget::ChatMessage { msg_idx } => {
                let total = self.active_messages().len();
                let found = self
                    .active_messages()
                    .get(msg_idx)
                    .map(|msg| (msg.id.clone(), msg.author_name.clone()));
                if let Some((msg_id, author_name)) = found {
                    self.highlighted_message_id = Some(msg_id);
                    self.chat_scroll = total.saturating_sub(msg_idx + 1);
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    self.status_message = format!("Jumped to message by {author_name}");
                }
            }
            SearchTarget::Member { member_idx } => {
                self.selected_member = member_idx;
                self.focus = FocusPane::Members;
            }
        }
        actions
    }

    pub fn toggle_media_support(&mut self) -> Vec<AppAction> {
        self.media_enabled = !self.media_enabled;
        self.media_frame_idx = 0;
        self.selected_media_idx = 0;
        if self.media_enabled {
            self.status_message =
                "Images & GIFs ENABLED (Shift+P to hide, [/] to cycle)".into();
            self.status_is_error = false;
            self.queue_media_fetches_for_active_chat()
        } else {
            self.status_message = "Images & GIFs disabled (Shift+P to enable)".into();
            self.status_is_error = false;
            Vec::new()
        }
    }

    pub fn open_audio_levels_menu(&mut self) {
        self.audio_levels_menu.open = true;
        self.audio_levels_menu.active_row = AudioMenuRow::Microphone;
    }

    fn handle_audio_levels_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.audio_levels_menu.open = false;
                vec![AppAction::SaveState(self.snapshot_persisted_state())]
            }
            KeyCode::Up | KeyCode::Down => {
                self.audio_levels_menu.active_row = self.audio_levels_menu.active_row.toggle();
                Vec::new()
            }
            KeyCode::Left => self.adjust_audio_level(-5),
            KeyCode::Right => self.adjust_audio_level(5),
            _ if is_shift_char(key, 'O') => {
                self.audio_levels_menu.open = false;
                vec![AppAction::SaveState(self.snapshot_persisted_state())]
            }
            _ => Vec::new(),
        }
    }

    fn adjust_audio_level(&mut self, delta: i16) -> Vec<AppAction> {
        match self.audio_levels_menu.active_row {
            AudioMenuRow::Microphone => {
                self.input_volume_pct = (self.input_volume_pct as i16 + delta).clamp(0, 200) as u16;
            }
            AudioMenuRow::Speaker => {
                self.output_volume_pct =
                    (self.output_volume_pct as i16 + delta).clamp(0, 200) as u16;
            }
        }
        self.status_message = format!(
            "Audio Levels: Mic {}% · Speaker {}%",
            self.input_volume_pct, self.output_volume_pct
        );
        self.status_is_error = false;
        vec![
            AppAction::ApplyAudioLevels {
                input_volume_pct: self.input_volume_pct,
                output_volume_pct: self.output_volume_pct,
            },
            AppAction::SaveState(self.snapshot_persisted_state()),
        ]
    }

    pub fn open_audio_menu(&mut self) {
        self.audio_devices.refresh();
        self.audio_menu.open = true;
        self.audio_menu.active_row = AudioMenuRow::Microphone;
        self.audio_menu.preview_input_idx = self.audio_devices.selected_input;
        self.audio_menu.preview_output_idx = self.audio_devices.selected_output;
    }

    fn handle_audio_menu_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        match key.code {
            KeyCode::Esc => {
                self.audio_menu.open = false;
                Vec::new()
            }
            _ if is_shift_char(key, 'A') => {
                self.audio_menu.open = false;
                Vec::new()
            }
            KeyCode::Up | KeyCode::Down => {
                self.audio_menu.active_row = self.audio_menu.active_row.toggle();
                Vec::new()
            }
            KeyCode::Left => {
                self.rotate_audio_menu(-1);
                Vec::new()
            }
            KeyCode::Right => {
                self.rotate_audio_menu(1);
                Vec::new()
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                self.audio_devices.refresh();
                self.audio_menu.preview_input_idx = self.audio_devices.selected_input;
                self.audio_menu.preview_output_idx = self.audio_devices.selected_output;
                self.status_message = "Audio devices rescanned".into();
                Vec::new()
            }
            KeyCode::Enter => {
                self.audio_devices.selected_input = self.audio_menu.preview_input_idx;
                self.audio_devices.selected_output = self.audio_menu.preview_output_idx;
                self.audio_menu.open = false;

                let input_id = self
                    .audio_devices
                    .current_input()
                    .map(|d| d.id.clone())
                    .unwrap_or_else(|| "default".into());
                let output_id = self
                    .audio_devices
                    .current_output()
                    .map(|d| d.id.clone())
                    .unwrap_or_else(|| "default".into());
                let in_label = self
                    .audio_devices
                    .current_input()
                    .map(|d| d.label().to_string())
                    .unwrap_or_else(|| "Default".into());
                let out_label = self
                    .audio_devices
                    .current_output()
                    .map(|d| d.label().to_string())
                    .unwrap_or_else(|| "Default".into());

                self.status_message = format!("Audio: Mic={in_label} | Spk={out_label}");
                self.status_is_error = false;
                vec![
                    AppAction::ApplyAudioDevices {
                        input_id,
                        output_id,
                    },
                    AppAction::SaveState(self.snapshot_persisted_state()),
                ]
            }
            _ => Vec::new(),
        }
    }

    fn rotate_audio_menu(&mut self, delta: isize) {
        match self.audio_menu.active_row {
            AudioMenuRow::Microphone => {
                self.audio_menu.preview_input_idx = AudioDeviceManager::rotate_index(
                    self.audio_menu.preview_input_idx,
                    self.audio_devices.inputs.len(),
                    delta,
                );
            }
            AudioMenuRow::Speaker => {
                self.audio_menu.preview_output_idx = AudioDeviceManager::rotate_index(
                    self.audio_menu.preview_output_idx,
                    self.audio_devices.outputs.len(),
                    delta,
                );
            }
        }
    }

    pub fn toggle_members_view(&mut self) {
        if !self.voice_state.is_active() {
            self.members_view = MembersView::ServerMembers;
            self.status_message = "Join a voice channel to view VC participants".into();
            return;
        }
        self.members_view = match self.members_view {
            MembersView::VoiceChannel => MembersView::ServerMembers,
            MembersView::ServerMembers => MembersView::VoiceChannel,
        };
        self.selected_member = 0;
        self.status_message = match self.members_view {
            MembersView::VoiceChannel => "Right panel: Voice Channel members".into(),
            MembersView::ServerMembers => "Right panel: Server members".into(),
        };
    }

    fn toggle_mute(&mut self) -> Vec<AppAction> {
        let VoiceConnectionState::Connected {
            guild_id,
            channel_id,
            muted,
            deafened,
            ..
        } = &mut self.voice_state
        else {
            return Vec::new();
        };

        *muted = !*muted;
        let is_muted = *muted;
        let is_deaf = *deafened;
        let gid = guild_id.clone();
        let cid = channel_id.clone();

        if is_muted {
            self.local_audio_level = 0.0;
            self.local_speaking = false;
        }

        if let Some(me_id) = self.current_user.as_ref().map(|u| u.id.clone()) {
            if let Some(list) = self.voice_participants.get_mut(&cid) {
                if let Some(p) = list.iter_mut().find(|p| p.user_id == me_id) {
                    p.self_mute = is_muted;
                }
            }
        }

        self.status_message = if is_muted {
            "Microphone muted".into()
        } else {
            "Microphone unmuted".into()
        };

        if self.demo_mode {
            Vec::new()
        } else {
            vec![AppAction::UpdateVoiceFlags {
                guild_id: gid,
                channel_id: cid,
                self_mute: is_muted,
                self_deaf: is_deaf,
            }]
        }
    }

    fn toggle_deafen(&mut self) -> Vec<AppAction> {
        let VoiceConnectionState::Connected {
            guild_id,
            channel_id,
            muted,
            deafened,
            ..
        } = &mut self.voice_state
        else {
            return Vec::new();
        };

        *deafened = !*deafened;
        if *deafened {
            *muted = true;
            self.local_audio_level = 0.0;
            self.local_speaking = false;
            self.remote_audio_level = 0.0;
        }
        let is_muted = *muted;
        let is_deaf = *deafened;
        let gid = guild_id.clone();
        let cid = channel_id.clone();

        if let Some(me_id) = self.current_user.as_ref().map(|u| u.id.clone()) {
            if let Some(list) = self.voice_participants.get_mut(&cid) {
                if let Some(p) = list.iter_mut().find(|p| p.user_id == me_id) {
                    p.self_mute = is_muted;
                    p.self_deaf = is_deaf;
                }
            }
        }

        self.status_message = if is_deaf {
            "Voice deafened".into()
        } else {
            "Voice undeafened".into()
        };

        if self.demo_mode {
            Vec::new()
        } else {
            vec![AppAction::UpdateVoiceFlags {
                guild_id: gid,
                channel_id: cid,
                self_mute: is_muted,
                self_deaf: is_deaf,
            }]
        }
    }

    fn leave_voice(&mut self) -> Vec<AppAction> {
        if !self.voice_state.is_active() {
            return Vec::new();
        }
        if let (Some(cid), Some(me_id)) = (
            self.voice_state.channel_id().map(ToString::to_string),
            self.current_user.as_ref().map(|u| u.id.clone()),
        ) {
            if let Some(list) = self.voice_participants.get_mut(&cid) {
                list.retain(|p| p.user_id != me_id);
            }
        }
        self.voice_state = VoiceConnectionState::Disconnected;
        self.members_view = MembersView::ServerMembers;
        self.local_audio_level = 0.0;
        self.local_speaking = false;
        self.remote_audio_level = 0.0;
        self.status_message = "Left voice channel".into();
        if self.demo_mode {
            Vec::new()
        } else {
            vec![AppAction::LeaveVoice]
        }
    }

    fn handle_dms_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if self.dms.is_empty() {
            return Vec::new();
        }
        match key.code {
            KeyCode::Up => {
                self.selected_dm = self.selected_dm.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Down => {
                if self.selected_dm + 1 < self.dms.len() {
                    self.selected_dm += 1;
                }
                Vec::new()
            }
            KeyCode::Enter => {
                if let Some(dm) = self.dms.get_mut(self.selected_dm) {
                    dm.unread = false;
                    let channel_id = dm.id.clone();
                    self.active_chat = Some(ActiveChat::Dm {
                        channel_id: channel_id.clone(),
                        title: dm.name.clone(),
                        is_group: dm.is_group,
                    });
                    self.chat_scroll = 0;
                    self.selected_media_idx = 0;
                    self.highlighted_message_id = None;
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    let mut actions = Vec::new();
                    if !self.demo_mode && !self.messages_by_channel.contains_key(&channel_id) {
                        actions.push(AppAction::LoadMessages { channel_id });
                    }
                    actions.extend(self.queue_media_fetches_for_active_chat());
                    actions.push(AppAction::SaveState(self.snapshot_persisted_state()));
                    return actions;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_servers_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let rows = self.server_rows();
        if rows.is_empty() {
            return Vec::new();
        }
        if self.selected_server_row >= rows.len() {
            self.selected_server_row = rows.len() - 1;
        }

        match key.code {
            KeyCode::Up => {
                self.selected_server_row = self.selected_server_row.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Down => {
                if self.selected_server_row + 1 < rows.len() {
                    self.selected_server_row += 1;
                }
                Vec::new()
            }
            KeyCode::Enter => match rows[self.selected_server_row] {
                ServerRow::GuildHeader { guild_idx } => {
                    if let Some(g) = self.guilds.get_mut(guild_idx) {
                        g.expanded = !g.expanded;
                    }
                    vec![AppAction::SaveState(self.snapshot_persisted_state())]
                }
                ServerRow::Channel {
                    guild_idx,
                    channel_idx,
                } => self.activate_guild_channel(guild_idx, channel_idx),
            },
            _ => Vec::new(),
        }
    }

    fn activate_guild_channel(&mut self, guild_idx: usize, channel_idx: usize) -> Vec<AppAction> {
        let Some(guild) = self.guilds.get(guild_idx) else {
            return Vec::new();
        };
        let Some(channel) = guild.channels.get(channel_idx) else {
            return Vec::new();
        };
        match channel.kind {
            ChannelKind::Text => {
                let guild_id = guild.id.clone();
                let guild_name = guild.name.clone();
                let channel_id = channel.id.clone();
                let channel_name = channel.name.clone();
                self.active_chat = Some(ActiveChat::GuildChannel {
                    guild_id: guild_id.clone(),
                    guild_name,
                    channel_id: channel_id.clone(),
                    channel_name,
                });
                self.chat_scroll = 0;
                self.selected_media_idx = 0;
                self.highlighted_message_id = None;
                self.focus = FocusPane::Chat;
                self.chat_composing = false;

                let mut acts = Vec::new();
                if !self.demo_mode {
                    acts.push(AppAction::SubscribeGuild {
                        guild_id,
                        channel_id: channel_id.clone(),
                    });
                    if !self.messages_by_channel.contains_key(&channel_id) {
                        acts.push(AppAction::LoadMessages { channel_id });
                    }
                }
                acts.extend(self.queue_media_fetches_for_active_chat());
                acts.push(AppAction::SaveState(self.snapshot_persisted_state()));
                acts
            }
            ChannelKind::Voice => {
                let guild_id = guild.id.clone();
                let channel_id = channel.id.clone();
                let channel_name = channel.name.clone();

                if self.voice_state.channel_id() == Some(channel_id.as_str()) {
                    return self.leave_voice();
                }

                self.join_voice_channel(guild_id, channel_id, channel_name)
            }
            _ => Vec::new(),
        }
    }

    pub fn join_voice_channel(
        &mut self,
        guild_id: String,
        channel_id: String,
        channel_name: String,
    ) -> Vec<AppAction> {
        self.members_view = MembersView::VoiceChannel;
        self.selected_member = 0;

        if self.demo_mode {
            if let Some(me) = self.current_user.clone() {
                for list in self.voice_participants.values_mut() {
                    list.retain(|p| p.user_id != me.id);
                }
                self.voice_participants
                    .entry(channel_id.clone())
                    .or_default()
                    .push(VoiceParticipant {
                        user_id: me.id.clone(),
                        display_name: me.display_name().to_string(),
                        self_mute: false,
                        self_deaf: false,
                        server_mute: false,
                        server_deaf: false,
                        speaking: true,
                    });
            }
            self.voice_state = VoiceConnectionState::Connected {
                guild_id,
                channel_id,
                channel_name: channel_name.clone(),
                muted: false,
                deafened: false,
            };
            self.local_audio_level = 0.45;
            self.local_speaking = true;
            self.remote_audio_level = 0.65;
            self.status_message = format!("Joined VC: {channel_name} (Shift+V: swap Members/VC)");
            Vec::new()
        } else {
            self.voice_state = VoiceConnectionState::Connecting {
                guild_id: guild_id.clone(),
                channel_id: channel_id.clone(),
                channel_name: channel_name.clone(),
            };
            self.status_message = format!("Joining voice channel {channel_name}...");
            vec![AppAction::JoinVoice {
                guild_id,
                channel_id,
                channel_name,
            }]
        }
    }

    fn handle_chat_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if !self.chat_composing {
            // Browse mode inside Chat: Shift+S/P/O/A/V/M/D/L/Q handled globally above.
            match key.code {
                KeyCode::Up => {
                    let max = self.active_messages().len();
                    if self.chat_scroll < max {
                        self.chat_scroll += 1;
                    }
                    Vec::new()
                }
                KeyCode::Down => {
                    self.chat_scroll = self.chat_scroll.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::PageUp => {
                    let max = self.active_messages().len();
                    self.chat_scroll = (self.chat_scroll + 8).min(max);
                    Vec::new()
                }
                KeyCode::PageDown => {
                    self.chat_scroll = self.chat_scroll.saturating_sub(8);
                    Vec::new()
                }
                KeyCode::Char('[') if self.media_enabled => {
                    let count = self.active_channel_media().len();
                    if count > 1 && self.selected_media_idx + 1 < count {
                        self.selected_media_idx += 1;
                        self.media_frame_idx = 0;
                    }
                    Vec::new()
                }
                KeyCode::Char(']') if self.media_enabled => {
                    if self.selected_media_idx > 0 {
                        self.selected_media_idx -= 1;
                        self.media_frame_idx = 0;
                    }
                    Vec::new()
                }
                KeyCode::Enter | KeyCode::Char('i') => {
                    self.chat_composing = true;
                    self.status_message =
                        "Composing — Enter: send | Esc: exit compose | Shift+←/→: switch box"
                            .into();
                    Vec::new()
                }
                _ => Vec::new(),
            }
        } else {
            // Compose mode inside Chat: full typing including uppercase Shift+letter!
            match key.code {
                KeyCode::Esc => {
                    self.chat_composing = false;
                    self.status_message =
                        "Chat browse — Enter/i: compose | Shift+S: search | Shift+P: media".into();
                    Vec::new()
                }
                KeyCode::Up => {
                    let max = self.active_messages().len();
                    if self.chat_scroll < max {
                        self.chat_scroll += 1;
                    }
                    Vec::new()
                }
                KeyCode::Down => {
                    self.chat_scroll = self.chat_scroll.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Left => {
                    self.input_cursor = self.input_cursor.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Right => {
                    let char_len = self.input_buffer.chars().count();
                    if self.input_cursor < char_len {
                        self.input_cursor += 1;
                    }
                    Vec::new()
                }
                KeyCode::Backspace => {
                    if self.input_cursor > 0 {
                        let byte_idx =
                            char_to_byte_idx(&self.input_buffer, self.input_cursor - 1);
                        self.input_buffer.remove(byte_idx);
                        self.input_cursor -= 1;
                    }
                    Vec::new()
                }
                KeyCode::Enter => {
                    let content = self.input_buffer.trim().to_string();
                    if content.is_empty() {
                        self.chat_composing = false;
                        return Vec::new();
                    }
                    let Some(channel_id) =
                        self.active_chat.as_ref().map(|c| c.channel_id().to_string())
                    else {
                        return Vec::new();
                    };
                    self.input_buffer.clear();
                    self.input_cursor = 0;
                    self.chat_scroll = 0;

                    if self.demo_mode {
                        let author_name = self
                            .current_user
                            .as_ref()
                            .map(|u| u.display_name().to_string())
                            .unwrap_or_else(|| "Operator".into());
                        let msg = Message {
                            id: format!("local_{}", chrono::Local::now().timestamp_millis()),
                            channel_id: channel_id.clone(),
                            author_id: "u_me".into(),
                            author_name,
                            content,
                            timestamp: chrono::Local::now().format("%H:%M").to_string(),
                            edited: false,
                            reply_to: None,
                            media: Vec::new(),
                        };
                        self.messages_by_channel
                            .entry(channel_id)
                            .or_default()
                            .push(msg);
                        Vec::new()
                    } else {
                        vec![AppAction::SendMessage {
                            channel_id,
                            content,
                        }]
                    }
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    let byte_idx = char_to_byte_idx(&self.input_buffer, self.input_cursor);
                    self.input_buffer.insert(byte_idx, c);
                    self.input_cursor += 1;
                    Vec::new()
                }
                _ => Vec::new(),
            }
        }
    }

    fn handle_members_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let len = match self.members_view {
            MembersView::VoiceChannel => self.active_vc_participants().len(),
            MembersView::ServerMembers => self.active_server_members().len(),
        };
        if len == 0 {
            return Vec::new();
        }
        if self.selected_member >= len {
            self.selected_member = len - 1;
        }
        match key.code {
            KeyCode::Up => {
                self.selected_member = self.selected_member.saturating_sub(1);
                Vec::new()
            }
            KeyCode::Down => {
                if self.selected_member + 1 < len {
                    self.selected_member += 1;
                }
                Vec::new()
            }
            KeyCode::Enter => {
                let selected_uid = match self.members_view {
                    MembersView::VoiceChannel => self
                        .active_vc_participants()
                        .get(self.selected_member)
                        .map(|p| p.user_id.clone()),
                    MembersView::ServerMembers => self
                        .active_server_members()
                        .get(self.selected_member)
                        .map(|m| m.user_id.clone()),
                };
                if let Some(uid) = selected_uid {
                    if let Some(dm) = self
                        .dms
                        .iter()
                        .find(|d| !d.is_group && d.recipient_ids.contains(&uid))
                    {
                        let cid = dm.id.clone();
                        self.active_chat = Some(ActiveChat::Dm {
                            channel_id: cid.clone(),
                            title: dm.name.clone(),
                            is_group: false,
                        });
                        self.focus = FocusPane::Chat;
                        self.chat_composing = false;
                        let mut acts = Vec::new();
                        if !self.demo_mode && !self.messages_by_channel.contains_key(&cid) {
                            acts.push(AppAction::LoadMessages { channel_id: cid });
                        }
                        acts.push(AppAction::SaveState(self.snapshot_persisted_state()));
                        return acts;
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

/// Matches `Shift + <letter>` cleanly across both standard terminals and Kitty
/// keyboard protocol (where Shift+s may arrive as `Char('S')` or `SHIFT + Char('s')`).
fn is_shift_char(key: KeyEvent, upper: char) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return false;
    }
    let lower = upper.to_ascii_lowercase();
    matches!(key.code, KeyCode::Char(c) if c == upper || (key.modifiers.contains(KeyModifiers::SHIFT) && c == lower))
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::ModifierKeyCode;

    fn test_caps() -> TerminalCapabilities {
        TerminalCapabilities {
            supports_kitty_graphics: true,
            supports_kitty_keyboard: true,
            supports_sync_output: true,
            terminal_label: "Kitty".into(),
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn shift_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::SHIFT)
    }

    #[test]
    fn shift_arrows_navigate_bento_boxes_and_bare_shift_does_nothing() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        assert_eq!(app.focus, FocusPane::Chat);

        // Bare Shift modifier key must never perform an action
        app.handle_key(key(KeyCode::Modifier(ModifierKeyCode::LeftShift)));
        assert_eq!(app.focus, FocusPane::Chat);

        // Tab no longer changes bento box
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.focus, FocusPane::Chat);

        // Shift + Right / Shift + Left moves controllably between boxes
        app.handle_key(shift_key(KeyCode::Right));
        assert_eq!(app.focus, FocusPane::Members);
        app.handle_key(shift_key(KeyCode::Right));
        assert_eq!(app.focus, FocusPane::Dms);
        app.handle_key(shift_key(KeyCode::Down));
        assert_eq!(app.focus, FocusPane::Servers);
        app.handle_key(shift_key(KeyCode::Up));
        assert_eq!(app.focus, FocusPane::Dms);
        app.handle_key(shift_key(KeyCode::Left));
        assert_eq!(app.focus, FocusPane::Members);
    }

    #[test]
    fn joining_vc_switches_right_panel_and_shift_v_toggles() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        let original_chat = app.active_chat.as_ref().unwrap().channel_id().to_string();
        assert_eq!(app.members_view, MembersView::ServerMembers);

        app.join_voice_channel("g_rust".into(), "vc_lounge".into(), "Voice Lounge".into());
        assert!(app.voice_state.is_active());
        assert_eq!(app.members_view, MembersView::VoiceChannel);
        assert_eq!(
            app.active_chat.as_ref().unwrap().channel_id(),
            original_chat
        );

        app.handle_key(shift_key(KeyCode::Char('V')));
        assert_eq!(app.members_view, MembersView::ServerMembers);
        app.handle_key(shift_key(KeyCode::Char('V')));
        assert_eq!(app.members_view, MembersView::VoiceChannel);
    }

    #[test]
    fn shift_a_audio_devices_and_shift_o_audio_levels_submenus() {
        let mut app = App::new(test_caps(), true, PersistedState::default());

        // Shift+A opens rotational audio devices menu
        app.handle_key(shift_key(KeyCode::Char('A')));
        assert!(app.audio_menu.open);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.audio_menu.active_row, AudioMenuRow::Speaker);
        app.handle_key(key(KeyCode::Right));
        let actions = app.handle_key(key(KeyCode::Enter));
        assert!(!app.audio_menu.open);
        assert!(actions
            .iter()
            .any(|a| matches!(a, AppAction::ApplyAudioDevices { .. })));

        // Shift+O opens audio volume levels menu
        app.handle_key(shift_key(KeyCode::Char('O')));
        assert!(app.audio_levels_menu.open);
        assert_eq!(app.input_volume_pct, 100);
        let acts = app.handle_key(key(KeyCode::Left));
        assert_eq!(app.input_volume_pct, 95);
        assert!(acts.iter().any(|a| matches!(
            a,
            AppAction::ApplyAudioLevels {
                input_volume_pct: 95,
                output_volume_pct: 100
            }
        )));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Left));
        assert_eq!(app.output_volume_pct, 95);
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.audio_levels_menu.open);
    }

    #[test]
    fn shift_s_search_popup_filters_focused_bento_box() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        app.focus = FocusPane::Dms;
        app.handle_key(shift_key(KeyCode::Char('S')));
        assert!(app.search_popup.open);
        assert_eq!(app.search_popup.scope, FocusPane::Dms);

        for c in "maya".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        let matches = app.search_matches();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].label, "Maya");

        app.handle_key(key(KeyCode::Enter));
        assert!(!app.search_popup.open);
        assert_eq!(app.active_chat.as_ref().unwrap().channel_id(), "dm_maya");
    }

    #[test]
    fn media_support_defaults_off_and_toggles_via_shift_p() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        assert!(!app.media_enabled);
        assert!(app.current_preview_media().is_none());

        app.handle_key(shift_key(KeyCode::Char('P')));
        assert!(app.media_enabled);
        assert!(app.current_preview_media().is_some());

        app.handle_key(shift_key(KeyCode::Char('P')));
        assert!(!app.media_enabled);
    }

    #[test]
    fn restores_persisted_chat_placement_and_audio_levels() {
        let saved = PersistedState {
            active_chat: Some(SavedChatPlacement::Dm {
                channel_id: "dm_alex".into(),
            }),
            focus: SavedFocus::Dms,
            expanded_guild_ids: vec!["g_gaming".into()],
            selected_dm_id: Some("dm_alex".into()),
            selected_input_device_id: None,
            selected_output_device_id: None,
            input_volume_pct: 70,
            output_volume_pct: 55,
        };
        let app = App::new(test_caps(), true, saved);
        assert_eq!(app.focus, FocusPane::Dms);
        assert_eq!(app.active_chat.as_ref().unwrap().channel_id(), "dm_alex");
        assert_eq!(app.input_volume_pct, 70);
        assert_eq!(app.output_volume_pct, 55);
    }
}
