use anyhow::{Context, Result, anyhow};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use crate::discord::{
    DISCORD_API_BASE, DISCORD_USER_AGENT, extract_media_attachments, format_discord_timestamp,
    format_incoming_mentions, format_reply_preview, sanitize_text_message, super_properties_base64,
};
use crate::model::{MentionUser, Message, ReplyReference};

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

    pub async fn send_message(
        &self,
        channel_id: &str,
        content: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<Message> {
        let mut body = json!({ "content": content });
        if let Some(ref_id) = reply_to_message_id {
            body["message_reference"] = json!({ "message_id": ref_id });
        }
        let resp = self
            .client
            .post(format!("{DISCORD_API_BASE}/channels/{channel_id}/messages"))
            .header(AUTHORIZATION, self.auth_header()?)
            .header(CONTENT_TYPE, "application/json")
            .json(&body)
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
    mentions: Vec<ApiUser>,
    #[serde(default)]
    attachments: Vec<serde_json::Value>,
    #[serde(default)]
    embeds: Vec<serde_json::Value>,
    message_reference: Option<ApiMessageReference>,
    referenced_message: Option<Box<ApiReferencedMessage>>,
}

#[derive(Debug, Deserialize)]
struct ApiMessageReference {
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiReferencedMessage {
    id: String,
    author: ApiUser,
    #[serde(default)]
    content: String,
    #[serde(default)]
    mentions: Vec<ApiUser>,
    #[serde(default)]
    attachments: Vec<serde_json::Value>,
}

impl ApiUser {
    fn into_mention(self) -> MentionUser {
        let display_name = self
            .global_name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.username.clone());
        MentionUser {
            id: self.id,
            username: self.username,
            display_name,
        }
    }
}

impl ApiMessage {
    fn into_model(self) -> Option<Message> {
        let mentions: Vec<MentionUser> = self.mentions.into_iter().map(ApiUser::into_mention).collect();
        let media = extract_media_attachments(&self.content, &self.attachments, &self.embeds);
        let raw_cleaned =
            sanitize_text_message(&self.content, self.attachments.len()).or_else(|| {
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
        let cleaned = format_incoming_mentions(&raw_cleaned, &mentions, None);

        let author_name = self
            .author
            .global_name
            .filter(|n| !n.is_empty())
            .unwrap_or(self.author.username);

        let reply_to = if let Some(ref_msg) = self.referenced_message {
            let ref_mentions: Vec<MentionUser> = ref_msg
                .mentions
                .into_iter()
                .map(ApiUser::into_mention)
                .collect();
            let ref_author = ref_msg
                .author
                .global_name
                .filter(|n| !n.is_empty())
                .unwrap_or(ref_msg.author.username);
            let formatted_ref = format_incoming_mentions(&ref_msg.content, &ref_mentions, None);
            let preview = format_reply_preview(&formatted_ref, ref_msg.attachments.len(), 90);
            Some(ReplyReference {
                message_id: ref_msg.id,
                author_name: ref_author,
                content_preview: preview,
            })
        } else if let Some(ref_id) = self.message_reference.and_then(|r| r.message_id) {
            Some(ReplyReference {
                message_id: ref_id,
                author_name: String::new(),
                content_preview: String::new(),
            })
        } else {
            None
        };

        Some(Message {
            id: self.id,
            channel_id: self.channel_id,
            author_id: self.author.id,
            author_name,
            content: cleaned,
            timestamp: format_discord_timestamp(&self.timestamp),
            edited: self.edited_timestamp.is_some(),
            reply_to,
            mentions,
            media,
        })
    }
}
