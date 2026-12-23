pub mod captcha;
pub mod gateway;
pub mod remote_auth;
pub mod rest;

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{MediaAttachment, MentionUser};

pub const DISCORD_API_BASE: &str = "https://discord.com/api/v9";
pub const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json";
pub const DISCORD_REMOTE_AUTH_URL: &str = "wss://remote-auth-gateway.discord.gg/?v=2";
pub const DISCORD_ORIGIN: &str = "https://discord.com";
pub const DISCORD_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSession {
    pub token: String,
}

pub fn config_dir() -> Result<PathBuf> {
    let base = dirs::config_dir().context("could not determine XDG config directory")?;
    Ok(base.join("rustcord"))
}

pub fn session_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("session.json"))
}

pub fn load_saved_token() -> Result<Option<String>> {
    let path = session_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read session file {}", path.display()))?;
    let session: SavedSession = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse session file {}", path.display()))?;
    if session.token.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(session.token))
    }
}

pub fn save_token(token: &str) -> Result<()> {
    let dir = config_dir()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("session.json");
    let data = serde_json::to_string_pretty(&SavedSession {
        token: token.to_string(),
    })?;
    fs::write(&path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn clear_saved_token() -> Result<()> {
    let path = session_path()?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn super_properties_base64() -> String {
    let props = serde_json::json!({
        "os": "Linux",
        "browser": "Chrome",
        "device": "",
        "system_locale": "en-US",
        "browser_user_agent": DISCORD_USER_AGENT,
        "browser_version": "131.0.0.0",
        "os_version": "",
        "referrer": "",
        "referring_domain": "",
        "referrer_current": "",
        "referring_domain_current": "",
        "release_channel": "stable",
        "client_build_number": 355000,
        "client_event_source": null
    });
    BASE64.encode(props.to_string())
}

/// Extracts displayable image and GIF attachments from Discord message attachments,
/// embeds (including Tenor/Giphy GIF embeds), or direct image URLs.
pub fn extract_media_attachments(
    content: &str,
    attachments: &[Value],
    embeds: &[Value],
) -> Vec<MediaAttachment> {
    let mut media = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for att in attachments {
        let Some(url) = att
            .get("proxy_url")
            .and_then(Value::as_str)
            .or_else(|| att.get("url").and_then(Value::as_str))
        else {
            continue;
        };
        let filename = att
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("image")
            .to_string();
        let content_type = att
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let lower_name = filename.to_ascii_lowercase();
        let is_gif = content_type.contains("gif") || lower_name.ends_with(".gif");
        let is_img = content_type.starts_with("image/")
            || lower_name.ends_with(".png")
            || lower_name.ends_with(".jpg")
            || lower_name.ends_with(".jpeg")
            || lower_name.ends_with(".webp")
            || is_gif;
        if is_img && seen.insert(url.to_string()) {
            media.push(MediaAttachment {
                url: url.to_string(),
                filename,
                is_gif,
            });
        }
    }

    for emb in embeds {
        let emb_type = emb
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let candidate_url = emb
            .pointer("/image/proxy_url")
            .and_then(Value::as_str)
            .or_else(|| emb.pointer("/image/url").and_then(Value::as_str))
            .or_else(|| emb.pointer("/thumbnail/proxy_url").and_then(Value::as_str))
            .or_else(|| emb.pointer("/thumbnail/url").and_then(Value::as_str));

        if let Some(url) = candidate_url {
            let lower = url.to_ascii_lowercase();
            let is_gif = emb_type == "gifv"
                || lower.contains(".gif")
                || lower.contains("tenor.com")
                || lower.contains("giphy.com");
            let label = emb
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(if is_gif { "gif" } else { "image" })
                .to_string();
            if seen.insert(url.to_string()) {
                media.push(MediaAttachment {
                    url: url.to_string(),
                    filename: label,
                    is_gif,
                });
            }
        }
    }

    for token in content.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if (lower.starts_with("https://") || lower.starts_with("http://"))
            && (lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".webp")
                || lower.ends_with(".gif"))
            && seen.insert(token.to_string())
        {
            let is_gif = lower.ends_with(".gif");
            let filename = token
                .rsplit('/')
                .next()
                .unwrap_or(if is_gif { "gif" } else { "image" })
                .to_string();
            media.push(MediaAttachment {
                url: token.to_string(),
                filename,
                is_gif,
            });
        }
    }

    media
}

/// Normalizes message text cleanly while preserving image/GIF indicators when
/// media support is toggled off (default) or on (`Shift + P`).
pub fn sanitize_text_message(content: &str, attachment_count: usize) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        if attachment_count > 0 {
            return Some(format!("[{attachment_count} attachment(s)]"));
        }
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let is_single_url = !trimmed.contains(char::is_whitespace);
    if is_single_url
        && (lower.starts_with("https://tenor.com/")
            || lower.starts_with("https://media.tenor.com/")
            || lower.starts_with("https://giphy.com/")
            || lower.starts_with("https://media.giphy.com/")
            || lower.ends_with(".gif"))
    {
        return Some("[gif]".to_string());
    }

    if attachment_count > 0 {
        Some(format!("{trimmed} [+{attachment_count} attachment(s)]"))
    } else {
        Some(trimmed.to_string())
    }
}

