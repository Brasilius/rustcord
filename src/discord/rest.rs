use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use crate::discord::search::{format_discord_timestamp_full, snowflake_to_unix_ms};
use crate::discord::{
    DISCORD_API_BASE, DISCORD_USER_AGENT, extract_media_attachments, format_incoming_mentions,
    format_reply_preview, sanitize_text_message, super_properties_base64,
};
use crate::model::{MentionUser, Message, ReplyReference};

#[derive(Debug, Clone)]
pub enum MessagePageQuery {
    Latest { limit: u8 },
    Before { message_id: String, limit: u8 },
    After { message_id: String, limit: u8 },
    Around { message_id: String, limit: u8 },
}

#[derive(Debug, Clone)]
pub struct MessagePageResult {
    pub messages: Vec<Message>,
    pub reached_beginning: bool,
    pub reached_end: bool,
}

#[derive(Debug, Clone)]
pub enum SearchApiScope {
    GuildChannel { guild_id: String, channel_id: String },
    DmChannel { channel_id: String },
}

#[derive(Debug, Clone, Default)]
pub struct SearchApiParams {
    pub content: Option<String>,
    pub author_id: Option<String>,
    pub min_id: Option<String>,
    pub max_id: Option<String>,
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct SearchPageResult {
    pub total_results: usize,
    pub offset: usize,
    pub hits: Vec<Message>,
}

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

    /// Fetches a paginated chunk of messages (`Latest`, `Before`, `After`, or `Around`)
    /// with automatic Discord `429 Too Many Requests` backoff.
    pub async fn fetch_messages_page(
        &self,
        channel_id: &str,
        query: MessagePageQuery,
    ) -> Result<MessagePageResult> {
        let (limit, extra_param) = match &query {
            MessagePageQuery::Latest { limit } => ((*limit).clamp(1, 100), None),
            MessagePageQuery::Before { message_id, limit } => {
                ((*limit).clamp(1, 100), Some(("before", message_id.as_str())))
            }
            MessagePageQuery::After { message_id, limit } => {
                ((*limit).clamp(1, 100), Some(("after", message_id.as_str())))
            }
            MessagePageQuery::Around { message_id, limit } => {
                ((*limit).clamp(1, 100), Some(("around", message_id.as_str())))
            }
        };

        let url = format!("{DISCORD_API_BASE}/channels/{channel_id}/messages");
        let mut last_err = None;

        for attempt in 0..4 {
            let mut req = self
                .client
                .get(&url)
                .header(AUTHORIZATION, self.auth_header()?)
                .query(&[("limit", limit.to_string())]);
            if let Some((k, v)) = extra_param {
                req = req.query(&[(k, v)]);
            }

            let resp = req.send().await?;
            let status = resp.status();

            if status == StatusCode::TOO_MANY_REQUESTS && attempt < 3 {
                let body = resp.text().await.unwrap_or_default();
                let wait_secs = parse_retry_after(&body).unwrap_or(1.5).clamp(0.25, 10.0);
                tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
                continue;
            }

            if !status.is_success() {
                last_err = Some(anyhow!("GET /channels/{channel_id}/messages failed: {status}"));
                break;
            }

            let raw: Vec<ApiMessage> = resp.json().await?;
            let raw_len = raw.len();
            let mut messages: Vec<Message> =
                raw.into_iter().filter_map(ApiMessage::into_model).collect();
            messages.sort_by_key(|m| (m.id.parse::<u64>().unwrap_or(0), m.timestamp_ms));

            let reached_beginning = matches!(
                query,
                MessagePageQuery::Latest { .. } | MessagePageQuery::Before { .. }
            ) && raw_len < limit as usize;

            let reached_end = match query {
                MessagePageQuery::Latest { .. } => true,
                MessagePageQuery::After { .. } => raw_len < limit as usize,
                _ => false,
            };

            return Ok(MessagePageResult {
                messages,
                reached_beginning,
                reached_end,
            });
        }

        Err(last_err.unwrap_or_else(|| anyhow!("failed to fetch messages after rate-limit retries")))
    }

