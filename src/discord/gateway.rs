use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, info, warn};

use crate::discord::search::format_discord_timestamp_full;
use crate::discord::{
    DISCORD_GATEWAY_URL, DISCORD_USER_AGENT, extract_media_attachments, format_incoming_mentions,
    format_reply_preview, sanitize_text_message,
};
use crate::model::{
    AppEvent, Channel, ChannelKind, DmChannel, Guild, Member, MentionUser, Message, OnlineStatus,
    ReadStateEntry, ReplyReference, User, VoiceServerInfo, VoiceStatePayload,
};

#[derive(Debug, Clone)]
pub enum GatewayCommand {
    UpdateVoiceState {
        guild_id: Option<String>,
        channel_id: Option<String>,
        self_mute: bool,
        self_deaf: bool,
    },
    SubscribeGuild {
        guild_id: String,
        channel_id: String,
    },
    Shutdown,
}

/// Runs the Discord Gateway WebSocket loop with automatic reconnect.
pub async fn run_gateway(
    token: String,
    mut cmd_rx: mpsc::UnboundedReceiver<GatewayCommand>,
    event_tx: mpsc::UnboundedSender<AppEvent>,
) {
    loop {
        match run_gateway_session(&token, &mut cmd_rx, &event_tx).await {
            Ok(true) => {
                info!("Discord gateway shut down cleanly");
                return;
            }
            Ok(false) => {
                let _ = event_tx.send(AppEvent::StatusNotice(
                    "Discord gateway reconnecting...".to_string(),
                ));
            }
            Err(err) => {
                warn!(error = %err, "Discord gateway disconnected");
                let _ = event_tx.send(AppEvent::ErrorNotice(format!(
                    "Gateway error: {err} (reconnecting in 4s)"
                )));
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(4)) => {}
            cmd = cmd_rx.recv() => {
                if matches!(cmd, None | Some(GatewayCommand::Shutdown)) {
                    return;
                }
            }
        }
    }
}

