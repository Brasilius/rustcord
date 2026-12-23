use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

/// Discord's Snowflake epoch: 2015-01-01T00:00:00.000Z in Unix milliseconds.
pub const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;

/// Converts a Unix timestamp in milliseconds to a Discord Snowflake ID string.
pub fn unix_ms_to_snowflake(unix_ms: i64) -> String {
    let offset = (unix_ms - DISCORD_EPOCH_MS).max(0) as u64;
    (offset << 22).to_string()
}

/// Extracts the Unix timestamp in milliseconds embedded inside a Discord Snowflake ID.
pub fn snowflake_to_unix_ms(snowflake: &str) -> Option<i64> {
    let raw: u64 = snowflake.parse().ok()?;
    Some(((raw >> 22) as i64) + DISCORD_EPOCH_MS)
}

/// Structured result of parsing a user's search query with optional time & author filters:
/// - `after:YYYY-MM-DD` (or `YYYY-MM`)
/// - `before:YYYY-MM-DD` (or `YYYY-MM`)
/// - `during:YYYY-MM-DD` (or `on:YYYY-MM-DD`)
/// - `last:<N><h|d|w|m>` (e.g., `last:24h`, `last:7d`, `last:2w`, `last:3m`)
/// - `from:@user` (or `from:user`)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedSearchQuery {
    pub content: Option<String>,
    pub author_query: Option<String>,
    pub min_id: Option<String>,
    pub max_id: Option<String>,
    pub min_unix_ms: Option<i64>,
    pub max_unix_ms: Option<i64>,
}

impl ParsedSearchQuery {
    pub fn has_filters(&self) -> bool {
        self.min_unix_ms.is_some() || self.max_unix_ms.is_some() || self.author_query.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_none() && !self.has_filters()
    }

    pub fn parse(raw: &str) -> Self {
        Self::parse_at(raw, Local::now().timestamp_millis())
    }

