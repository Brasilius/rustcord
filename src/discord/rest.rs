use anyhow::{Context, Result, anyhow};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use crate::discord::{
    DISCORD_API_BASE, DISCORD_USER_AGENT, extract_media_attachments, format_discord_timestamp,
    sanitize_text_message, super_properties_base64,
};
use crate::model::Message;

#[derive(Clone)]
pub struct DiscordRest {
    client: reqwest::Client,
    token: String,
}

impl DiscordRest {
    pub fn new(token: String) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(DISCORD_USER_AGENT));
        headers.insert(
            "X-Super-Properties",
            HeaderValue::from_str(&super_properties_base64())?,
        );
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .context("failed to build Discord REST HTTP client")?;
        Ok(Self { client, token })
    }

    fn auth_header(&self) -> Result<HeaderValue> {
        HeaderValue::from_str(&self.token).context("invalid Discord token header")
    }

    pub async fn fetch_messages(&self, channel_id: &str, limit: u8) -> Result<Vec<Message>> {
        let resp = self
            .client
            .get(format!(
                "{DISCORD_API_BASE}/channels/{channel_id}/messages?limit={limit}"
            ))
            .header(AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!(
                "GET /channels/{channel_id}/messages failed: {}",
                resp.status()
            ));
        }
        let mut raw: Vec<ApiMessage> = resp.json().await?;
        // Discord returns newest-first; reverse to chronological order.
        raw.reverse();
        Ok(raw.into_iter().filter_map(ApiMessage::into_model).collect())
    }

    pub async fn send_message(&self, channel_id: &str, content: &str) -> Result<Message> {
        let resp = self
            .client
            .post(format!("{DISCORD_API_BASE}/channels/{channel_id}/messages"))
            .header(AUTHORIZATION, self.auth_header()?)
            .header(CONTENT_TYPE, "application/json")
            .json(&json!({ "content": content }))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("Failed to send message ({status}): {body}"));
        }
        let raw: ApiMessage = resp.json().await?;
        raw.into_model()
            .ok_or_else(|| anyhow!("sent message had empty displayable text"))
    }
}

#[derive(Debug, Deserialize)]
pub struct ApiUser {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiMessage {
    id: String,
    channel_id: String,
    author: ApiUser,
    #[serde(default)]
    content: String,
    timestamp: String,
    edited_timestamp: Option<String>,
    #[serde(default)]
    attachments: Vec<serde_json::Value>,
    #[serde(default)]
    embeds: Vec<serde_json::Value>,
    referenced_message: Option<Box<ApiReferencedMessage>>,
}

#[derive(Debug, Deserialize)]
struct ApiReferencedMessage {
    author: ApiUser,
}

impl ApiMessage {
    fn into_model(self) -> Option<Message> {
        let media = extract_media_attachments(&self.content, &self.attachments, &self.embeds);
        let cleaned = sanitize_text_message(&self.content, self.attachments.len()).or_else(|| {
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
        let author_name = self
            .author
            .global_name
            .filter(|n| !n.is_empty())
            .unwrap_or(self.author.username);
        let reply_to = self.referenced_message.map(|r| {
            r.author
                .global_name
                .filter(|n| !n.is_empty())
                .unwrap_or(r.author.username)
        });
        Some(Message {
            id: self.id,
            channel_id: self.channel_id,
            author_id: self.author.id,
            author_name,
            content: cleaned,
            timestamp: format_discord_timestamp(&self.timestamp),
            edited: self.edited_timestamp.is_some(),
            reply_to,
            media,
        })
    }
}