/// Returns `Ok(true)` if shutdown was requested, `Ok(false)` to reconnect.
async fn run_gateway_session(
    token: &str,
    cmd_rx: &mut mpsc::UnboundedReceiver<GatewayCommand>,
    event_tx: &mpsc::UnboundedSender<AppEvent>,
) -> Result<bool> {
    let (ws_stream, _) = connect_async(DISCORD_GATEWAY_URL)
        .await
        .context("failed to connect to Discord Gateway")?;
    let (mut ws_sink, mut ws_read) = ws_stream.split();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_sink.send(WsMessage::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    let seq = Arc::new(AtomicI64::new(-1));
    let mut heartbeat_handle: Option<tokio::task::JoinHandle<()>> = None;
    let mut shutdown = false;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    None | Some(GatewayCommand::Shutdown) => {
                        shutdown = true;
                        break;
                    }
                    Some(GatewayCommand::UpdateVoiceState { guild_id, channel_id, self_mute, self_deaf }) => {
                        let payload = json!({
                            "op": 4,
                            "d": {
                                "guild_id": guild_id,
                                "channel_id": channel_id,
                                "self_mute": self_mute,
                                "self_deaf": self_deaf,
                                "self_video": false,
                            }
                        });
                        let _ = out_tx.send(payload.to_string());
                    }
                    Some(GatewayCommand::SubscribeGuild { guild_id, channel_id }) => {
                        // Lazy guild subscription for member list updates.
                        let payload = json!({
                            "op": 14,
                            "d": {
                                "guild_id": guild_id,
                                "typing": false,
                                "activities": false,
                                "threads": false,
                                "channels": {
                                    channel_id: [[0, 99]]
                                }
                            }
                        });
                        let _ = out_tx.send(payload.to_string());
                    }
                }
            }
            frame = ws_read.next() => {
                let Some(frame) = frame else {
                    break;
                };
                let frame = frame.context("gateway frame read failed")?;
                let text = match frame {
                    WsMessage::Text(t) => t.to_string(),
                    WsMessage::Close(_) => break,
                    _ => continue,
                };

                let payload: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                if let Some(s) = payload.get("s").and_then(Value::as_i64) {
                    seq.store(s, Ordering::Relaxed);
                }

                let op = payload.get("op").and_then(Value::as_u64).unwrap_or(999);
                match op {
                    10 => {
                        // Hello
                        let interval_ms = payload
                            .pointer("/d/heartbeat_interval")
                            .and_then(Value::as_u64)
                            .unwrap_or(41250);
                        let hb_tx = out_tx.clone();
                        let hb_seq = Arc::clone(&seq);
                        if let Some(h) = heartbeat_handle.take() {
                            h.abort();
                        }
                        heartbeat_handle = Some(tokio::spawn(async move {
                            let mut ticker = tokio::time::interval(Duration::from_millis(interval_ms));
                            ticker.tick().await;
                            loop {
                                ticker.tick().await;
                                let s = hb_seq.load(Ordering::Relaxed);
                                let d = if s < 0 { Value::Null } else { json!(s) };
                                if hb_tx.send(json!({ "op": 1, "d": d }).to_string()).is_err() {
                                    break;
                                }
                            }
                        }));

                        // Identify
                        let identify = json!({
                            "op": 2,
                            "d": {
                                "token": token,
                                "capabilities": 16381,
                                "properties": {
                                    "os": "Linux",
                                    "browser": "Chrome",
                                    "device": "",
                                    "system_locale": "en-US",
                                    "browser_user_agent": DISCORD_USER_AGENT,
                                    "browser_version": "131.0.0.0",
                                    "os_version": "",
                                    "release_channel": "stable",
                                    "client_build_number": 355000
                                },
                                "presence": {
                                    "status": "online",
                                    "since": 0,
                                    "activities": [],
                                    "afk": false
                                },
                                "compress": false
                            }
                        });
                        let _ = out_tx.send(identify.to_string());
                    }
                    1 => {
                        // Immediate heartbeat request
                        let s = seq.load(Ordering::Relaxed);
                        let d = if s < 0 { Value::Null } else { json!(s) };
                        let _ = out_tx.send(json!({ "op": 1, "d": d }).to_string());
                    }
                    7 | 9 => {
                        // Reconnect / Invalid session
                        break;
                    }
                    0 => {
                        let event_name = payload.get("t").and_then(Value::as_str).unwrap_or("");
                        if let Some(d) = payload.get("d") {
                            handle_dispatch(event_name, d, event_tx);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(h) = heartbeat_handle {
        h.abort();
    }
    writer.abort();
    Ok(shutdown)
}

fn handle_dispatch(event_name: &str, d: &Value, event_tx: &mpsc::UnboundedSender<AppEvent>) {
    match event_name {
        "READY" => {
            if let Some(evt) = parse_ready(d) {
                let _ = event_tx.send(evt);
            }
        }
        "MESSAGE_CREATE" => {
            if let Some(msg) = parse_message(d) {
                let _ = event_tx.send(AppEvent::MessageCreated(msg));
            }
        }
        "MESSAGE_UPDATE" => {
            let Some(channel_id) = d.get("channel_id").and_then(Value::as_str) else {
                return;
            };
            let Some(message_id) = d.get("id").and_then(Value::as_str) else {
                return;
            };
            let Some(raw) = d.get("content").and_then(Value::as_str) else {
                return;
            };
            if let Some(content) = sanitize_text_message(raw, 0) {
                let _ = event_tx.send(AppEvent::MessageUpdated {
                    channel_id: channel_id.to_string(),
                    message_id: message_id.to_string(),
                    content,
                });
            }
        }
        "MESSAGE_DELETE" => {
            if let (Some(channel_id), Some(message_id)) = (
                d.get("channel_id").and_then(Value::as_str),
                d.get("id").and_then(Value::as_str),
            ) {
                let _ = event_tx.send(AppEvent::MessageDeleted {
                    channel_id: channel_id.to_string(),
                    message_id: message_id.to_string(),
                });
            }
        }
        "VOICE_STATE_UPDATE" => {
            if let Some(vs) = parse_voice_state(d, None) {
                let _ = event_tx.send(AppEvent::VoiceStateUpdated(vs));
            }
        }
        "VOICE_SERVER_UPDATE" => {
            if let (Some(token), Some(guild_id), Some(endpoint)) = (
                d.get("token").and_then(Value::as_str),
                d.get("guild_id").and_then(Value::as_str),
                d.get("endpoint").and_then(Value::as_str),
            ) {
                let _ = event_tx.send(AppEvent::VoiceServerUpdated(VoiceServerInfo {
                    token: token.to_string(),
                    guild_id: guild_id.to_string(),
                    endpoint: endpoint.to_string(),
                }));
            }
        }
        "GUILD_MEMBER_LIST_UPDATE" => {
            if let Some((guild_id, members)) = parse_member_list_update(d) {
                if !members.is_empty() {
                    let _ = event_tx.send(AppEvent::GuildMembersLoaded { guild_id, members });
                }
            }
        }
        _ => {
            debug!(event = event_name, "unhandled gateway dispatch");
        }
    }
}

fn parse_ready(d: &Value) -> Option<AppEvent> {
    let user_val = d.get("user")?;
    let user = User {
        id: user_val.get("id")?.as_str()?.to_string(),
        username: user_val.get("username")?.as_str()?.to_string(),
        global_name: user_val
            .get("global_name")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        discriminator: user_val
            .get("discriminator")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        status: OnlineStatus::Online,
    };

    // Build lookup map of users from READY.users (used by user-client DMs & mentions)
    let mut user_lookup: HashMap<String, MentionUser> = HashMap::new();
    if let Some(users) = d.get("users").and_then(Value::as_array) {
        for u in users {
            if let Some(mu) = parse_mention_user(u) {
                user_lookup.insert(mu.id.clone(), mu);
            }
        }
    }

    let mut presence_lookup: HashMap<String, OnlineStatus> = HashMap::new();
    if let Some(presences) = d.get("presences").and_then(Value::as_array) {
        for p in presences {
            if let (Some(uid), Some(st)) = (
                p.pointer("/user/id").and_then(Value::as_str),
                p.get("status").and_then(Value::as_str),
            ) {
                presence_lookup.insert(uid.to_string(), OnlineStatus::from_str_lossy(st));
            }
        }
    }

    let mut dms = Vec::new();
    if let Some(private_channels) = d.get("private_channels").and_then(Value::as_array) {
        for ch in private_channels {
            let kind = ch.get("type").and_then(Value::as_u64).unwrap_or(0) as u8;
            if kind != 1 && kind != 3 {
                continue;
            }
            let Some(id) = ch.get("id").and_then(Value::as_str) else {
                continue;
            };
            let is_group = kind == 3;
            let mut recipient_ids = Vec::new();
            let mut recipient_names = Vec::new();
            let mut recipient_users = Vec::new();

            if let Some(rids) = ch.get("recipient_ids").and_then(Value::as_array) {
                for rid in rids.iter().filter_map(Value::as_str) {
                    recipient_ids.push(rid.to_string());
                    if let Some(mu) = user_lookup.get(rid) {
                        recipient_names.push(mu.display_name.clone());
                        recipient_users.push(mu.clone());
                    }
                }
            } else if let Some(recs) = ch.get("recipients").and_then(Value::as_array) {
                for r in recs {
                    if let Some(mu) = parse_mention_user(r) {
                        recipient_ids.push(mu.id.clone());
                        recipient_names.push(mu.display_name.clone());
                        recipient_users.push(mu);
                    }
                }
            }

            let name = ch
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    if recipient_names.is_empty() {
                        "Direct Message".to_string()
                    } else {
                        recipient_names.join(", ")
                    }
                });

            let status = recipient_ids
                .first()
                .and_then(|rid| presence_lookup.get(rid).copied())
                .unwrap_or(OnlineStatus::Offline);
            let last_message_id = ch
                .get("last_message_id")
                .and_then(Value::as_str)
                .map(ToString::to_string);

            dms.push(DmChannel {
                id: id.to_string(),
                name,
                is_group,
                recipient_ids,
                recipients: recipient_users,
                status,
                last_message_id,
                unread: false,
                mention_count: 0,
            });
        }
    }

    let mut guilds = Vec::new();
    let mut voice_states = Vec::new();

    if let Some(raw_guilds) = d.get("guilds").and_then(Value::as_array) {
        for g in raw_guilds {
            let Some(guild_id) = g.get("id").and_then(Value::as_str) else {
                continue;
            };
            let props = g.get("properties").unwrap_or(g);
            let guild_name = props
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Server")
                .to_string();

            let mut channels = Vec::new();
            if let Some(raw_channels) = g.get("channels").and_then(Value::as_array) {
                for c in raw_channels {
                    let kind = ChannelKind::from_discord_type(
                        c.get("type").and_then(Value::as_u64).unwrap_or(99) as u8,
                    );
                    if !matches!(kind, ChannelKind::Text | ChannelKind::Voice) {
                        continue;
                    }
                    let Some(cid) = c.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let cname = c
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("channel")
                        .to_string();
                    let position = c.get("position").and_then(Value::as_i64).unwrap_or(0) as i32;
                    let last_message_id = c
                        .get("last_message_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    channels.push(Channel {
                        id: cid.to_string(),
                        guild_id: Some(guild_id.to_string()),
                        name: cname,
                        kind,
                        position,
                        last_message_id,
                        unread: false,
                        mention_count: 0,
                    });
                }
            }
            channels.sort_by_key(|c| (matches!(c.kind, ChannelKind::Voice), c.position));

            let mut guild_presences: HashMap<String, OnlineStatus> = HashMap::new();
            if let Some(ps) = g.get("presences").and_then(Value::as_array) {
                for p in ps {
                    if let (Some(uid), Some(st)) = (
                        p.pointer("/user/id").and_then(Value::as_str),
                        p.get("status").and_then(Value::as_str),
                    ) {
                        guild_presences.insert(uid.to_string(), OnlineStatus::from_str_lossy(st));
                    }
                }
            }

            let mut members = Vec::new();
            if let Some(raw_members) = g.get("members").and_then(Value::as_array) {
                for m in raw_members {
                    if let Some(member) = parse_member(m, &guild_presences) {
                        members.push(member);
                    }
                }
            }

            if let Some(raw_vs) = g.get("voice_states").and_then(Value::as_array) {
                for vs in raw_vs {
                    if let Some(parsed) = parse_voice_state(vs, Some(guild_id.to_string())) {
                        voice_states.push(parsed);
                    }
                }
            }

            guilds.push(Guild {
                id: guild_id.to_string(),
                name: guild_name,
                channels,
                members,
                expanded: guilds.is_empty(),
            });
        }
    }

    // Parse Discord READY.read_state (entries may be nested under read_state.entries or a direct array)
    let mut read_states = Vec::new();
    let raw_read_entries = d
        .pointer("/read_state/entries")
        .and_then(Value::as_array)
        .or_else(|| d.get("read_state").and_then(Value::as_array));
    if let Some(entries) = raw_read_entries {
        for entry in entries {
            let Some(cid) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let last_message_id = entry
                .get("last_message_id")
                .and_then(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                });
            let mention_count = entry
                .get("mention_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            read_states.push(ReadStateEntry {
                channel_id: cid.to_string(),
                last_message_id,
                mention_count,
            });
        }
    }

    Some(AppEvent::GatewayReady {
        user,
        dms,
        guilds,
        voice_states,
        read_states,
    })
}

