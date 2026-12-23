use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::discord::rest::{SearchApiParams, SearchApiScope};
use crate::discord::search::ParsedSearchQuery;
use crate::discord::{format_incoming_mentions, format_reply_preview};
use crate::media::{DecodedMedia, demo_animated_preview};
use crate::model::{
    ActiveChat, AppEvent, AuthState, Channel, ChannelKind, DmChannel, Guild, MediaAttachment,
    Member, MentionUser, Message, OnlineStatus, ReplyReference, User, VoiceConnectionState,
    VoiceParticipant, VoiceStatePayload,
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

/// Per-channel pagination & historical time-travel state.
#[derive(Debug, Clone, Default)]
pub struct ChannelHistoryState {
    pub loading_older: bool,
    pub loading_newer: bool,
    pub reached_beginning: bool,
    pub viewing_historical: bool,
    pub historical_anchor_label: Option<String>,
}

/// Search popup accessed via `Shift + S` to filter items in the currently focused bento box,
/// or query full Discord history through time when focused on Chat.
#[derive(Debug, Clone)]
pub struct SearchPopupState {
    pub open: bool,
    pub scope: FocusPane,
    pub query: String,
    pub selected: usize,
    pub remote_active: bool,
    pub remote_loading: bool,
    pub remote_indexing: bool,
    pub remote_error: Option<String>,
    pub remote_results: Vec<Message>,
    pub remote_total: usize,
    pub remote_offset: usize,
    pub remote_request_id: u64,
}

impl Default for SearchPopupState {
    fn default() -> Self {
        Self {
            open: false,
            scope: FocusPane::Chat,
            query: String::new(),
            selected: 0,
            remote_active: false,
            remote_loading: false,
            remote_indexing: false,
            remote_error: None,
            remote_results: Vec::new(),
            remote_total: 0,
            remote_offset: 0,
            remote_request_id: 0,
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
    RemoteChatMessage {
        channel_id: String,
        message_id: String,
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

/// Tracks active Tab-cycling state for `@` mention autocomplete in Chat Compose mode.
#[derive(Debug, Clone)]
pub struct MentionTabState {
    pub start_char: usize,
    pub matches: Vec<MentionUser>,
    pub idx: usize,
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
    LoadOlderMessages {
        channel_id: String,
        before_id: String,
    },
    LoadNewerMessages {
        channel_id: String,
        after_id: String,
    },
    JumpToMessage {
        channel_id: String,
        message_id: String,
    },
    SearchHistory {
        request_id: u64,
        scope: SearchApiScope,
        params: SearchApiParams,
    },
    SubscribeGuild {
        guild_id: String,
        channel_id: String,
    },
    SendMessage {
        channel_id: String,
        content: String,
        reply_to_message_id: Option<String>,
    },
    AckMessage {
        channel_id: String,
        message_id: String,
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
    pub channel_history: HashMap<String, ChannelHistoryState>,
    /// Global cache of user_id -> MentionUser for reliable `@` resolution & display.
    pub known_users: HashMap<String, MentionUser>,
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
    pub visible_chat_rows: usize,
    pub selected_chat_msg: Option<usize>,
    pub highlighted_message_id: Option<String>,
    pub replying_to: Option<ReplyReference>,
    pub input_buffer: String,
    pub input_cursor: usize,
    pub mention_tab: Option<MentionTabState>,
    /// Explicit `(token_without_at, user_id)` mappings recorded via Tab completion.
    pub pending_mentions: Vec<(String, String)>,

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

    // Image & GIF support (global toggle, default OFF, toggled via `Shift + P`, zoom via `Shift + Z`)
    pub media_enabled: bool,
    pub media_zoomed: bool,
    pub media_cache: HashMap<String, Arc<DecodedMedia>>,
    pub media_loading: HashSet<String>,
    pub media_frame_idx: usize,
    pub selected_media_idx: usize,

    // Per-channel last read message IDs (persisted across restarts)
    pub last_read_message_ids: HashMap<String, String>,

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
        let last_read_message_ids = persisted.last_read_message_ids.clone();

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
            channel_history: HashMap::new(),
            known_users: HashMap::new(),
            voice_participants: HashMap::new(),
            focus: initial_focus,
            chat_composing: false,
            selected_dm: 0,
            selected_server_row: 0,
            selected_member: 0,
            active_chat: None,
            chat_scroll: 0,
            visible_chat_rows: 16,
            selected_chat_msg: None,
            highlighted_message_id: None,
            replying_to: None,
            input_buffer: String::new(),
            input_cursor: 0,
            mention_tab: None,
            pending_mentions: Vec::new(),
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
            media_zoomed: false,
            media_cache: HashMap::new(),
            media_loading: HashSet::new(),
            media_frame_idx: 0,
            selected_media_idx: 0,
            last_read_message_ids,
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
            last_read_message_ids: self.last_read_message_ids.clone(),
        }
    }

    pub fn has_modal_open(&self) -> bool {
        self.audio_menu.open || self.audio_levels_menu.open || self.search_popup.open
    }

    /// Total unread DMs count for sidebar header badge.
    pub fn unread_dm_count(&self) -> usize {
        self.dms.iter().filter(|d| d.unread).count()
    }

    /// Total unread text channels across all servers.
    pub fn unread_guild_channel_count(&self) -> usize {
        self.guilds
            .iter()
            .flat_map(|g| g.channels.iter())
            .filter(|c| c.unread)
            .count()
    }

    /// Marks a channel as read up to `message_id`, updates persisted state, and emits Discord ACK.
    fn mark_channel_read(&mut self, channel_id: &str, latest_msg_id: Option<&str>) -> Vec<AppAction> {
        let mut ack_id = latest_msg_id.map(ToString::to_string);

        for dm in &mut self.dms {
            if dm.id == channel_id {
                dm.unread = false;
                dm.mention_count = 0;
                if ack_id.is_none() {
                    ack_id = dm.last_message_id.clone();
                } else {
                    dm.last_message_id = ack_id.clone();
                }
            }
        }
        for g in &mut self.guilds {
            for ch in &mut g.channels {
                if ch.id == channel_id {
                    ch.unread = false;
                    ch.mention_count = 0;
                    if ack_id.is_none() {
                        ack_id = ch.last_message_id.clone();
                    } else {
                        ch.last_message_id = ack_id.clone();
                    }
                }
            }
        }

        let mut actions = Vec::new();
        if let Some(msg_id) = ack_id {
            let should_advance = self
                .last_read_message_ids
                .get(channel_id)
                .map_or(true, |prev| is_newer_snowflake(&msg_id, prev));
            if should_advance {
                self.last_read_message_ids
                    .insert(channel_id.to_string(), msg_id.clone());
                if !self.demo_mode {
                    actions.push(AppAction::AckMessage {
                        channel_id: channel_id.to_string(),
                        message_id: msg_id,
                    });
                }
            }
        }
        actions
    }

    /// Marks a non-active channel as unread when a new message arrives.
    fn mark_channel_unread(&mut self, channel_id: &str, message_id: &str, mentioned_me: bool) {
        for dm in &mut self.dms {
            if dm.id == channel_id {
                dm.unread = true;
                dm.last_message_id = Some(message_id.to_string());
                if mentioned_me {
                    dm.mention_count = dm.mention_count.saturating_add(1);
                }
            }
        }
        for g in &mut self.guilds {
            for ch in &mut g.channels {
                if ch.id == channel_id {
                    ch.unread = true;
                    ch.last_message_id = Some(message_id.to_string());
                    if mentioned_me {
                        ch.mention_count = ch.mention_count.saturating_add(1);
                    }
                }
            }
        }
    }

    fn record_user(&mut self, id: String, username: String, display_name: String) {
        if id.is_empty() {
            return;
        }
        self.known_users.insert(
            id.clone(),
            MentionUser {
                id,
                username,
                display_name,
            },
        );
    }

    fn index_known_users_from_state(&mut self) {
        if let Some(me) = self.current_user.clone() {
            self.record_user(me.id.clone(), me.username.clone(), me.display_name().to_string());
        }
        let dms = self.dms.clone();
        for dm in dms {
            for r in dm.recipients {
                self.record_user(r.id, r.username, r.display_name);
            }
        }
        let guilds = self.guilds.clone();
        for g in guilds {
            for m in g.members {
                self.record_user(m.user_id, m.username, m.display_name);
            }
        }
    }

    /// Hydrates missing reply previews (via `message_id` lookup) and resolves any
    /// remaining `<@USER_ID>` mention tokens in messages using `known_users`.
    fn hydrate_channel_messages(&mut self, channel_id: &str) {
        // First pass: index authors & mentioned users from messages.
        if let Some(msgs) = self.messages_by_channel.get(channel_id) {
            let mut to_record = Vec::new();
            for m in msgs {
                for mu in &m.mentions {
                    to_record.push(mu.clone());
                }
                if !self.known_users.contains_key(&m.author_id) {
                    to_record.push(MentionUser {
                        id: m.author_id.clone(),
                        username: m.author_name.clone(),
                        display_name: m.author_name.clone(),
                    });
                }
            }
            for u in to_record {
                self.record_user(u.id, u.username, u.display_name);
            }
        }

        // Snapshot message lookup for resolving missing reply previews.
        let msg_lookup: HashMap<String, (String, String)> = self
            .messages_by_channel
            .get(channel_id)
            .map(|list| {
                list.iter()
                    .map(|m| {
                        (
                            m.id.clone(),
                            (
                                m.author_name.clone(),
                                format_reply_preview(&m.content, m.media.len(), 90),
                            ),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let known = &self.known_users;
        if let Some(msgs) = self.messages_by_channel.get_mut(channel_id) {
            for m in msgs.iter_mut() {
                if m.content.contains("<@") {
                    m.content = format_incoming_mentions(&m.content, &m.mentions, Some(known));
                }
                if let Some(reply) = m.reply_to.as_mut() {
                    if reply.content_preview.is_empty() || reply.author_name.is_empty() {
                        if let Some((author, preview)) = msg_lookup.get(&reply.message_id) {
                            if reply.author_name.is_empty() {
                                reply.author_name = author.clone();
                            }
                            if reply.content_preview.is_empty() {
                                reply.content_preview = preview.clone();
                            }
                        } else if reply.content_preview.is_empty() {
                            reply.content_preview = "[original message not loaded]".to_string();
                        }
                    } else if reply.content_preview.contains("<@") {
                        reply.content_preview =
                            format_incoming_mentions(&reply.content_preview, &[], Some(known));
                    }
                }
            }
        }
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
                recipient_ids: vec!["100001".into()],
                recipients: vec![MentionUser {
                    id: "100001".into(),
                    username: "alex_rs".into(),
                    display_name: "Alex".into(),
                }],
                status: OnlineStatus::Online,
                last_message_id: Some("200010".into()),
                unread: true,
                mention_count: 1,
            },
            DmChannel {
                id: "dm_core".into(),
                name: "Rust TUI Squad".into(),
                is_group: true,
                recipient_ids: vec!["100001".into(), "100002".into(), "100003".into()],
                recipients: vec![
                    MentionUser {
                        id: "100001".into(),
                        username: "alex_rs".into(),
                        display_name: "Alex".into(),
                    },
                    MentionUser {
                        id: "100002".into(),
                        username: "maya".into(),
                        display_name: "Maya".into(),
                    },
                    MentionUser {
                        id: "100003".into(),
                        username: "kai_dev".into(),
                        display_name: "Kai".into(),
                    },
                ],
                status: OnlineStatus::Online,
                last_message_id: None,
                unread: false,
                mention_count: 0,
            },
            DmChannel {
                id: "dm_maya".into(),
                name: "Maya".into(),
                is_group: false,
                recipient_ids: vec!["100002".into()],
                recipients: vec![MentionUser {
                    id: "100002".into(),
                    username: "maya".into(),
                    display_name: "Maya".into(),
                }],
                status: OnlineStatus::Idle,
                last_message_id: None,
                unread: false,
                mention_count: 0,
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
                        last_message_id: Some("m3".into()),
                        unread: false,
                        mention_count: 0,
                    },
                    Channel {
                        id: "c_tui".into(),
                        guild_id: Some("g_rust".into()),
                        name: "ratatui-dev".into(),
                        kind: ChannelKind::Text,
                        position: 1,
                        last_message_id: Some("200020".into()),
                        unread: true,
                        mention_count: 0,
                    },
                    Channel {
                        id: "vc_lounge".into(),
                        guild_id: Some("g_rust".into()),
                        name: "Voice Lounge".into(),
                        kind: ChannelKind::Voice,
                        position: 2,
                        last_message_id: None,
                        unread: false,
                        mention_count: 0,
                    },
                    Channel {
                        id: "vc_standup".into(),
                        guild_id: Some("g_rust".into()),
                        name: "Standup".into(),
                        kind: ChannelKind::Voice,
                        position: 3,
                        last_message_id: None,
                        unread: false,
                        mention_count: 0,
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
                        user_id: "100001".into(),
                        display_name: "Alex".into(),
                        username: "alex_rs".into(),
                        status: OnlineStatus::Online,
                    },
                    Member {
                        user_id: "100002".into(),
                        display_name: "Maya".into(),
                        username: "maya".into(),
                        status: OnlineStatus::Idle,
                    },
                    Member {
                        user_id: "100003".into(),
                        display_name: "Kai".into(),
                        username: "kai_dev".into(),
                        status: OnlineStatus::Dnd,
                    },
                    Member {
                        user_id: "100004".into(),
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
                        last_message_id: None,
                        unread: false,
                        mention_count: 0,
                    },
                    Channel {
                        id: "vc_squad".into(),
                        guild_id: Some("g_gaming".into()),
                        name: "Squad Comms".into(),
                        kind: ChannelKind::Voice,
                        position: 1,
                        last_message_id: None,
                        unread: false,
                        mention_count: 0,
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
                        user_id: "100003".into(),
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
                    user_id: "100001".into(),
                    display_name: "Alex".into(),
                    self_mute: false,
                    self_deaf: false,
                    server_mute: false,
                    server_deaf: false,
                    speaking: true,
                },
                VoiceParticipant {
                    user_id: "100002".into(),
                    display_name: "Maya".into(),
                    self_mute: true,
                    self_deaf: false,
                    server_mute: false,
                    server_deaf: false,
                    speaking: false,
                },
            ],
        );

        let now_ms = chrono::Local::now().timestamp_millis();
        self.messages_by_channel.insert(
            "c_general".into(),
            vec![
                Message {
                    id: "m1".into(),
                    channel_id: "c_general".into(),
                    author_id: "100001".into(),
                    author_name: "Alex".into(),
                    content: "Welcome to rustcord — type @al + Tab in Compose to ping users!".into(),
                    timestamp: "15:20".into(),
                    timestamp_ms: now_ms - 600_000,
                    edited: false,
                    reply_to: None,
                    mentions: Vec::new(),
                    media: Vec::new(),
                },
                Message {
                    id: "m2".into(),
                    channel_id: "c_general".into(),
                    author_id: "100002".into(),
                    author_name: "Maya".into(),
                    content: "Press Shift+P to view all images/GIFs currently visible in chat, and [/] to cycle.".into(),
                    timestamp: "15:22".into(),
                    timestamp_ms: now_ms - 300_000,
                    edited: false,
                    reply_to: None,
                    mentions: Vec::new(),
                    media: vec![MediaAttachment {
                        url: "demo://wave1.gif".into(),
                        filename: "wave1.gif".into(),
                        is_gif: true,
                    }],
                },
                Message {
                    id: "m3".into(),
                    channel_id: "c_general".into(),
                    author_id: "100003".into(),
                    author_name: "Kai".into(),
                    content: "Replying directly with full preview visible — press 'r' on a message to reply!".into(),
                    timestamp: "15:25".into(),
                    timestamp_ms: now_ms - 60_000,
                    edited: false,
                    reply_to: Some(ReplyReference {
                        message_id: "m2".into(),
                        author_name: "Maya".into(),
                        content_preview: "Press Shift+P to view all images/GIFs currently visible in chat, and [/] to cycle.".into(),
                    }),
                    mentions: Vec::new(),
                    media: vec![MediaAttachment {
                        url: "demo://wave2.gif".into(),
                        filename: "wave2.gif".into(),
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
                author_id: "100001".into(),
                author_name: "Alex".into(),
                content: "Hey! Ready to hop in Voice Lounge?".into(),
                timestamp: "15:18".into(),
                timestamp_ms: now_ms - 900_000,
                edited: false,
                reply_to: None,
                mentions: Vec::new(),
                media: Vec::new(),
            }],
        );

        self.media_cache.insert(
            "demo://wave1.gif".into(),
            Arc::new(demo_animated_preview("demo://wave1.gif", "wave1.gif")),
        );
        self.media_cache.insert(
            "demo://wave2.gif".into(),
            Arc::new(demo_animated_preview("demo://wave2.gif", "wave2.gif")),
        );

        self.index_known_users_from_state();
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
            "Demo mode — Shift+←/→: boxes | Enter: compose (@+Tab) | r: reply | Shift+P: media"
                .into();
        self.status_is_error = false;
    }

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

    pub fn active_history_state(&self) -> ChannelHistoryState {
        self.active_chat
            .as_ref()
            .and_then(|c| self.channel_history.get(c.channel_id()))
            .cloned()
            .unwrap_or_default()
    }

    /// Triggers automatic bidirectional history pagination when scrolling near the top
    /// (older messages via `before=`) or near the bottom while viewing historical context
    /// (newer messages via `after=`).
    fn maybe_trigger_history_pagination(&mut self) -> Vec<AppAction> {
        if self.demo_mode {
            return Vec::new();
        }
        let Some(channel_id) = self.active_chat.as_ref().map(|c| c.channel_id().to_string()) else {
            return Vec::new();
        };
        let msgs_len = self
            .messages_by_channel
            .get(&channel_id)
            .map_or(0, Vec::len);
        if msgs_len == 0 {
            return Vec::new();
        }

        let oldest_id = self.messages_by_channel[&channel_id][0].id.clone();
        let newest_id = self.messages_by_channel[&channel_id][msgs_len - 1]
            .id
            .clone();
        let mut actions = Vec::new();

        let hist = self.channel_history.entry(channel_id.clone()).or_default();

        // Near the top of loaded history -> fetch 100 older messages.
        let near_top = msgs_len.saturating_sub(self.chat_scroll) <= self.visible_chat_rows + 8;
        if near_top && !hist.loading_older && !hist.reached_beginning {
            hist.loading_older = true;
            actions.push(AppAction::LoadOlderMessages {
                channel_id: channel_id.clone(),
                before_id: oldest_id,
            });
        }

        // Viewing historical time-travel slice and scrolled near its bottom -> fetch 100 newer messages.
        if hist.viewing_historical && !hist.loading_newer && self.chat_scroll <= 6 {
            hist.loading_newer = true;
            actions.push(AppAction::LoadNewerMessages {
                channel_id,
                after_id: newest_id,
            });
        }

        actions
    }

    /// Exits historical time-travel view and reloads the live latest messages for the active chat.
    pub fn jump_to_present(&mut self) -> Vec<AppAction> {
        let Some(channel_id) = self.active_chat.as_ref().map(|c| c.channel_id().to_string()) else {
            return Vec::new();
        };
        let hist = self.channel_history.entry(channel_id.clone()).or_default();
        hist.viewing_historical = false;
        hist.historical_anchor_label = None;
        hist.loading_older = false;
        hist.loading_newer = false;
        hist.reached_beginning = false;
        self.chat_scroll = 0;
        self.selected_chat_msg = None;
        self.highlighted_message_id = None;
        self.status_message = "Returned to present (live chat)".into();
        if self.demo_mode {
            Vec::new()
        } else {
            vec![AppAction::LoadMessages { channel_id }]
        }
    }

    /// Returns the slice of messages currently within the visible viewport of the Chat box
    /// (respecting `chat_scroll` and `visible_chat_rows`), so `Shift + P` displays ONLY
    /// recently visible images/GIFs rather than entire ancient conversation history.
    pub fn visible_messages(&self) -> &[Message] {
        let msgs = self.active_messages();
        if msgs.is_empty() {
            return &[];
        }
        // Estimate how many messages fit in the visible viewport (~1-2 rows per message).
        let window_msgs = self.visible_chat_rows.clamp(4, 30);
        let end = msgs.len().saturating_sub(self.chat_scroll).clamp(1, msgs.len());
        let start = end.saturating_sub(window_msgs);
        &msgs[start..end]
    }

    /// Returns deduplicated `(author, MediaAttachment)` items from messages currently
    /// inside the visible chat viewport (oldest to newest within view).
    pub fn visible_channel_media(&self) -> Vec<(String, MediaAttachment)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for m in self.visible_messages() {
            for att in &m.media {
                if seen.insert(att.url.clone()) {
                    out.push((m.author_name.clone(), att.clone()));
                }
            }
        }
        out
    }

    /// Returns all currently visible media items paired with their decoded frames (if loaded),
    /// along with the active focused index for `[` / `]` cycling.
    pub fn preview_media_items(
        &self,
    ) -> Vec<(String, MediaAttachment, Option<Arc<DecodedMedia>>)> {
        if !self.media_enabled {
            return Vec::new();
        }
        self.visible_channel_media()
            .into_iter()
            .map(|(author, att)| {
                let decoded = self.media_cache.get(&att.url).cloned();
                (author, att, decoded)
            })
            .collect()
    }

    /// Advances animated GIF frame index if any currently visible media item is animated.
    pub fn tick_media_animation(&mut self) -> bool {
        if !self.media_enabled || self.has_modal_open() {
            return false;
        }
        let has_animated = self
            .preview_media_items()
            .iter()
            .any(|(_, _, d)| d.as_ref().is_some_and(|m| m.frames.len() > 1));
        if has_animated {
            self.media_frame_idx = self.media_frame_idx.wrapping_add(1);
            return true;
        }
        false
    }

    pub fn queue_media_fetches_for_visible_chat(&mut self) -> Vec<AppAction> {
        if !self.media_enabled {
            return Vec::new();
        }
        let mut actions = Vec::new();
        for (_, att) in self.visible_channel_media() {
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

    /// Cycles the focused media tile among currently visible images/GIFs (`-1` prev, `+1` next).
    pub fn cycle_visible_media(&mut self, delta: isize) -> Vec<AppAction> {
        if !self.media_enabled {
            return Vec::new();
        }
        let items = self.visible_channel_media();
        if items.is_empty() {
            self.status_message = "No images/GIFs in the currently visible chat view".into();
            return Vec::new();
        }
        let len = items.len() as isize;
        let current = self.selected_media_idx.min(items.len() - 1) as isize;
        self.selected_media_idx = (current + delta).rem_euclid(len) as usize;
        self.media_frame_idx = 0;
        let (author, att) = &items[self.selected_media_idx];
        self.status_message = format!(
            "Media {}/{}: {} (by {author})",
            self.selected_media_idx + 1,
            items.len(),
            att.filename
        );
        self.queue_media_fetches_for_visible_chat()
    }

    /// Builds the deduplicated `@` mention candidate list for the active chat.
    pub fn mention_candidates_for_active_chat(&self) -> Vec<MentionUser> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        // 1. Active guild members (or DM recipients)
        match &self.active_chat {
            Some(ActiveChat::GuildChannel { guild_id, .. }) => {
                if let Some(g) = self.guilds.iter().find(|g| &g.id == guild_id) {
                    for m in &g.members {
                        if seen.insert(m.user_id.clone()) {
                            out.push(MentionUser {
                                id: m.user_id.clone(),
                                username: m.username.clone(),
                                display_name: m.display_name.clone(),
                            });
                        }
                    }
                }
            }
            Some(ActiveChat::Dm { channel_id, .. }) => {
                if let Some(dm) = self.dms.iter().find(|d| &d.id == channel_id) {
                    for r in &dm.recipients {
                        if seen.insert(r.id.clone()) {
                            out.push(r.clone());
                        }
                    }
                }
            }
            None => {}
        }

        // 2. Active VC participants
        for p in self.active_vc_participants() {
            if seen.insert(p.user_id.clone()) {
                let u = self
                    .known_users
                    .get(&p.user_id)
                    .cloned()
                    .unwrap_or_else(|| MentionUser {
                        id: p.user_id.clone(),
                        username: p.display_name.clone(),
                        display_name: p.display_name.clone(),
                    });
                out.push(u);
            }
        }

        // 3. Authors & mentioned users from loaded messages in the active channel
        for m in self.active_messages().iter().rev() {
            if seen.insert(m.author_id.clone()) {
                let u = self
                    .known_users
                    .get(&m.author_id)
                    .cloned()
                    .unwrap_or_else(|| MentionUser {
                        id: m.author_id.clone(),
                        username: m.author_name.clone(),
                        display_name: m.author_name.clone(),
                    });
                out.push(u);
            }
            for mu in &m.mentions {
                if seen.insert(mu.id.clone()) {
                    out.push(mu.clone());
                }
            }
        }

        // 4. Special Discord broadcast mentions in guild channels
        if matches!(self.active_chat, Some(ActiveChat::GuildChannel { .. })) {
            out.push(MentionUser {
                id: "everyone".into(),
                username: "everyone".into(),
                display_name: "everyone".into(),
            });
            out.push(MentionUser {
                id: "here".into(),
                username: "here".into(),
                display_name: "here".into(),
            });
        }

        out
    }

    /// Detects an active `@prefix` token immediately before `input_cursor`.
    /// Returns `(at_char_idx, cursor_char_idx, prefix_without_at)`.
    pub fn active_mention_query(&self) -> Option<(usize, usize, String)> {
        if !self.chat_composing {
            return None;
        }
        let chars: Vec<char> = self.input_buffer.chars().collect();
        let cursor = self.input_cursor.min(chars.len());
        let mut i = cursor;
        while i > 0 {
            let ch = chars[i - 1];
            if ch == '@' {
                // Must start at index 0 or right after whitespace
                if i == 1 || chars[i - 2].is_whitespace() {
                    let prefix: String = chars[i..cursor].iter().collect();
                    return Some((i - 1, cursor, prefix));
                }
                return None;
            }
            if ch.is_whitespace() {
                return None;
            }
            i -= 1;
        }
        None
    }

    /// Returns ranked `@` mention suggestions for the current `@prefix` at the cursor.
    pub fn mention_suggestions(&self) -> Vec<MentionUser> {
        let Some((_, _, prefix)) = self.active_mention_query() else {
            return Vec::new();
        };
        let q = prefix.to_ascii_lowercase();
        let candidates = self.mention_candidates_for_active_chat();

        let mut prefix_hits = Vec::new();
        let mut contains_hits = Vec::new();
        for c in candidates {
            let u_low = c.username.to_ascii_lowercase();
            let d_low = c.display_name.to_ascii_lowercase();
            if q.is_empty() || u_low.starts_with(&q) || d_low.starts_with(&q) {
                prefix_hits.push(c);
            } else if u_low.contains(&q) || d_low.contains(&q) {
                contains_hits.push(c);
            }
        }
        prefix_hits.extend(contains_hits);
        prefix_hits
    }

    /// Completes or cycles the `@` mention at the cursor when pressing `Tab` / `Shift+Tab`.
    fn autocomplete_mention_tab(&mut self, backwards: bool) {
        let Some((at_idx, cursor_idx, _)) = self.active_mention_query() else {
            return;
        };

        let chosen = if let Some(state) = self.mention_tab.as_mut() {
            if state.start_char == at_idx && !state.matches.is_empty() {
                let len = state.matches.len() as isize;
                let delta = if backwards { -1 } else { 1 };
                state.idx = (state.idx as isize + delta).rem_euclid(len) as usize;
                Some(state.matches[state.idx].clone())
            } else {
                None
            }
        } else {
            None
        };

        let target = if let Some(c) = chosen {
            c
        } else {
            let matches = self.mention_suggestions();
            if matches.is_empty() {
                return;
            }
            let first = matches[0].clone();
            self.mention_tab = Some(MentionTabState {
                start_char: at_idx,
                matches,
                idx: 0,
            });
            first
        };

        // Prefer single-word handle (username if display_name contains spaces) so Tab cycling stays clean.
        let handle = if !target.username.contains(char::is_whitespace) {
            target.username.clone()
        } else {
            target.display_name.replace(' ', "_")
        };
        let replacement = format!("@{handle}");

        let start_byte = char_to_byte_idx(&self.input_buffer, at_idx);
        let end_byte = char_to_byte_idx(&self.input_buffer, cursor_idx);
        self.input_buffer
            .replace_range(start_byte..end_byte, &replacement);
        self.input_cursor = at_idx + replacement.chars().count();

        if target.id != "everyone" && target.id != "here" {
            self.pending_mentions.retain(|(tok, _)| !tok.eq_ignore_ascii_case(&handle));
            self.pending_mentions.push((handle, target.id));
        }
    }

    /// Converts `@username` / `@DisplayName` tokens into real Discord `<@USER_ID>` pings
    /// so other Discord clients actually receive a mention notification!
    pub fn resolve_outgoing_mentions(&self, text: &str) -> String {
        let mut pairs: Vec<(String, String)> = Vec::new();

        // Explicit Tab-completed mentions take highest priority.
        for (handle, uid) in &self.pending_mentions {
            pairs.push((handle.clone(), uid.clone()));
        }

        // Add all candidates from active chat + known_users (both username and display_name).
        for c in self.mention_candidates_for_active_chat() {
            if c.id == "everyone" || c.id == "here" {
                continue;
            }
            pairs.push((c.username.clone(), c.id.clone()));
            if !c.display_name.eq_ignore_ascii_case(&c.username) {
                pairs.push((c.display_name.clone(), c.id.clone()));
            }
        }
        for u in self.known_users.values() {
            pairs.push((u.username.clone(), u.id.clone()));
            if !u.display_name.eq_ignore_ascii_case(&u.username) {
                pairs.push((u.display_name.clone(), u.id.clone()));
            }
        }

        // Longest names first so "@Alex Smith" matches before "@Alex".
        pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        pairs.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));

        let mut out = String::with_capacity(text.len());
        let bytes = text.as_bytes();
        let mut i = 0;

        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch == '@' {
                let prev_ok = i == 0 || text[..i].chars().next_back().is_some_and(|p| p.is_whitespace() || matches!(p, '(' | '[' | '"' | '\''));
                if prev_ok {
                    let rest = &text[i + 1..];
                    // Preserve @everyone and @here verbatim
                    if starts_with_mention_token(rest, "everyone") {
                        out.push_str("@everyone");
                        i += 1 + "everyone".len();
                        continue;
                    }
                    if starts_with_mention_token(rest, "here") {
                        out.push_str("@here");
                        i += 1 + "here".len();
                        continue;
                    }
                    let mut matched = false;
                    for (name, uid) in &pairs {
                        if !name.is_empty() && starts_with_mention_token(rest, name) {
                            out.push_str(&format!("<@{uid}>"));
                            i += 1 + name.len();
                            matched = true;
                            break;
                        }
                    }
                    if matched {
                        continue;
                    }
                }
            }
            let _ = bytes;
            out.push(ch);
            i += ch.len_utf8();
        }

        out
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
                if self.search_popup.remote_active {
                    for m in &self.search_popup.remote_results {
                        out.push(SearchMatch {
                            label: format!("{} {}: {}", m.timestamp, m.author_name, m.content),
                            detail: String::new(),
                            target: SearchTarget::RemoteChatMessage {
                                channel_id: m.channel_id.clone(),
                                message_id: m.id.clone(),
                            },
                        });
                    }
                } else {
                    let parsed = ParsedSearchQuery::parse(&self.search_popup.query);
                    for (m_idx, m) in self.active_messages().iter().enumerate().rev() {
                        if parsed.matches_local(&m.author_name, &m.content, m.timestamp_ms) {
                            out.push(SearchMatch {
                                label: format!("{} {}: {}", m.timestamp, m.author_name, m.content),
                                detail: String::new(),
                                target: SearchTarget::ChatMessage { msg_idx: m_idx },
                            });
                        }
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
                read_states,
            } => {
                let uname = user.display_name().to_string();
                self.current_user = Some(user);
                self.dms = dms;
                self.guilds = guilds;
                self.index_known_users_from_state();
                self.voice_participants.clear();
                for vs in voice_states {
                    self.apply_voice_state(vs);
                }

                // Reconcile Discord READY.read_state + local persisted last_read_message_ids
                // so messages that arrived while rustcord was closed show unread badges immediately!
                let rs_map: HashMap<String, (Option<String>, u32)> = read_states
                    .into_iter()
                    .map(|e| (e.channel_id, (e.last_message_id, e.mention_count)))
                    .collect();

                for dm in &mut self.dms {
                    let (discord_read, mentions) = rs_map
                        .get(&dm.id)
                        .cloned()
                        .unwrap_or((None, 0));
                    let local_read = self.last_read_message_ids.get(&dm.id).cloned();
                    let baseline = newest_snowflake_opt(discord_read.as_deref(), local_read.as_deref());
                    if let Some(ref b) = baseline {
                        self.last_read_message_ids
                            .entry(dm.id.clone())
                            .or_insert_with(|| b.clone());
                    }
                    dm.mention_count = mentions;
                    dm.unread = mentions > 0
                        || match (dm.last_message_id.as_deref(), baseline.as_deref()) {
                            (Some(last_msg), Some(read_msg)) => is_newer_snowflake(last_msg, read_msg),
                            (Some(_), None) => true,
                            _ => false,
                        };
                }

                for g in &mut self.guilds {
                    for ch in &mut g.channels {
                        if ch.kind != ChannelKind::Text {
                            continue;
                        }
                        let (discord_read, mentions) = rs_map
                            .get(&ch.id)
                            .cloned()
                            .unwrap_or((None, 0));
                        let local_read = self.last_read_message_ids.get(&ch.id).cloned();
                        let baseline =
                            newest_snowflake_opt(discord_read.as_deref(), local_read.as_deref());
                        if let Some(ref b) = baseline {
                            self.last_read_message_ids
                                .entry(ch.id.clone())
                                .or_insert_with(|| b.clone());
                        }
                        ch.mention_count = mentions;
                        ch.unread = mentions > 0
                            || match (ch.last_message_id.as_deref(), baseline.as_deref()) {
                                (Some(last_msg), Some(read_msg)) => {
                                    is_newer_snowflake(last_msg, read_msg)
                                }
                                // Only mark unseen guild channels unread if we have a baseline (Discord read_state or local)
                                _ => false,
                            };
                    }
                }

                actions.extend(self.restore_saved_placement());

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

                let total_unread = self.unread_dm_count() + self.unread_guild_channel_count();
                self.status_message = if total_unread > 0 {
                    format!("Connected as {uname} · {total_unread} unread chat(s) since last visit")
                } else {
                    format!("Connected as {uname}")
                };
                self.status_is_error = false;
            }
            AppEvent::MessagesLoaded {
                channel_id,
                messages,
                reached_beginning,
            } => {
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(channel_id.as_str());
                let newest_id = messages.last().map(|m| m.id.clone());
                self.messages_by_channel.insert(channel_id.clone(), messages);
                let hist = self.channel_history.entry(channel_id.clone()).or_default();
                hist.loading_older = false;
                hist.loading_newer = false;
                hist.reached_beginning = reached_beginning;
                hist.viewing_historical = false;
                hist.historical_anchor_label = None;
                self.hydrate_channel_messages(&channel_id);
                if is_active {
                    self.chat_scroll = 0;
                    self.selected_chat_msg = None;
                    self.selected_media_idx = 0;
                    self.media_frame_idx = 0;
                    actions.extend(self.mark_channel_read(&channel_id, newest_id.as_deref()));
                    actions.push(AppAction::SaveState(self.snapshot_persisted_state()));
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                }
            }
            AppEvent::OlderMessagesLoaded {
                channel_id,
                messages,
                reached_beginning,
            } => {
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(channel_id.as_str());
                let existing = self.messages_by_channel.entry(channel_id.clone()).or_default();
                let existing_ids: HashSet<String> = existing.iter().map(|m| m.id.clone()).collect();
                let mut prepended: Vec<Message> = messages
                    .into_iter()
                    .filter(|m| !existing_ids.contains(&m.id))
                    .collect();
                let prepended_count = prepended.len();
                if prepended_count > 0 {
                    prepended.append(existing);
                    *existing = prepended;
                }

                let hist = self.channel_history.entry(channel_id.clone()).or_default();
                hist.loading_older = false;
                if reached_beginning || prepended_count == 0 {
                    hist.reached_beginning = true;
                }
                self.hydrate_channel_messages(&channel_id);

                // Preserve user's exact selection & scroll anchor when prepending older messages!
                if is_active && prepended_count > 0 {
                    if let Some(sel) = self.selected_chat_msg.as_mut() {
                        *sel += prepended_count;
                    }
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                }
            }
            AppEvent::NewerMessagesLoaded {
                channel_id,
                messages,
                reached_end,
            } => {
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(channel_id.as_str());
                let existing = self.messages_by_channel.entry(channel_id.clone()).or_default();
                let existing_ids: HashSet<String> = existing.iter().map(|m| m.id.clone()).collect();
                let newer: Vec<Message> = messages
                    .into_iter()
                    .filter(|m| !existing_ids.contains(&m.id))
                    .collect();
                let appended_count = newer.len();
                existing.extend(newer);

                let hist = self.channel_history.entry(channel_id.clone()).or_default();
                hist.loading_newer = false;
                if reached_end || appended_count == 0 {
                    hist.viewing_historical = false;
                    hist.historical_anchor_label = None;
                }
                self.hydrate_channel_messages(&channel_id);

                if is_active && appended_count > 0 {
                    self.chat_scroll = self.chat_scroll.saturating_add(appended_count);
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                }
            }
            AppEvent::HistoricalJumpLoaded {
                channel_id,
                target_message_id,
                messages,
            } => {
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(channel_id.as_str());
                self.messages_by_channel.insert(channel_id.clone(), messages);
                self.hydrate_channel_messages(&channel_id);

                let target_info = self.messages_by_channel.get(&channel_id).and_then(|list| {
                    list.iter()
                        .enumerate()
                        .find(|(_, m)| m.id == target_message_id)
                        .map(|(idx, m)| (idx, list.len(), m.timestamp.clone()))
                });

                let hist = self.channel_history.entry(channel_id.clone()).or_default();
                hist.loading_older = false;
                hist.loading_newer = false;
                hist.reached_beginning = false;
                hist.viewing_historical = true;
                hist.historical_anchor_label = target_info.as_ref().map(|(_, _, ts)| ts.clone());

                if is_active {
                    self.highlighted_message_id = Some(target_message_id);
                    self.selected_media_idx = 0;
                    if let Some((idx, total, ts)) = target_info {
                        self.selected_chat_msg = Some(idx);
                        self.chat_scroll = total.saturating_sub(idx + 1);
                        self.status_message =
                            format!("Jumped to {ts} (End / Shift+J to return to present)");
                    }
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                }
            }
            AppEvent::SearchIndexing { request_id } => {
                if self.search_popup.remote_request_id == request_id {
                    self.search_popup.remote_indexing = true;
                }
            }
            AppEvent::SearchResultsLoaded {
                request_id,
                total_results,
                offset,
                mut hits,
            } => {
                if self.search_popup.remote_request_id == request_id {
                    let known = &self.known_users;
                    for m in hits.iter_mut() {
                        if m.content.contains("<@") {
                            m.content = format_incoming_mentions(&m.content, &m.mentions, Some(known));
                        }
                    }
                    self.search_popup.remote_loading = false;
                    self.search_popup.remote_indexing = false;
                    self.search_popup.remote_error = None;
                    self.search_popup.remote_active = true;
                    self.search_popup.remote_total = total_results;
                    self.search_popup.remote_offset = offset;
                    self.search_popup.remote_results = hits;
                    self.search_popup.selected = 0;
                }
            }
            AppEvent::SearchFailed { request_id, error } => {
                if self.search_popup.remote_request_id == request_id {
                    self.search_popup.remote_loading = false;
                    self.search_popup.remote_indexing = false;
                    self.search_popup.remote_error = Some(error);
                }
            }
            AppEvent::MessageCreated(msg) => {
                let ch_id = msg.channel_id.clone();
                let msg_id = msg.id.clone();
                let from_me = self
                    .current_user
                    .as_ref()
                    .is_some_and(|u| u.id == msg.author_id);
                let mentioned_me = self.current_user.as_ref().is_some_and(|u| {
                    msg.mentions.iter().any(|m| m.id == u.id)
                        || msg
                            .content
                            .to_ascii_lowercase()
                            .contains(&format!("@{}", u.display_name().to_ascii_lowercase()))
                });
                let is_active =
                    self.active_chat.as_ref().map(ActiveChat::channel_id) == Some(ch_id.as_str());
                let viewing_hist = self
                    .channel_history
                    .get(&ch_id)
                    .is_some_and(|h| h.viewing_historical);

                if !viewing_hist {
                    let list = self.messages_by_channel.entry(ch_id.clone()).or_default();
                    if !list.iter().any(|m| m.id == msg.id) {
                        list.push(msg);
                    }
                    self.hydrate_channel_messages(&ch_id);
                }

                if is_active && !viewing_hist {
                    actions.extend(self.mark_channel_read(&ch_id, Some(&msg_id)));
                    actions.push(AppAction::SaveState(self.snapshot_persisted_state()));
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                } else if !from_me {
                    self.mark_channel_unread(&ch_id, &msg_id, mentioned_me);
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
                self.hydrate_channel_messages(&channel_id);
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
                for m in &members {
                    self.record_user(m.user_id.clone(), m.username.clone(), m.display_name.clone());
                }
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
        if let Some(u) = self.known_users.get(user_id) {
            return Some(u.display_name.clone());
        }
        for g in &self.guilds {
            if let Some(m) = g.members.iter().find(|m| m.user_id == user_id) {
                return Some(m.display_name.clone());
            }
        }
        None
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if matches!(key.code, KeyCode::Modifier(_)) {
            return Vec::new();
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
        {
            return vec![
                AppAction::SaveState(self.snapshot_persisted_state()),
                AppAction::Quit,
            ];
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
        if self.search_popup.open {
            return self.handle_search_key(key);
        }
        if self.audio_levels_menu.open {
            return self.handle_audio_levels_key(key);
        }
        if self.audio_menu.open {
            return self.handle_audio_menu_key(key);
        }
        if self.media_zoomed {
            return self.handle_media_zoom_key(key);
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // Shift + Arrow keys: controlled bento box navigation
        if shift && !ctrl {
            match key.code {
                KeyCode::Right => {
                    self.chat_composing = false;
                    self.mention_tab = None;
                    self.focus = self.focus.next();
                    return vec![AppAction::SaveState(self.snapshot_persisted_state())];
                }
                KeyCode::Left => {
                    self.chat_composing = false;
                    self.mention_tab = None;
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

        // Ctrl hotkeys work everywhere (including while composing in Chat)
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

        // Global Shift + <key> commands when NOT actively composing a message in Chat
        if !(self.focus == FocusPane::Chat && self.chat_composing) {
            if is_shift_char(key, 'S') {
                self.open_search_popup();
                return Vec::new();
            }
            if is_shift_char(key, 'P') {
                return self.toggle_media_support();
            }
            if is_shift_char(key, 'Z') {
                return self.toggle_media_zoom();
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
            if is_shift_char(key, 'J') {
                return self.jump_to_present();
            }
            if is_shift_char(key, 'Q') {
                return vec![
                    AppAction::SaveState(self.snapshot_persisted_state()),
                    AppAction::Quit,
                ];
            }
            // Image/GIF cycling works from any non-compose box whenever media is enabled
            if self.media_enabled && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('{')) {
                return self.cycle_visible_media(-1);
            }
            if self.media_enabled && matches!(key.code, KeyCode::Char(']') | KeyCode::Char('}')) {
                return self.cycle_visible_media(1);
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
        self.search_popup.remote_active = false;
        self.search_popup.remote_loading = false;
        self.search_popup.remote_indexing = false;
        self.search_popup.remote_error = None;
        self.search_popup.remote_results.clear();
        self.search_popup.remote_total = 0;
        self.search_popup.remote_offset = 0;
    }

    fn resolve_author_id(&self, query: &str) -> Option<String> {
        let low = query.trim_start_matches('@').to_ascii_lowercase();
        if low.is_empty() {
            return None;
        }
        for c in self.mention_candidates_for_active_chat() {
            if c.id != "everyone"
                && c.id != "here"
                && (c.username.to_ascii_lowercase() == low
                    || c.display_name.to_ascii_lowercase() == low)
            {
                return Some(c.id);
            }
        }
        for c in self.mention_candidates_for_active_chat() {
            if c.id != "everyone"
                && c.id != "here"
                && (c.username.to_ascii_lowercase().contains(&low)
                    || c.display_name.to_ascii_lowercase().contains(&low))
            {
                return Some(c.id);
            }
        }
        for u in self.known_users.values() {
            if u.username.to_ascii_lowercase().contains(&low)
                || u.display_name.to_ascii_lowercase().contains(&low)
            {
                return Some(u.id.clone());
            }
        }
        None
    }

    fn trigger_remote_chat_search(&mut self, offset: usize) -> Vec<AppAction> {
        if self.demo_mode {
            self.search_popup.remote_error =
                Some("Offline demo mode searches loaded messages locally".into());
            return Vec::new();
        }
        let Some(active) = &self.active_chat else {
            return Vec::new();
        };
        let parsed = ParsedSearchQuery::parse(&self.search_popup.query);
        if parsed.is_empty() {
            self.search_popup.remote_error =
                Some("Enter text or a filter (e.g. after:2026-01-01, last:7d, from:@user)".into());
            return Vec::new();
        }
        let author_id = parsed
            .author_query
            .as_deref()
            .and_then(|q| self.resolve_author_id(q));
        let scope = match active {
            ActiveChat::GuildChannel {
                guild_id,
                channel_id,
                ..
            } => SearchApiScope::GuildChannel {
                guild_id: guild_id.clone(),
                channel_id: channel_id.clone(),
            },
            ActiveChat::Dm { channel_id, .. } => SearchApiScope::DmChannel {
                channel_id: channel_id.clone(),
            },
        };

        self.search_popup.remote_request_id = self.search_popup.remote_request_id.wrapping_add(1);
        let request_id = self.search_popup.remote_request_id;
        self.search_popup.remote_loading = true;
        self.search_popup.remote_indexing = false;
        self.search_popup.remote_error = None;
        self.search_popup.remote_offset = offset;

        vec![AppAction::SearchHistory {
            request_id,
            scope,
            params: SearchApiParams {
                content: parsed.content,
                author_id,
                min_id: parsed.min_id,
                max_id: parsed.max_id,
                offset,
            },
        }]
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
            KeyCode::Tab if self.search_popup.scope == FocusPane::Chat => {
                self.trigger_remote_chat_search(0)
            }
            KeyCode::PageDown
                if self.search_popup.scope == FocusPane::Chat
                    && self.search_popup.remote_active
                    && !self.search_popup.remote_loading =>
            {
                let next_offset = self.search_popup.remote_offset + 25;
                if next_offset < self.search_popup.remote_total {
                    self.trigger_remote_chat_search(next_offset)
                } else {
                    Vec::new()
                }
            }
            KeyCode::PageUp
                if self.search_popup.scope == FocusPane::Chat
                    && self.search_popup.remote_active
                    && !self.search_popup.remote_loading
                    && self.search_popup.remote_offset >= 25 =>
            {
                let prev_offset = self.search_popup.remote_offset.saturating_sub(25);
                self.trigger_remote_chat_search(prev_offset)
            }
            KeyCode::Backspace => {
                self.search_popup.query.pop();
                self.search_popup.selected = 0;
                self.search_popup.remote_active = false;
                self.search_popup.remote_error = None;
                Vec::new()
            }
            KeyCode::Enter => {
                // In Chat scope (live mode): if query has time/author filters or no local hits
                // and we haven't queried Discord history yet, Enter triggers full remote search!
                if self.search_popup.scope == FocusPane::Chat
                    && !self.demo_mode
                    && !self.search_popup.remote_active
                {
                    let parsed = ParsedSearchQuery::parse(&self.search_popup.query);
                    if parsed.has_filters() || (matches.is_empty() && !parsed.is_empty()) {
                        return self.trigger_remote_chat_search(0);
                    }
                }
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
                self.search_popup.remote_active = false;
                self.search_popup.remote_error = None;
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
                    self.selected_chat_msg = None;
                    self.replying_to = None;
                    self.selected_media_idx = 0;
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    if !self.demo_mode && !self.messages_by_channel.contains_key(&cid) {
                        actions.push(AppAction::LoadMessages { channel_id: cid });
                    }
                    actions.extend(self.queue_media_fetches_for_visible_chat());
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
                    self.selected_chat_msg = Some(msg_idx);
                    self.chat_scroll = total.saturating_sub(msg_idx + 1);
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    self.status_message = format!("Jumped to message by {author_name}");
                    actions.extend(self.queue_media_fetches_for_visible_chat());
                    actions.extend(self.maybe_trigger_history_pagination());
                }
            }
            SearchTarget::RemoteChatMessage {
                channel_id,
                message_id,
            } => {
                self.status_message = "Jumping to historical message...".into();
                self.focus = FocusPane::Chat;
                self.chat_composing = false;
                actions.push(AppAction::JumpToMessage {
                    channel_id,
                    message_id,
                });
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
            let count = self.visible_channel_media().len();
            self.status_message = format!(
                "Images & GIFs ON ({count} in visible chat · Shift+Z: zoom · [/]: cycle · Shift+P: off)"
            );
            self.status_is_error = false;
            self.queue_media_fetches_for_visible_chat()
        } else {
            self.media_zoomed = false;
            self.status_message = "Images & GIFs OFF (Shift+P to enable)".into();
            self.status_is_error = false;
            Vec::new()
        }
    }

    pub fn toggle_media_zoom(&mut self) -> Vec<AppAction> {
        if self.media_zoomed {
            self.media_zoomed = false;
            self.status_message = "Closed image zoom".into();
            return Vec::new();
        }
        let items = self.visible_channel_media();
        if items.is_empty() {
            self.status_message = "No images/GIFs in the currently visible chat view to zoom".into();
            return Vec::new();
        }
        self.media_enabled = true;
        self.media_zoomed = true;
        self.selected_media_idx = self.selected_media_idx.min(items.len() - 1);
        self.status_message = "Zoomed media — ←/→: cycle | Shift+Z / Esc: close".into();
        self.queue_media_fetches_for_visible_chat()
    }

    fn handle_media_zoom_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if key.code == KeyCode::Esc || is_shift_char(key, 'Z') || key.code == KeyCode::Char('z') {
            self.media_zoomed = false;
            self.status_message = "Closed image zoom".into();
            return Vec::new();
        }
        if is_shift_char(key, 'P') {
            return self.toggle_media_support();
        }
        match key.code {
            KeyCode::Left | KeyCode::Char('[') | KeyCode::Char('{') => {
                self.cycle_visible_media(-1)
            }
            KeyCode::Right | KeyCode::Char(']') | KeyCode::Char('}') => {
                self.cycle_visible_media(1)
            }
            _ => Vec::new(),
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
                if let Some(dm) = self.dms.get(self.selected_dm).cloned() {
                    let channel_id = dm.id.clone();
                    self.active_chat = Some(ActiveChat::Dm {
                        channel_id: channel_id.clone(),
                        title: dm.name.clone(),
                        is_group: dm.is_group,
                    });
                    self.chat_scroll = 0;
                    self.selected_chat_msg = None;
                    self.replying_to = None;
                    self.selected_media_idx = 0;
                    self.media_zoomed = false;
                    self.highlighted_message_id = None;
                    self.focus = FocusPane::Chat;
                    self.chat_composing = false;
                    let latest = self
                        .messages_by_channel
                        .get(&channel_id)
                        .and_then(|v| v.last())
                        .map(|m| m.id.clone())
                        .or(dm.last_message_id);
                    let mut actions = self.mark_channel_read(&channel_id, latest.as_deref());
                    if !self.demo_mode && !self.messages_by_channel.contains_key(&channel_id) {
                        actions.push(AppAction::LoadMessages { channel_id });
                    }
                    actions.extend(self.queue_media_fetches_for_visible_chat());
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
                let ch_last_msg = channel.last_message_id.clone();
                self.active_chat = Some(ActiveChat::GuildChannel {
                    guild_id: guild_id.clone(),
                    guild_name,
                    channel_id: channel_id.clone(),
                    channel_name,
                });
                self.chat_scroll = 0;
                self.selected_chat_msg = None;
                self.replying_to = None;
                self.selected_media_idx = 0;
                self.media_zoomed = false;
                self.highlighted_message_id = None;
                self.focus = FocusPane::Chat;
                self.chat_composing = false;

                let latest = self
                    .messages_by_channel
                    .get(&channel_id)
                    .and_then(|v| v.last())
                    .map(|m| m.id.clone())
                    .or(ch_last_msg);
                let mut acts = self.mark_channel_read(&channel_id, latest.as_deref());
                if !self.demo_mode {
                    acts.push(AppAction::SubscribeGuild {
                        guild_id,
                        channel_id: channel_id.clone(),
                    });
                    if !self.messages_by_channel.contains_key(&channel_id) {
                        acts.push(AppAction::LoadMessages { channel_id });
                    }
                }
                acts.extend(self.queue_media_fetches_for_visible_chat());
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

    fn begin_reply_to_selected(&mut self) {
        let msgs = self.active_messages();
        if msgs.is_empty() {
            return;
        }
        let idx = self
            .selected_chat_msg
            .unwrap_or_else(|| msgs.len() - 1)
            .min(msgs.len() - 1);
        let msg = &msgs[idx];
        let reply = ReplyReference {
            message_id: msg.id.clone(),
            author_name: msg.author_name.clone(),
            content_preview: format_reply_preview(&msg.content, msg.media.len(), 80),
        };
        self.status_message = format!("Replying to @{} (Esc to cancel)", reply.author_name);
        self.replying_to = Some(reply);
        self.chat_composing = true;
    }

    fn handle_chat_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        if !self.chat_composing {
            let total = self.active_messages().len();
            match key.code {
                KeyCode::Up => {
                    if total > 0 {
                        let next_idx = match self.selected_chat_msg {
                            Some(idx) => idx.saturating_sub(1),
                            None => total - 1,
                        };
                        self.selected_chat_msg = Some(next_idx);
                        self.highlighted_message_id =
                            Some(self.active_messages()[next_idx].id.clone());
                        let desired_scroll = total.saturating_sub(next_idx + 1);
                        if desired_scroll > self.chat_scroll {
                            self.chat_scroll = desired_scroll;
                        }
                        self.selected_media_idx = 0;
                        let mut acts = self.queue_media_fetches_for_visible_chat();
                        acts.extend(self.maybe_trigger_history_pagination());
                        return acts;
                    }
                    Vec::new()
                }
                KeyCode::Down => {
                    if total > 0 {
                        if let Some(idx) = self.selected_chat_msg {
                            if idx + 1 < total {
                                let next_idx = idx + 1;
                                self.selected_chat_msg = Some(next_idx);
                                self.highlighted_message_id =
                                    Some(self.active_messages()[next_idx].id.clone());
                                let from_bottom = total.saturating_sub(next_idx + 1);
                                if from_bottom < self.chat_scroll {
                                    self.chat_scroll = from_bottom;
                                }
                            } else {
                                self.selected_chat_msg = None;
                                self.highlighted_message_id = None;
                                self.chat_scroll = 0;
                            }
                        } else {
                            self.chat_scroll = self.chat_scroll.saturating_sub(1);
                        }
                        self.selected_media_idx = 0;
                        let mut acts = self.queue_media_fetches_for_visible_chat();
                        acts.extend(self.maybe_trigger_history_pagination());
                        return acts;
                    }
                    Vec::new()
                }
                KeyCode::PageUp => {
                    self.chat_scroll = (self.chat_scroll + 12).min(total.saturating_sub(1));
                    self.selected_media_idx = 0;
                    let mut acts = self.queue_media_fetches_for_visible_chat();
                    acts.extend(self.maybe_trigger_history_pagination());
                    acts
                }
                KeyCode::PageDown => {
                    self.chat_scroll = self.chat_scroll.saturating_sub(12);
                    self.selected_media_idx = 0;
                    let mut acts = self.queue_media_fetches_for_visible_chat();
                    acts.extend(self.maybe_trigger_history_pagination());
                    acts
                }
                KeyCode::Home => {
                    self.chat_scroll = total.saturating_sub(1);
                    self.selected_chat_msg = (total > 0).then_some(0);
                    let mut acts = self.queue_media_fetches_for_visible_chat();
                    acts.extend(self.maybe_trigger_history_pagination());
                    acts
                }
                KeyCode::End => self.jump_to_present(),
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    self.begin_reply_to_selected();
                    Vec::new()
                }
                KeyCode::Enter | KeyCode::Char('i') => {
                    self.chat_composing = true;
                    self.status_message =
                        "Composing — @user+Tab: mention | Enter: send | Esc: browse".into();
                    Vec::new()
                }
                _ => Vec::new(),
            }
        } else {
            // Compose mode inside Chat: full typing + Tab @mention autocomplete + reply sending
            match key.code {
                KeyCode::Tab => {
                    self.autocomplete_mention_tab(false);
                    Vec::new()
                }
                KeyCode::BackTab => {
                    self.autocomplete_mention_tab(true);
                    Vec::new()
                }
                KeyCode::Esc => {
                    self.mention_tab = None;
                    if self.replying_to.is_some() {
                        self.replying_to = None;
                        self.status_message = "Reply cancelled".into();
                    } else {
                        self.chat_composing = false;
                        self.status_message =
                            "Chat browse — ↑↓+r: reply | Enter/i: compose | Shift+P: media".into();
                    }
                    Vec::new()
                }
                KeyCode::Up => {
                    let max = self.active_messages().len();
                    if self.chat_scroll < max {
                        self.chat_scroll += 1;
                    }
                    self.queue_media_fetches_for_visible_chat()
                }
                KeyCode::Down => {
                    self.chat_scroll = self.chat_scroll.saturating_sub(1);
                    self.queue_media_fetches_for_visible_chat()
                }
                KeyCode::Left => {
                    self.mention_tab = None;
                    self.input_cursor = self.input_cursor.saturating_sub(1);
                    Vec::new()
                }
                KeyCode::Right => {
                    self.mention_tab = None;
                    let char_len = self.input_buffer.chars().count();
                    if self.input_cursor < char_len {
                        self.input_cursor += 1;
                    }
                    Vec::new()
                }
                KeyCode::Home => {
                    self.mention_tab = None;
                    self.input_cursor = 0;
                    Vec::new()
                }
                KeyCode::End => {
                    self.mention_tab = None;
                    self.input_cursor = self.input_buffer.chars().count();
                    Vec::new()
                }
                KeyCode::Backspace => {
                    self.mention_tab = None;
                    if self.input_cursor > 0 {
                        let byte_idx =
                            char_to_byte_idx(&self.input_buffer, self.input_cursor - 1);
                        self.input_buffer.remove(byte_idx);
                        self.input_cursor -= 1;
                    }
                    Vec::new()
                }
                KeyCode::Enter => {
                    self.mention_tab = None;
                    let raw_content = self.input_buffer.trim().to_string();
                    if raw_content.is_empty() {
                        self.chat_composing = false;
                        return Vec::new();
                    }
                    let Some(channel_id) =
                        self.active_chat.as_ref().map(|c| c.channel_id().to_string())
                    else {
                        return Vec::new();
                    };

                    // Convert `@username` / `@DisplayName` into real Discord `<@USER_ID>` pings!
                    let resolved_content = self.resolve_outgoing_mentions(&raw_content);
                    let reply_ref = self.replying_to.take();
                    let reply_id = reply_ref.as_ref().map(|r| r.message_id.clone());

                    self.input_buffer.clear();
                    self.input_cursor = 0;
                    self.pending_mentions.clear();
                    self.chat_scroll = 0;
                    self.selected_chat_msg = None;

                    if self.demo_mode {
                        let author_name = self
                            .current_user
                            .as_ref()
                            .map(|u| u.display_name().to_string())
                            .unwrap_or_else(|| "Operator".into());
                        let display_content =
                            format_incoming_mentions(&resolved_content, &[], Some(&self.known_users));
                        let msg = Message {
                            id: format!("local_{}", chrono::Local::now().timestamp_millis()),
                            channel_id: channel_id.clone(),
                            author_id: "u_me".into(),
                            author_name,
                            content: display_content,
                            timestamp: chrono::Local::now().format("%H:%M").to_string(),
                            timestamp_ms: chrono::Local::now().timestamp_millis(),
                            edited: false,
                            reply_to: reply_ref,
                            mentions: Vec::new(),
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
                            content: resolved_content,
                            reply_to_message_id: reply_id,
                        }]
                    }
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.mention_tab = None;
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
                        self.selected_chat_msg = None;
                        self.replying_to = None;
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

fn is_newer_snowflake(candidate: &str, baseline: &str) -> bool {
    match (candidate.parse::<u64>(), baseline.parse::<u64>()) {
        (Ok(c), Ok(b)) => c > b,
        _ => candidate != baseline && candidate > baseline,
    }
}

fn newest_snowflake_opt(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => {
            if is_newer_snowflake(x, y) {
                Some(x.to_string())
            } else {
                Some(y.to_string())
            }
        }
        (Some(x), None) => Some(x.to_string()),
        (None, Some(y)) => Some(y.to_string()),
        (None, None) => None,
    }
}

fn starts_with_mention_token(rest: &str, name: &str) -> bool {
    if rest.len() < name.len() || !rest.is_char_boundary(name.len()) {
        return false;
    }
    let prefix = &rest[..name.len()];
    if !prefix.eq_ignore_ascii_case(name) {
        return false;
    }
    match rest[name.len()..].chars().next() {
        None => true,
        Some(next) => !next.is_alphanumeric() && next != '_' && next != '-',
    }
}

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

        app.handle_key(key(KeyCode::Modifier(ModifierKeyCode::LeftShift)));
        assert_eq!(app.focus, FocusPane::Chat);

        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.focus, FocusPane::Chat);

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
    fn at_mention_tab_autocomplete_and_outgoing_discord_ping_resolution() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        app.demo_mode = false; // Capture SendMessage action instead of local echo
        app.handle_key(key(KeyCode::Enter)); // Enter compose mode
        assert!(app.chat_composing);

        for c in "hey @al".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        let suggestions = app.mention_suggestions();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].username, "alex_rs");

        // Tapping Tab completes the mention handle
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.input_buffer, "hey @alex_rs");

        for c in " check this".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        let actions = app.handle_key(key(KeyCode::Enter));
        let sent = actions.iter().find_map(|a| match a {
            AppAction::SendMessage { content, .. } => Some(content.as_str()),
            _ => None,
        });
        // Real Discord ping syntax <@USER_ID>!
        assert_eq!(sent, Some("hey <@100001> check this"));
    }

    #[test]
    fn reply_selection_hydration_and_sending() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        app.demo_mode = false;

        // Up selects the latest message, 'r' begins replying to it
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.selected_chat_msg, Some(2));
        app.handle_key(key(KeyCode::Char('r')));
        assert!(app.chat_composing);
        assert_eq!(app.replying_to.as_ref().unwrap().message_id, "m3");

        for c in "got it!".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        let actions = app.handle_key(key(KeyCode::Enter));
        let reply_id = actions.iter().find_map(|a| match a {
            AppAction::SendMessage {
                reply_to_message_id,
                ..
            } => reply_to_message_id.clone(),
            _ => None,
        });
        assert_eq!(reply_id.as_deref(), Some("m3"));
    }

    #[test]
    fn media_support_shows_all_visible_images_and_cycles_reliably() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        assert!(!app.media_enabled);
        assert!(app.preview_media_items().is_empty());

        app.handle_key(shift_key(KeyCode::Char('P')));
        assert!(app.media_enabled);
        // Demo channel has 2 visible GIFs -> BOTH are returned for simultaneous display!
        let items = app.preview_media_items();
        assert_eq!(items.len(), 2);
        assert_eq!(app.selected_media_idx, 0);

        // Cycling with ] and [ wraps cleanly
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.selected_media_idx, 1);
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.selected_media_idx, 0);
        app.handle_key(key(KeyCode::Char('[')));
        assert_eq!(app.selected_media_idx, 1);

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
            last_read_message_ids: HashMap::new(),
        };
        let app = App::new(test_caps(), true, saved);
        assert_eq!(app.focus, FocusPane::Dms);
        assert_eq!(app.active_chat.as_ref().unwrap().channel_id(), "dm_alex");
        assert_eq!(app.input_volume_pct, 70);
        assert_eq!(app.output_volume_pct, 55);
    }

    #[test]
    fn prepending_older_history_preserves_selection_dedups_and_hydrates_replies() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        app.demo_mode = false;
        // Start with 1 message that replies to an older message ("m0") not yet loaded
        app.messages_by_channel.insert(
            "c_general".into(),
            vec![Message {
                id: "m1".into(),
                channel_id: "c_general".into(),
                author_id: "100001".into(),
                author_name: "Alex".into(),
                content: "replying to old msg".into(),
                timestamp: "15:20".into(),
                timestamp_ms: 2_000,
                edited: false,
                reply_to: Some(ReplyReference {
                    message_id: "m0".into(),
                    author_name: String::new(),
                    content_preview: String::new(),
                }),
                mentions: Vec::new(),
                media: Vec::new(),
            }],
        );
        app.selected_chat_msg = Some(0);

        // Scrolling up near top fires a single LoadOlderMessages action
        let acts1 = app.handle_key(key(KeyCode::PageUp));
        assert!(acts1.iter().any(|a| matches!(
            a,
            AppAction::LoadOlderMessages { before_id, .. } if before_id == "m1"
        )));
        // Second scroll while in-flight does NOT duplicate request
        let acts2 = app.handle_key(key(KeyCode::PageUp));
        assert!(acts2.is_empty());

        // Receive older page containing m0 + duplicate m1
        app.handle_event(AppEvent::OlderMessagesLoaded {
            channel_id: "c_general".into(),
            messages: vec![
                Message {
                    id: "m0".into(),
                    channel_id: "c_general".into(),
                    author_id: "100002".into(),
                    author_name: "Maya".into(),
                    content: "original ancient message".into(),
                    timestamp: "2025-12-01 10:00".into(),
                    timestamp_ms: 1_000,
                    edited: false,
                    reply_to: None,
                    mentions: Vec::new(),
                    media: Vec::new(),
                },
                Message {
                    id: "m1".into(),
                    channel_id: "c_general".into(),
                    author_id: "100001".into(),
                    author_name: "Alex".into(),
                    content: "replying to old msg".into(),
                    timestamp: "15:20".into(),
                    timestamp_ms: 2_000,
                    edited: false,
                    reply_to: None,
                    mentions: Vec::new(),
                    media: Vec::new(),
                },
            ],
            reached_beginning: true,
        });

        let msgs = app.active_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, "m0");
        assert_eq!(msgs[1].id, "m1");
        // Selection shifted from 0 -> 1 so user stays locked onto m1!
        assert_eq!(app.selected_chat_msg, Some(1));
        assert!(app.active_history_state().reached_beginning);
        // Cross-chunk reply reference was automatically hydrated!
        let hydrated = msgs[1].reply_to.as_ref().unwrap();
        assert_eq!(hydrated.author_name, "Maya");
        assert_eq!(hydrated.content_preview, "original ancient message");
    }

    #[test]
    fn time_based_search_triggers_remote_api_and_historical_jump() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        app.demo_mode = false;
        app.focus = FocusPane::Chat;
        app.handle_key(shift_key(KeyCode::Char('S')));
        assert!(app.search_popup.open);

        for c in "deploy after:2026-01-01 from:@alex".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        // Pressing Enter with time/author filter triggers remote Discord SearchHistory!
        let acts = app.handle_key(key(KeyCode::Enter));
        let search_action = acts.iter().find_map(|a| match a {
            AppAction::SearchHistory {
                request_id, params, ..
            } => Some((*request_id, params.clone())),
            _ => None,
        });
        let (req_id, params) = search_action.expect("expected SearchHistory action");
        assert_eq!(params.content.as_deref(), Some("deploy"));
        assert_eq!(params.author_id.as_deref(), Some("100001"));
        assert!(params.min_id.is_some());

        // Receive remote search hit
        app.handle_event(AppEvent::SearchResultsLoaded {
            request_id: req_id,
            total_results: 1,
            offset: 0,
            hits: vec![Message {
                id: "999000111".into(),
                channel_id: "c_general".into(),
                author_id: "100001".into(),
                author_name: "Alex".into(),
                content: "deploy complete!".into(),
                timestamp: "2026-02-14 09:30".into(),
                timestamp_ms: 1_771_000_000_000,
                edited: false,
                reply_to: None,
                mentions: Vec::new(),
                media: Vec::new(),
            }],
        });
        assert!(app.search_popup.remote_active);

        // Press Enter on result -> emits JumpToMessage
        let jump_acts = app.handle_key(key(KeyCode::Enter));
        assert!(!app.search_popup.open);
        assert!(jump_acts.iter().any(|a| matches!(
            a,
            AppAction::JumpToMessage { message_id, .. } if message_id == "999000111"
        )));

        // Load historical context -> enters viewing_historical mode, End snaps back to live
        app.handle_event(AppEvent::HistoricalJumpLoaded {
            channel_id: "c_general".into(),
            target_message_id: "999000111".into(),
            messages: vec![Message {
                id: "999000111".into(),
                channel_id: "c_general".into(),
                author_id: "100001".into(),
                author_name: "Alex".into(),
                content: "deploy complete!".into(),
                timestamp: "2026-02-14 09:30".into(),
                timestamp_ms: 1_771_000_000_000,
                edited: false,
                reply_to: None,
                mentions: Vec::new(),
                media: Vec::new(),
            }],
        });
        assert!(app.active_history_state().viewing_historical);

        let present_acts = app.handle_key(key(KeyCode::End));
        assert!(!app.active_history_state().viewing_historical);
        assert!(present_acts
            .iter()
            .any(|a| matches!(a, AppAction::LoadMessages { .. })));
    }

    #[test]
    fn shift_z_opens_and_cycles_zoomed_media_lightbox() {
        let mut app = App::new(test_caps(), true, PersistedState::default());
        assert!(!app.media_zoomed);

        // Shift+Z auto-enables media and enters zoomed lightbox
        app.handle_key(shift_key(KeyCode::Char('Z')));
        assert!(app.media_enabled);
        assert!(app.media_zoomed);
        assert_eq!(app.selected_media_idx, 0);

        // Right arrow cycles inside lightbox
        app.handle_key(key(KeyCode::Right));
        assert_eq!(app.selected_media_idx, 1);

        // Esc closes lightbox cleanly while keeping media toggle enabled
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.media_zoomed);
        assert!(app.media_enabled);
    }

    #[test]
    fn detects_unread_messages_arrived_while_tui_was_closed() {
        let mut persisted = PersistedState::default();
        persisted
            .last_read_message_ids
            .insert("dm_1".into(), "1000".into());
        persisted
            .last_read_message_ids
            .insert("ch_1".into(), "2000".into());
        persisted
            .last_read_message_ids
            .insert("ch_2".into(), "3000".into());

        let mut app = App::new(test_caps(), false, persisted);
        app.handle_event(AppEvent::GatewayReady {
            user: User {
                id: "u_me".into(),
                username: "me".into(),
                global_name: None,
                discriminator: None,
                status: OnlineStatus::Online,
            },
            dms: vec![DmChannel {
                id: "dm_1".into(),
                name: "Alex".into(),
                is_group: false,
                recipient_ids: vec!["100001".into()],
                recipients: Vec::new(),
                status: OnlineStatus::Online,
                last_message_id: Some("1050".into()), // Newer than 1000 -> unread!
                unread: false,
                mention_count: 0,
            }],
            guilds: vec![Guild {
                id: "g_1".into(),
                name: "Dev".into(),
                expanded: false,
                channels: vec![
                    Channel {
                        id: "ch_1".into(),
                        guild_id: Some("g_1".into()),
                        name: "general".into(),
                        kind: ChannelKind::Text,
                        position: 0,
                        last_message_id: Some("2500".into()), // Newer than 2000 -> unread!
                        unread: false,
                        mention_count: 0,
                    },
                    Channel {
                        id: "ch_2".into(),
                        guild_id: Some("g_1".into()),
                        name: "quiet".into(),
                        kind: ChannelKind::Text,
                        position: 1,
                        last_message_id: Some("3000".into()), // Equal -> read!
                        unread: false,
                        mention_count: 0,
                    },
                ],
                members: Vec::new(),
            }],
            voice_states: Vec::new(),
            read_states: vec![crate::model::ReadStateEntry {
                channel_id: "ch_1".into(),
                last_message_id: Some("2000".into()),
                mention_count: 2,
            }],
        });

        assert!(app.dms[0].unread);
        assert!(app.guilds[0].channels[0].unread);
        assert_eq!(app.guilds[0].channels[0].mention_count, 2);
        assert!(!app.guilds[0].channels[1].unread);
        assert_eq!(app.unread_dm_count(), 1);
        assert_eq!(app.unread_guild_channel_count(), 1);
    }
}