/// Replaces Discord user mention tokens (`<@123>` / `<@!123>`) with readable `@DisplayName`
/// using the message's `mentions` list and any known-user lookup map.
pub fn format_incoming_mentions(
    content: &str,
    mentions: &[MentionUser],
    known_users: Option<&std::collections::HashMap<String, MentionUser>>,
) -> String {
    let mut out = content.to_string();
    for m in mentions {
        let display = format!("@{}", m.display_name);
        out = out
            .replace(&format!("<@{}>", m.id), &display)
            .replace(&format!("<@!{}>", m.id), &display);
    }
    if let Some(map) = known_users {
        // Resolve any remaining `<@id>` tokens from our cached roster.
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(start) = rest.find("<@") {
            result.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            if let Some(end) = after.find('>') {
                let raw_id = after[..end].trim_start_matches('!');
                if !raw_id.is_empty() && raw_id.bytes().all(|b| b.is_ascii_digit()) {
                    if let Some(u) = map.get(raw_id) {
                        result.push('@');
                        result.push_str(&u.display_name);
                    } else {
                        result.push_str(&rest[start..start + 2 + end + 1]);
                    }
                    rest = &after[end + 1..];
                    continue;
                }
            }
            result.push_str("<@");
            rest = after;
        }
        result.push_str(rest);
        return result;
    }
    out
}

/// Truncates a reply preview string onto a single clean line.
pub fn format_reply_preview(raw: &str, attachment_count: usize, max_chars: usize) -> String {
    let collapsed: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let base = if collapsed.is_empty() {
        if attachment_count > 0 {
            format!("[{attachment_count} attachment(s)]")
        } else {
            "[message]".to_string()
        }
    } else {
        collapsed
    };
    let count = base.chars().count();
    if count > max_chars {
        let mut s: String = base.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        base
    }
}

pub fn format_discord_timestamp(iso: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|_| "--:--".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_incoming_user_mentions_and_reply_previews() {
        let mentions = vec![MentionUser {
            id: "123456789".into(),
            username: "alex_rs".into(),
            display_name: "Alex".into(),
        }];
        let rendered = format_incoming_mentions("hey <@123456789> and <@!123456789>!", &mentions, None);
        assert_eq!(rendered, "hey @Alex and @Alex!");

        let preview = format_reply_preview("line one\n  line two   very long text here", 0, 18);
        assert_eq!(preview, "line one line two…");
    }

    #[test]
    fn omits_standalone_gifs_but_preserves_text() {
        assert_eq!(
            sanitize_text_message("https://tenor.com/view/cat-gif-1234", 0).as_deref(),
            Some("[gif]")
        );
        assert_eq!(
            sanitize_text_message("hello voice chat!", 0).as_deref(),
            Some("hello voice chat!")
        );
        assert_eq!(sanitize_text_message("   ", 0), None);
    }
}