fn parse_member(m: &Value, presences: &HashMap<String, OnlineStatus>) -> Option<Member> {
    let u = m.get("user")?;
    let user_id = u.get("id")?.as_str()?.to_string();
    let username = u.get("username")?.as_str()?.to_string();
    let display_name = m
        .get("nick")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            u.get("global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&username)
        .to_string();
    let status = presences
        .get(&user_id)
        .copied()
        .or_else(|| {
            m.pointer("/presence/status")
                .and_then(Value::as_str)
                .map(OnlineStatus::from_str_lossy)
        })
        .unwrap_or(OnlineStatus::Offline);
    Some(Member {
        user_id,
        display_name,
        username,
        status,
    })
}

fn parse_member_list_update(d: &Value) -> Option<(String, Vec<Member>)> {
    let guild_id = d.get("guild_id")?.as_str()?.to_string();
    let ops = d.get("ops")?.as_array()?;
    let empty_presences = HashMap::new();
    let mut members = Vec::new();
    for op in ops {
        if let Some(items) = op.get("items").and_then(Value::as_array) {
            for item in items {
                if let Some(m) = item.get("member") {
                    if let Some(parsed) = parse_member(m, &empty_presences) {
                        members.push(parsed);
                    }
                }
            }
        }
    }
    Some((guild_id, members))
}

fn parse_mention_user(u: &Value) -> Option<MentionUser> {
    let id = u.get("id")?.as_str()?.to_string();
    let username = u.get("username")?.as_str()?.to_string();
    let display_name = u
        .get("global_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&username)
        .to_string();
    Some(MentionUser {
        id,
        username,
        display_name,
    })
}

fn parse_message(d: &Value) -> Option<Message> {
    let id = d.get("id")?.as_str()?.to_string();
    let channel_id = d.get("channel_id")?.as_str()?.to_string();
    let author = d.get("author")?;
    let author_id = author.get("id")?.as_str()?.to_string();
    let author_name = author
        .get("global_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| author.get("username").and_then(Value::as_str))
        .unwrap_or("Unknown")
        .to_string();
    let mentions: Vec<MentionUser> = d
        .get("mentions")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_mention_user).collect())
        .unwrap_or_default();
    let raw_content = d.get("content").and_then(Value::as_str).unwrap_or("");
    let attachments = d
        .get("attachments")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let embeds = d
        .get("embeds")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let media = extract_media_attachments(raw_content, attachments, embeds);
    let raw_cleaned = sanitize_text_message(raw_content, attachments.len()).or_else(|| {
        if !media.is_empty() {
            Some(if media.iter().any(|m| m.is_gif) {
                "[gif]".to_string()
            } else {
                "[image]".to_string()
            })
        } else {
            None
        }
    })?;
    let content = format_incoming_mentions(&raw_cleaned, &mentions, None);
    let (timestamp, timestamp_ms) = d
        .get("timestamp")
        .and_then(Value::as_str)
        .map(format_discord_timestamp_full)
        .unwrap_or_else(|| ("--:--".to_string(), 0));
    let edited = d
        .get("edited_timestamp")
        .map(|v| !v.is_null())
        .unwrap_or(false);
    let reply_to = if let Some(ref_val) = d.get("referenced_message").filter(|v| v.is_object()) {
        let ref_id = ref_val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ref_author = ref_val
            .get("author")
            .and_then(|a| {
                a.get("global_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| a.get("username").and_then(Value::as_str))
            })
            .unwrap_or("Unknown")
            .to_string();
        let ref_mentions: Vec<MentionUser> = ref_val
            .get("mentions")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_mention_user).collect())
            .unwrap_or_default();
        let ref_content = ref_val
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let ref_att_len = ref_val
            .get("attachments")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let formatted_ref = format_incoming_mentions(ref_content, &ref_mentions, None);
        Some(ReplyReference {
            message_id: ref_id,
            author_name: ref_author,
            content_preview: format_reply_preview(&formatted_ref, ref_att_len, 90),
        })
    } else if let Some(ref_id) = d
        .pointer("/message_reference/message_id")
        .and_then(Value::as_str)
    {
        Some(ReplyReference {
            message_id: ref_id.to_string(),
            author_name: String::new(),
            content_preview: String::new(),
        })
    } else {
        None
    };

    Some(Message {
        id,
        channel_id,
        author_id,
        author_name,
        content,
        timestamp,
        timestamp_ms,
        edited,
        reply_to,
        mentions,
        media,
    })
}

fn parse_voice_state(d: &Value, default_guild_id: Option<String>) -> Option<VoiceStatePayload> {
    let user_id = d.get("user_id")?.as_str()?.to_string();
    let guild_id = d
        .get("guild_id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or(default_guild_id);
    let channel_id = d
        .get("channel_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let session_id = d
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let display_name = d.pointer("/member/nick").and_then(Value::as_str).filter(|s| !s.is_empty())
        .or_else(|| {
            d.pointer("/member/user/global_name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| d.pointer("/member/user/username").and_then(Value::as_str))
        .map(ToString::to_string);

    Some(VoiceStatePayload {
        guild_id,
        channel_id,
        user_id,
        display_name,
        session_id,
        self_mute: d.get("self_mute").and_then(Value::as_bool).unwrap_or(false),
        self_deaf: d.get("self_deaf").and_then(Value::as_bool).unwrap_or(false),
        mute: d.get("mute").and_then(Value::as_bool).unwrap_or(false),
        deaf: d.get("deaf").and_then(Value::as_bool).unwrap_or(false),
    })
}
