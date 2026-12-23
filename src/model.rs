use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::media::DecodedMedia;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OnlineStatus {
    Online,
    Idle,
    Dnd,
    #[default]
    Offline,
}

impl OnlineStatus {
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "online" => Self::Online,
            "idle" => Self::Idle,
            "dnd" => Self::Dnd,
            _ => Self::Offline,
        }
    }

    pub fn indicator(self) -> &'static str {
        match self {
            Self::Online => "●",
            Self::Idle => "◐",
            Self::Dnd => "⊘",
            Self::Offline => "○",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub discriminator: Option<String>,
    #[serde(default)]
    pub status: OnlineStatus,
}

impl User {
    pub fn display_name(&self) -> &str {
        self.global_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.username)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionUser {
    pub id: String,
    pub username: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmChannel {
    pub id: String,
    pub name: String,
    pub is_group: bool,
    pub recipient_ids: Vec<String>,
    #[serde(default)]
    pub recipients: Vec<MentionUser>,
    pub status: OnlineStatus,
    #[serde(default)]
    pub last_message_id: Option<String>,
    pub unread: bool,
    #[serde(default)]
    pub mention_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelKind {
    Text,
    Voice,
    Category,
    Other,
}

impl ChannelKind {
    pub fn from_discord_type(kind: u8) -> Self {
        match kind {
            0 | 5 | 15 => Self::Text,
            2 | 13 => Self::Voice,
            4 => Self::Category,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub guild_id: Option<String>,
    pub name: String,
    pub kind: ChannelKind,
    pub position: i32,
    #[serde(default)]
    pub last_message_id: Option<String>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub mention_count: u32,
}

#[derive(Debug, Clone, Default)]
pub struct ReadStateEntry {
    pub channel_id: String,
    pub last_message_id: Option<String>,
    pub mention_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub user_id: String,
    pub display_name: String,
    pub username: String,
    pub status: OnlineStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Guild {
    pub id: String,
    pub name: String,
    pub channels: Vec<Channel>,
    pub members: Vec<Member>,
    pub expanded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceParticipant {
    pub user_id: String,
    pub display_name: String,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub server_mute: bool,
    pub server_deaf: bool,
    pub speaking: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub url: String,
    pub filename: String,
    pub is_gif: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyReference {
    pub message_id: String,
    pub author_name: String,
    pub content_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub author_id: String,
    pub author_name: String,
    pub content: String,
    pub timestamp: String,
    #[serde(default)]
    pub timestamp_ms: i64,
    pub edited: bool,
    pub reply_to: Option<ReplyReference>,
    #[serde(default)]
    pub mentions: Vec<MentionUser>,
    #[serde(default)]
    pub media: Vec<MediaAttachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioDeviceKind {
    Input,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub description: String,
    pub kind: AudioDeviceKind,
    pub is_default: bool,
}

impl AudioDevice {
    pub fn label(&self) -> &str {
        if !self.description.is_empty() {
            &self.description
        } else {
            &self.name
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    Connecting,
    AwaitingScan { url: String, fingerprint: String },
    Scanned { username: String },
    AwaitingCaptcha { url: String, service: String },
    ExchangingTicket,
    Authenticated { token: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceConnectionState {
    Disconnected,
    Connecting {
        guild_id: String,
        channel_id: String,
        channel_name: String,
    },
    Connected {
        guild_id: String,
        channel_id: String,
        channel_name: String,
        muted: bool,
        deafened: bool,
    },
}

impl VoiceConnectionState {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Disconnected)
    }

    pub fn channel_id(&self) -> Option<&str> {
        match self {
            Self::Disconnected => None,
            Self::Connecting { channel_id, .. } | Self::Connected { channel_id, .. } => {
                Some(channel_id)
            }
        }
    }

    pub fn guild_id(&self) -> Option<&str> {
        match self {
            Self::Disconnected => None,
            Self::Connecting { guild_id, .. } | Self::Connected { guild_id, .. } => Some(guild_id),
        }
    }
}

#[derive(Debug, Clone)]
pub struct VoiceServerInfo {
    pub token: String,
    pub guild_id: String,
    pub endpoint: String,
}

#[derive(Debug, Clone)]
pub struct VoiceStatePayload {
    pub guild_id: Option<String>,
    pub channel_id: Option<String>,
    pub user_id: String,
    pub display_name: Option<String>,
    pub session_id: String,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub mute: bool,
    pub deaf: bool,
}

#[derive(Debug, Clone)]
pub enum ActiveChat {
    Dm {
        channel_id: String,
        title: String,
        is_group: bool,
    },
    GuildChannel {
        guild_id: String,
        guild_name: String,
        channel_id: String,
        channel_name: String,
    },
}

impl ActiveChat {
    pub fn channel_id(&self) -> &str {
        match self {
            Self::Dm { channel_id, .. } | Self::GuildChannel { channel_id, .. } => channel_id,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Dm { title, is_group, .. } => {
                if *is_group {
                    format!("👥 {title}")
                } else {
                    format!("@{title}")
                }
            }
            Self::GuildChannel {
                guild_name,
                channel_name,
                ..
            } => format!("#{channel_name}  ·  {guild_name}"),
        }
    }

    pub fn guild_id(&self) -> Option<&str> {
        match self {
            Self::Dm { .. } => None,
            Self::GuildChannel { guild_id, .. } => Some(guild_id),
        }
    }
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    Auth(AuthState),
    GatewayReady {
        user: User,
        dms: Vec<DmChannel>,
        guilds: Vec<Guild>,
        voice_states: Vec<VoiceStatePayload>,
        read_states: Vec<ReadStateEntry>,
    },
    MessagesLoaded {
        channel_id: String,
        messages: Vec<Message>,
        reached_beginning: bool,
    },
    OlderMessagesLoaded {
        channel_id: String,
        messages: Vec<Message>,
        reached_beginning: bool,
    },
    NewerMessagesLoaded {
        channel_id: String,
        messages: Vec<Message>,
        reached_end: bool,
    },
    HistoricalJumpLoaded {
        channel_id: String,
        target_message_id: String,
        messages: Vec<Message>,
    },
    SearchResultsLoaded {
        request_id: u64,
        total_results: usize,
        offset: usize,
        hits: Vec<Message>,
    },
    SearchIndexing {
        request_id: u64,
    },
    SearchFailed {
        request_id: u64,
        error: String,
    },
    MessageCreated(Message),
    MessageUpdated {
        channel_id: String,
        message_id: String,
        content: String,
    },
    MessageDeleted {
        channel_id: String,
        message_id: String,
    },
    GuildMembersLoaded {
        guild_id: String,
        members: Vec<Member>,
    },
    VoiceStateUpdated(VoiceStatePayload),
    VoiceServerUpdated(VoiceServerInfo),
    VoiceConnected {
        guild_id: String,
        channel_id: String,
        channel_name: String,
    },
    VoiceDisconnected(Option<String>),
    VoiceSpeaking {
        user_id: String,
        speaking: bool,
    },
    VoiceAudioTelemetry {
        local_level: f32,
        local_speaking: bool,
        remote_level: f32,
    },
    MediaLoaded {
        url: String,
        media: Arc<DecodedMedia>,
    },
    MediaFailed {
        url: String,
        error: String,
    },
    StatusNotice(String),
    ErrorNotice(String),
}