    pub fn parse_at(raw: &str, now_ms: i64) -> Self {
        let mut parsed = Self::default();
        let mut content_words = Vec::new();

        for token in raw.split_whitespace() {
            if let Some((key, val)) = token.split_once(':') {
                let key_low = key.to_ascii_lowercase();
                let val_trim = val.trim();
                if val_trim.is_empty() {
                    content_words.push(token);
                    continue;
                }
                match key_low.as_str() {
                    "after" => {
                        if let Some((start_ms, _)) = parse_date_bounds_ms(val_trim) {
                            parsed.min_unix_ms = Some(start_ms);
                            parsed.min_id = Some(unix_ms_to_snowflake(start_ms));
                            continue;
                        }
                    }
                    "before" => {
                        if let Some((start_ms, _)) = parse_date_bounds_ms(val_trim) {
                            let before_ms = start_ms.saturating_sub(1);
                            parsed.max_unix_ms = Some(before_ms);
                            parsed.max_id = Some(unix_ms_to_snowflake(before_ms));
                            continue;
                        }
                    }
                    "during" | "on" => {
                        if let Some((start_ms, end_ms)) = parse_date_bounds_ms(val_trim) {
                            parsed.min_unix_ms = Some(start_ms);
                            parsed.max_unix_ms = Some(end_ms);
                            parsed.min_id = Some(unix_ms_to_snowflake(start_ms));
                            parsed.max_id = Some(unix_ms_to_snowflake(end_ms));
                            continue;
                        }
                    }
                    "last" => {
                        if let Some(dur) = parse_relative_duration(val_trim) {
                            let start_ms = now_ms - dur.num_milliseconds();
                            parsed.min_unix_ms = Some(start_ms);
                            parsed.min_id = Some(unix_ms_to_snowflake(start_ms));
                            continue;
                        }
                    }
                    "from" => {
                        let clean = val_trim.trim_start_matches('@');
                        if !clean.is_empty() {
                            parsed.author_query = Some(clean.to_string());
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            content_words.push(token);
        }

        if !content_words.is_empty() {
            parsed.content = Some(content_words.join(" "));
        }
        parsed
    }

    /// Evaluates whether a local message matches this parsed query (used for local filtering & demo mode).
    pub fn matches_local(&self, author_name: &str, content: &str, timestamp_ms: i64) -> bool {
        if let Some(min_ms) = self.min_unix_ms {
            if timestamp_ms > 0 && timestamp_ms < min_ms {
                return false;
            }
        }
        if let Some(max_ms) = self.max_unix_ms {
            if timestamp_ms > 0 && timestamp_ms > max_ms {
                return false;
            }
        }
        if let Some(ref author_q) = self.author_query {
            if !author_name
                .to_ascii_lowercase()
                .contains(&author_q.to_ascii_lowercase())
            {
                return false;
            }
        }
        if let Some(ref text_q) = self.content {
            let low = text_q.to_ascii_lowercase();
            if !content.to_ascii_lowercase().contains(&low)
                && !author_name.to_ascii_lowercase().contains(&low)
            {
                return false;
            }
        }
        true
    }
}

/// Parses `YYYY-MM-DD` or `YYYY-MM` into `(start_of_period_ms, end_of_period_ms)` in local time.
fn parse_date_bounds_ms(spec: &str) -> Option<(i64, i64)> {
    if let Ok(date) = NaiveDate::parse_from_str(spec, "%Y-%m-%d") {
        let start = local_naive_to_ms(date.and_time(NaiveTime::MIN));
        let end = local_naive_to_ms(
            date.and_hms_milli_opt(23, 59, 59, 999)
                .unwrap_or_else(|| date.and_time(NaiveTime::MIN)),
        );
        return Some((start, end));
    }

    // Also support `YYYY-MM` (whole month range)
    let mut parts = spec.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) {
        return None;
    }
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next_month = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let last_day = next_month.pred_opt()?;
    let start = local_naive_to_ms(first.and_time(NaiveTime::MIN));
    let end = local_naive_to_ms(
        last_day
            .and_hms_milli_opt(23, 59, 59, 999)
            .unwrap_or_else(|| last_day.and_time(NaiveTime::MIN)),
    );
    Some((start, end))
}

fn local_naive_to_ms(dt: NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(&dt)
        .earliest()
        .map(|d| d.timestamp_millis())
        .unwrap_or_else(|| dt.and_utc().timestamp_millis())
}

fn parse_relative_duration(spec: &str) -> Option<Duration> {
    let low = spec.to_ascii_lowercase();
    let unit = low.chars().last()?;
    let num: i64 = low[..low.len().saturating_sub(unit.len_utf8())]
        .parse()
        .ok()?;
    if num <= 0 {
        return None;
    }
    match unit {
        'h' => Some(Duration::hours(num)),
        'd' => Some(Duration::days(num)),
        'w' => Some(Duration::weeks(num)),
        'm' => Some(Duration::days(num * 30)),
        'y' => Some(Duration::days(num * 365)),
        _ => None,
    }
}

/// Formats an ISO-8601 Discord timestamp:
/// - `HH:MM` if the message is from today (local calendar day)
/// - `YYYY-MM-DD HH:MM` if from an earlier date
/// Returns `(formatted, unix_ms)`.
pub fn format_discord_timestamp_full(iso: &str) -> (String, i64) {
    let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(iso) else {
        return ("--:--".to_string(), 0);
    };
    let local_dt = parsed.with_timezone(&Local);
    let today = Local::now().date_naive();
    let formatted = if local_dt.date_naive() == today {
        local_dt.format("%H:%M").to_string()
    } else if local_dt.year() == today.year() {
        local_dt.format("%m-%d %H:%M").to_string()
    } else {
        local_dt.format("%Y-%m-%d %H:%M").to_string()
    };
    (formatted, parsed.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snowflake_roundtrip_matches_discord_epoch() {
        let ts = 1_735_689_600_000i64; // 2025-01-01T00:00:00Z
        let sf = unix_ms_to_snowflake(ts);
        assert_eq!(snowflake_to_unix_ms(&sf), Some(ts));
    }

    #[test]
    fn parses_time_range_author_and_content_filters() {
        let q = ParsedSearchQuery::parse_at(
            "voice bug after:2026-01-01 before:2026-06-01 from:@alex",
            1_780_000_000_000,
        );
        assert_eq!(q.content.as_deref(), Some("voice bug"));
        assert_eq!(q.author_query.as_deref(), Some("alex"));
        assert!(q.min_id.is_some());
        assert!(q.max_id.is_some());
        assert!(q.min_unix_ms.unwrap() < q.max_unix_ms.unwrap());

        let during = ParsedSearchQuery::parse_at("during:2025-12-22 hello", 1_780_000_000_000);
        assert_eq!(during.content.as_deref(), Some("hello"));
        assert!(during.min_unix_ms.unwrap() < during.max_unix_ms.unwrap());
        let diff_ms = during.max_unix_ms.unwrap() - during.min_unix_ms.unwrap();
        assert!(diff_ms >= 86_399_000 && diff_ms <= 86_400_000);

        let rel = ParsedSearchQuery::parse_at("last:7d deploy", 1_780_000_000_000);
        assert_eq!(rel.content.as_deref(), Some("deploy"));
        assert_eq!(
            rel.min_unix_ms,
            Some(1_780_000_000_000 - 7 * 24 * 3600 * 1000)
        );
    }

    #[test]
    fn local_filter_checks_time_author_and_text() {
        let q = ParsedSearchQuery::parse_at("last:7d from:@alex bug", 10_000_000_000);
        assert!(q.matches_local("Alex", "found a bug", 9_999_000_000));
        assert!(!q.matches_local("Maya", "found a bug", 9_999_000_000));
        assert!(!q.matches_local("Alex", "found a bug", 1_000_000_000));
    }
}
