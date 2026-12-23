use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::discord::config_dir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedChatPlacement {
    Dm {
        channel_id: String,
    },
    GuildChannel {
        guild_id: String,
        channel_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SavedFocus {
    Dms,
    Servers,
    #[default]
    Chat,
    Members,
}

/// Persisted UI placement, audio device selections, and input/output volume levels
/// saved to `~/.config/rustcord/state.json` so restarting resumes where you left off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub active_chat: Option<SavedChatPlacement>,
    #[serde(default)]
    pub focus: SavedFocus,
    #[serde(default)]
    pub expanded_guild_ids: Vec<String>,
    #[serde(default)]
    pub selected_dm_id: Option<String>,
    #[serde(default)]
    pub selected_input_device_id: Option<String>,
    #[serde(default)]
    pub selected_output_device_id: Option<String>,
    #[serde(default = "default_volume_pct")]
    pub input_volume_pct: u16,
    #[serde(default = "default_volume_pct")]
    pub output_volume_pct: u16,
    /// channel_id -> last seen message Snowflake ID, used to detect messages
    /// that arrived while the TUI was closed.
    #[serde(default)]
    pub last_read_message_ids: HashMap<String, String>,
}

fn default_volume_pct() -> u16 {
    100
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            active_chat: None,
            focus: SavedFocus::Chat,
            expanded_guild_ids: Vec::new(),
            selected_dm_id: None,
            selected_input_device_id: None,
            selected_output_device_id: None,
            input_volume_pct: 100,
            output_volume_pct: 100,
            last_read_message_ids: HashMap::new(),
        }
    }
}

pub fn state_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("state.json"))
}

pub fn load_state() -> PersistedState {
    let Ok(path) = state_path() else {
        return PersistedState::default();
    };
    load_state_from(&path).unwrap_or_default()
}

pub fn load_state_from(path: &Path) -> Result<PersistedState> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read state file {}", path.display()))?;
    let mut parsed: PersistedState = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse state file {}", path.display()))?;
    parsed.input_volume_pct = parsed.input_volume_pct.min(200);
    parsed.output_volume_pct = parsed.output_volume_pct.min(200);
    Ok(parsed)
}

pub fn save_state(state: &PersistedState) -> Result<()> {
    let path = state_path()?;
    save_state_to(&path, state)
}

pub fn save_state_to(path: &Path, state: &PersistedState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)?;
    fs::write(path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_restores_placement_and_volumes() {
        let dir = std::env::temp_dir().join(format!(
            "rustcord_state_test_{}",
            std::process::id()
        ));
        let path = dir.join("state.json");
        let original = PersistedState {
            active_chat: Some(SavedChatPlacement::GuildChannel {
                guild_id: "g_1".into(),
                channel_id: "c_42".into(),
            }),
            focus: SavedFocus::Servers,
            expanded_guild_ids: vec!["g_1".into(), "g_2".into()],
            selected_dm_id: Some("dm_9".into()),
            selected_input_device_id: Some("mic_usb".into()),
            selected_output_device_id: Some("headphones".into()),
            input_volume_pct: 65,
            output_volume_pct: 80,
            last_read_message_ids: HashMap::from([("c_42".into(), "123456789".into())]),
        };

        save_state_to(&path, &original).unwrap();
        let loaded = load_state_from(&path).unwrap();
        assert_eq!(loaded, original);

        let _ = fs::remove_dir_all(&dir);
    }
}