    /// Queries Discord's server-side message search across all channel history
    /// (supporting `content`, `author_id`, `min_id`, `max_id`, and `offset`).
    /// Automatically handles `202 Accepted` (index building) and `429` backoff.
    pub async fn search_messages<F>(
        &self,
        scope: SearchApiScope,
        params: &SearchApiParams,
        mut on_indexing: F,
    ) -> Result<SearchPageResult>
    where
        F: FnMut(),
    {
        let (url, channel_filter) = match &scope {
            SearchApiScope::GuildChannel {
                guild_id,
                channel_id,
            } => (
                format!("{DISCORD_API_BASE}/guilds/{guild_id}/messages/search"),
                Some(channel_id.as_str()),
            ),
            SearchApiScope::DmChannel { channel_id } => (
                format!("{DISCORD_API_BASE}/channels/{channel_id}/messages/search"),
                None,
            ),
        };

        let mut query_pairs: Vec<(&str, String)> = vec![
            ("sort_by", "timestamp".to_string()),
            ("sort_order", "desc".to_string()),
        ];
        if let Some(cid) = channel_filter {
            query_pairs.push(("channel_id", cid.to_string()));
        }
        if let Some(ref c) = params.content {
            if !c.trim().is_empty() {
                query_pairs.push(("content", c.clone()));
            }
        }
        if let Some(ref aid) = params.author_id {
            query_pairs.push(("author_id", aid.clone()));
        }
        if let Some(ref min_id) = params.min_id {
            query_pairs.push(("min_id", min_id.clone()));
        }
        if let Some(ref max_id) = params.max_id {
            query_pairs.push(("max_id", max_id.clone()));
        }
        if params.offset > 0 {
            query_pairs.push(("offset", params.offset.to_string()));
        }

        for attempt in 0..5 {
            let resp = self
                .client
                .get(&url)
                .header(AUTHORIZATION, self.auth_header()?)
                .query(&query_pairs)
                .send()
                .await?;
            let status = resp.status();

            if status == StatusCode::ACCEPTED && attempt < 4 {
                on_indexing();
                let body = resp.text().await.unwrap_or_default();
                let wait_secs = parse_retry_after(&body).unwrap_or(2.0).clamp(0.5, 8.0);
                tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
                continue;
            }

            if status == StatusCode::TOO_MANY_REQUESTS && attempt < 4 {
                let body = resp.text().await.unwrap_or_default();
                let wait_secs = parse_retry_after(&body).unwrap_or(1.5).clamp(0.25, 10.0);
                tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
                continue;
            }

            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(anyhow!("Search failed ({status}): {body}"));
            }

            let raw: ApiSearchResponse = resp.json().await?;
            let mut hits = Vec::new();
            for group in raw.messages {
                // Discord returns each search match as a context group; pick the `hit: true` message.
                let matched = group
                    .into_iter()
                    .find(|m| m.hit.unwrap_or(false));
                if let Some(api_msg) = matched {
                    if let Some(model) = api_msg.into_model() {
                        hits.push(model);
                    }
                }
            }

            return Ok(SearchPageResult {
                total_results: raw.total_results,
                offset: params.offset,
                hits,
            });
        }

        Err(anyhow!("Discord search index is still warming up — try again in a moment"))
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

    /// Acknowledges read state up to `message_id` on Discord so unread dots stay synced across clients.
    pub async fn ack_message(&self, channel_id: &str, message_id: &str) -> Result<()> {
        let _ = self
            .client
            .post(format!(
                "{DISCORD_API_BASE}/channels/{channel_id}/messages/{message_id}/ack"
            ))
            .header(AUTHORIZATION, self.auth_header()?)
            .header(CONTENT_TYPE, "application/json")
            .json(&json!({ "token": serde_json::Value::Null }))
            .send()
            .await?;
        Ok(())
    }
}

fn parse_retry_after(body: &str) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    v.get("retry_after").and_then(serde_json::Value::as_f64)
}

#[derive(Debug, Deserialize)]
struct ApiSearchResponse {
    #[serde(default)]
    total_results: usize,
    #[serde(default)]
    messages: Vec<Vec<ApiMessage>>,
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
    hit: Option<bool>,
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
        let mentions: Vec<MentionUser> =
            self.mentions.into_iter().map(ApiUser::into_mention).collect();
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

        let (timestamp, parsed_ms) = format_discord_timestamp_full(&self.timestamp);
        let timestamp_ms = if parsed_ms != 0 {
            parsed_ms
        } else {
            snowflake_to_unix_ms(&self.id).unwrap_or(0)
        };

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
            timestamp,
            timestamp_ms,
            edited: self.edited_timestamp.is_some(),
            reply_to,
            mentions,
            media,
        })
    }
}
