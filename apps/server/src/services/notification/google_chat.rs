//! Google Chat notification dispatcher.
//!
//! Posts a `cardsV2` message to a space's incoming webhook
//! (`https://chat.googleapis.com/v1/spaces/…/messages?key=…&token=…`). The
//! URL is the whole credential: it names the space and carries the
//! webhook's key and token, so it is stored as a secret.
//!
//! Every alert about one issue goes to one thread: the thread key is the
//! issue id and `messageReplyOption=REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD`
//! starts the thread on the first alert and replies in it afterwards.
//!
//! Google Chat limits each space's webhook to about one message a second and
//! answers 429 beyond that. A 429 is retried here after a short wait, twice;
//! if the space is still busy the delivery fails and the alert worker retries
//! it later with its own backoff, as for every other provider.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;

use super::{NotificationDispatcher, NotificationResult, deliver};
use crate::error::{AppError, AppResult};
use crate::models::{AlertIntegration, AlertPayload, GoogleChatConfig};

/// The only host a Google Chat webhook lives on.
pub const GOOGLE_CHAT_HOST: &str = "chat.googleapis.com";

/// Query parameters Rustrak sets itself, removed from the stored URL first.
const OWN_PARAMS: [&str; 2] = ["threadKey", "messageReplyOption"];

/// Waits before each retry of a 429, in order.
const RATE_LIMIT_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

pub struct GoogleChatNotifier {
    client: reqwest::Client,
    rate_limit_waits: &'static [Duration],
}

impl GoogleChatNotifier {
    pub fn new() -> Self {
        Self {
            client: super::shared_http_client().clone(),
            rate_limit_waits: &RATE_LIMIT_WAITS,
        }
    }

    /// The same notifier with its own waits after a 429, so a test does not
    /// sleep for seconds.
    #[doc(hidden)]
    pub fn with_rate_limit_waits(waits: &'static [Duration]) -> Self {
        Self {
            rate_limit_waits: waits,
            ..Self::new()
        }
    }

    /// Text for a card widget, which reads a small set of HTML tags.
    fn escape_html(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// Text for the message's `text`, where `<users/all>` mentions everyone
    /// and `<url|label>` is a link. Chat does not decode entities there, so a
    /// zero-width space after each `<` keeps an issue title from mentioning
    /// the whole space while it reads the same.
    fn defuse_text(text: &str) -> String {
        text.replace('<', "<\u{200B}")
    }

    fn alert_type_display(alert_type: &str) -> String {
        match alert_type {
            "new_issue" => "New issue".to_string(),
            "regression" => "Regression".to_string(),
            "escalating" => "Escalating issue".to_string(),
            "new_feedback" => "New feedback".to_string(),
            "new_event" => "New event".to_string(),
            "test" => "Test alert".to_string(),
            other => {
                let mut words = other.split('_');
                let first = words.next().unwrap_or_default();
                let mut chars = first.chars();
                let first = match chars.next() {
                    Some(c) => c.to_uppercase().chain(chars).collect::<String>(),
                    None => String::new(),
                };
                std::iter::once(first)
                    .chain(words.map(str::to_string))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        }
    }

    fn field(label: &str, value: &str) -> serde_json::Value {
        json!({
            "decoratedText": {
                "topLabel": label,
                "text": Self::escape_html(value),
                "wrapText": true
            }
        })
    }

    /// The `cardsV2` message for an alert.
    pub fn format_message(payload: &AlertPayload) -> serde_json::Value {
        let kind = Self::alert_type_display(&payload.alert_type);
        let issue = &payload.issue;
        let level = issue.level.as_deref().filter(|l| !l.is_empty());
        let time = |t: &chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%d %H:%M UTC").to_string();

        let mut widgets = vec![Self::field("Issue", &issue.title)];
        widgets.push(Self::field("Project", &payload.project.name));
        if let Some(env) = payload
            .event
            .environment
            .as_deref()
            .filter(|e| !e.is_empty())
        {
            widgets.push(Self::field("Environment", env));
        }
        if let Some(level) = level {
            widgets.push(Self::field("Level", level));
        }
        if let Some(culprit) = issue.culprit.as_deref().filter(|c| !c.is_empty()) {
            widgets.push(Self::field("Culprit", culprit));
        }
        widgets.push(Self::field("First seen", &time(&issue.first_seen)));
        widgets.push(Self::field("Last seen", &time(&issue.last_seen)));
        widgets.push(Self::field("Events", &issue.event_count.to_string()));
        widgets.push(json!({
            "buttonList": {
                "buttons": [{
                    "text": "View in Rustrak",
                    "onClick": { "openLink": { "url": payload.issue_url } }
                }]
            }
        }));

        json!({
            // The notification's text, and what a client without cards shows.
            "text": Self::defuse_text(&format!(
                "{kind} in {}: {} ({}{}, {} events)",
                payload.project.name,
                issue.title,
                issue.short_id,
                level.map(|l| format!(", {l}")).unwrap_or_default(),
                issue.event_count,
            )),
            "cardsV2": [{
                "cardId": "rustrak-alert",
                "card": {
                    "header": {
                        "title": format!("{kind} in {}", payload.project.name),
                        "subtitle": issue.short_id,
                    },
                    "sections": [{ "widgets": widgets }]
                }
            }]
        })
    }

    /// The URL a message is posted to: the stored one, replying in
    /// `thread_key`'s thread when there is one.
    fn post_url(config: &GoogleChatConfig, thread_key: Option<&str>) -> Result<url::Url, String> {
        let mut url = url::Url::parse(&config.webhook_url)
            .map_err(|_| "Invalid Google Chat webhook URL".to_string())?;
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| !OWN_PARAMS.contains(&k.as_ref()))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        {
            let mut query = url.query_pairs_mut();
            query.clear();
            for (k, v) in &kept {
                query.append_pair(k, v);
            }
            if thread_key.is_some() {
                query.append_pair("messageReplyOption", "REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD");
            }
        }
        Ok(url)
    }

    /// Posts a built message, an alert's or a plugin's, to the space, in
    /// `thread_key`'s thread when there is one.
    pub async fn send_message(
        &self,
        config: &GoogleChatConfig,
        mut message: serde_json::Value,
        thread_key: Option<&str>,
    ) -> NotificationResult {
        let url = match Self::post_url(config, thread_key) {
            Ok(url) => url,
            Err(e) => return NotificationResult::failure(e, None),
        };
        if let Some(key) = thread_key {
            message["thread"] = json!({ "threadKey": key });
        }
        let mut waits = self.rate_limit_waits.iter();
        loop {
            let (status, body) = match deliver(
                self.client
                    .post(url.clone())
                    .header("Content-Type", "application/json; charset=UTF-8")
                    .json(&message),
            )
            .await
            {
                Ok(answer) => answer,
                // The URL is the secret: a failure never repeats it.
                Err(failure) => return redacted(failure, &url),
            };
            if (200..=299).contains(&status) {
                return NotificationResult::success(Some(status));
            }
            if status == 429
                && let Some(wait) = waits.next()
            {
                tokio::time::sleep(*wait).await;
                continue;
            }
            return NotificationResult::failure(Self::error_message(status, &body), Some(status));
        }
    }

    /// What Google said, from its `{"error": {"message": …}}` body.
    fn error_message(status: u16, body: &str) -> String {
        let said = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|b| b["error"]["message"].as_str().map(str::to_string));
        match (status, said) {
            (429, _) => "Google Chat rate limit reached for this space".to_string(),
            (401 | 403, _) => {
                "Google Chat refused the webhook: it was deleted or its key is wrong".to_string()
            }
            (404, _) => "Google Chat space or webhook not found".to_string(),
            (_, Some(message)) => format!("Google Chat API error: {message}"),
            _ => format!("Google Chat API error: HTTP {status}"),
        }
    }
}

/// A failure without the webhook's key and token: transport errors quote
/// the URL, and failures are stored and shown to whoever reads the channel.
fn redacted(mut failure: NotificationResult, url: &url::Url) -> NotificationResult {
    if let Some(message) = failure.error_message.as_mut() {
        if let Some(query) = url.query() {
            *message = message.replace(query, crate::models::alert::SECRET_MASK);
        }
        for (_, value) in url
            .query_pairs()
            .filter(|(k, _)| k == "key" || k == "token")
        {
            if !value.is_empty() {
                *message = message.replace(value.as_ref(), crate::models::alert::SECRET_MASK);
            }
        }
    }
    failure
}

impl Default for GoogleChatNotifier {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NotificationDispatcher for GoogleChatNotifier {
    async fn send(
        &self,
        integration: &AlertIntegration,
        _routing: &serde_json::Value,
        payload: &AlertPayload,
    ) -> NotificationResult {
        let config: GoogleChatConfig = match serde_json::from_value(integration.credentials.clone())
        {
            Ok(c) => c,
            Err(e) => {
                return NotificationResult::failure(
                    format!("Invalid Google Chat credentials: {e}"),
                    None,
                );
            }
        };
        // A test alert names no real issue: it gets a thread of its own.
        let thread_key = (payload.alert_type != "test").then_some(payload.issue.id.as_str());
        self.send_message(&config, Self::format_message(payload), thread_key)
            .await
    }

    fn validate_config(&self, config: &serde_json::Value) -> AppResult<()> {
        let config: GoogleChatConfig = serde_json::from_value(config.clone())
            .map_err(|e| AppError::Validation(format!("Invalid Google Chat config: {e}")))?;
        validate_webhook_url(&config.webhook_url)
    }
}

/// A Google Chat incoming webhook: HTTPS on `chat.googleapis.com`, a space's
/// messages, with its key and token. Anything else is refused, so the URL
/// field cannot send the server's requests anywhere else.
pub fn validate_webhook_url(webhook_url: &str) -> AppResult<()> {
    let invalid =
        |why: &str| AppError::Validation(format!("Invalid Google Chat webhook URL: {why}"));
    if webhook_url.trim().is_empty() {
        return Err(AppError::Validation(
            "Google Chat webhook URL is required".to_string(),
        ));
    }
    let url = url::Url::parse(webhook_url).map_err(|_| invalid("not a URL"))?;
    if url.scheme() != "https" {
        return Err(invalid("it must use HTTPS"));
    }
    if url.host_str() != Some(GOOGLE_CHAT_HOST)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid("host must be chat.googleapis.com"));
    }
    let segments: Vec<&str> = url.path_segments().map(|s| s.collect()).unwrap_or_default();
    if !matches!(segments.as_slice(), ["v1", "spaces", space, "messages"] if !space.is_empty()) {
        return Err(invalid(
            "it must be a space's /v1/spaces/…/messages address",
        ));
    }
    let has = |name: &str| url.query_pairs().any(|(k, v)| k == name && !v.is_empty());
    if !has("key") || !has("token") {
        return Err(invalid("its key and token are missing"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    const URL: &str = "https://chat.googleapis.com/v1/spaces/AAAA123/messages?key=k-1&token=t-1";

    fn payload() -> AlertPayload {
        AlertPayload {
            alert_id: "a-1".to_string(),
            alert_type: "new_issue".to_string(),
            triggered_at: Utc::now(),
            project: crate::models::ProjectInfo {
                id: 1,
                name: "Shop".to_string(),
                slug: "shop".to_string(),
            },
            issue: crate::models::IssueInfo {
                id: "0b0f7c5e-0000-4000-8000-000000000001".to_string(),
                short_id: "SHOP-1".to_string(),
                title: "TypeError: x is <undefined> & y".to_string(),
                level: Some("error".to_string()),
                first_seen: Utc.with_ymd_and_hms(2026, 12, 1, 8, 30, 0).unwrap(),
                last_seen: Utc.with_ymd_and_hms(2026, 12, 2, 9, 45, 0).unwrap(),
                event_count: 7,
                culprit: Some("checkout.submit".to_string()),
            },
            issue_url: "https://errors.example.com/projects/1/issues/x".to_string(),
            event: crate::models::EventInfo {
                id: "0".repeat(32),
                url: "https://errors.example.com/e".to_string(),
                environment: Some("production".to_string()),
            },
            actor: "Rustrak".to_string(),
        }
    }

    fn widget_texts(message: &serde_json::Value) -> Vec<(String, String)> {
        message["cardsV2"][0]["card"]["sections"][0]["widgets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| {
                let d = w.get("decoratedText")?;
                Some((
                    d["topLabel"].as_str()?.to_string(),
                    d["text"].as_str()?.to_string(),
                ))
            })
            .collect()
    }

    #[test]
    fn the_card_shows_what_the_issue_is_and_links_to_it() {
        let message = GoogleChatNotifier::format_message(&payload());
        let card = &message["cardsV2"][0]["card"];
        assert_eq!(card["header"]["title"], "New issue in Shop");
        assert_eq!(card["header"]["subtitle"], "SHOP-1");
        assert_eq!(
            widget_texts(&message),
            [
                ("Issue", "TypeError: x is &lt;undefined&gt; &amp; y"),
                ("Project", "Shop"),
                ("Environment", "production"),
                ("Level", "error"),
                ("Culprit", "checkout.submit"),
                ("First seen", "2026-12-01 08:30 UTC"),
                ("Last seen", "2026-12-02 09:45 UTC"),
                ("Events", "7"),
            ]
            .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        let widgets = card["sections"][0]["widgets"].as_array().unwrap();
        let button = &widgets.last().unwrap()["buttonList"]["buttons"][0];
        assert_eq!(button["text"], "View in Rustrak");
        assert_eq!(
            button["onClick"]["openLink"]["url"],
            "https://errors.example.com/projects/1/issues/x"
        );
    }

    #[test]
    fn missing_facts_leave_their_rows_out() {
        let mut p = payload();
        p.issue.level = None;
        p.issue.culprit = None;
        p.event.environment = None;
        let labels: Vec<String> = widget_texts(&GoogleChatNotifier::format_message(&p))
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert_eq!(
            labels,
            ["Issue", "Project", "First seen", "Last seen", "Events"]
        );
    }

    #[test]
    fn the_text_cannot_mention_the_whole_space() {
        let mut p = payload();
        p.issue.title = "boom <users/all>".to_string();
        let message = GoogleChatNotifier::format_message(&p);
        let text = message["text"].as_str().unwrap();
        assert!(!text.contains("<users/all>"), "{text}");
        assert_eq!(
            text.replace('\u{200B}', ""),
            "New issue in Shop: boom <users/all> (SHOP-1, error, 7 events)"
        );
    }

    #[test]
    fn every_alert_kind_reads_as_words() {
        for (kind, shown) in [
            ("new_issue", "New issue"),
            ("regression", "Regression"),
            ("escalating", "Escalating issue"),
            ("new_feedback", "New feedback"),
            ("new_event", "New event"),
            ("test", "Test alert"),
            ("something_else", "Something else"),
        ] {
            assert_eq!(GoogleChatNotifier::alert_type_display(kind), shown);
        }
    }

    #[test]
    fn a_threaded_post_replies_and_keeps_the_webhooks_key() {
        let config = GoogleChatConfig {
            webhook_url: format!("{URL}&threadKey=old&messageReplyOption=X"),
        };
        let url = GoogleChatNotifier::post_url(&config, Some("issue-1")).unwrap();
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs,
            [
                ("key", "k-1"),
                ("token", "t-1"),
                ("messageReplyOption", "REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD"),
            ]
            .map(|(a, b)| (a.to_string(), b.to_string()))
        );
        let unthreaded = GoogleChatNotifier::post_url(&config, None).unwrap();
        assert_eq!(unthreaded.query(), Some("key=k-1&token=t-1"));
    }

    #[test]
    fn only_a_space_webhook_on_chat_googleapis_com_is_accepted() {
        assert!(validate_webhook_url(URL).is_ok());
        for bad in [
            "",
            "not a url",
            "http://chat.googleapis.com/v1/spaces/A/messages?key=k&token=t",
            "https://chat.googleapis.com.evil.example/v1/spaces/A/messages?key=k&token=t",
            "https://evil.example/v1/spaces/A/messages?key=k&token=t",
            "https://chat.googleapis.com:8443/v1/spaces/A/messages?key=k&token=t",
            "https://user@chat.googleapis.com/v1/spaces/A/messages?key=k&token=t",
            "https://chat.googleapis.com/v1/spaces/A/members?key=k&token=t",
            "https://chat.googleapis.com/v1/spaces//messages?key=k&token=t",
            "https://chat.googleapis.com/v1/spaces/A/messages?key=k",
            "https://chat.googleapis.com/v1/spaces/A/messages?token=t",
        ] {
            assert!(validate_webhook_url(bad).is_err(), "{bad} was accepted");
        }
    }

    const ONE_WAIT: &[Duration] = &[Duration::from_millis(10)];
    const TWO_WAITS: &[Duration] = &[Duration::from_millis(5), Duration::from_millis(5)];

    /// Answers each connection with the next of `answers` and keeps what was
    /// sent.
    async fn chat_server(
        answers: Vec<&'static str>,
    ) -> (
        std::net::SocketAddr,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            for answer in answers {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                // Headers, then a body of content-length bytes.
                loop {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).to_string());
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        (addr, seen)
    }

    #[tokio::test]
    async fn an_alert_replies_in_its_issues_thread_after_waiting_out_a_429() {
        super::super::allow_private_destinations(true);
        let (addr, seen) = chat_server(vec!["429 Too Many Requests", "200 OK"]).await;
        let notifier = GoogleChatNotifier::with_rate_limit_waits(ONE_WAIT);
        let config = GoogleChatConfig {
            webhook_url: format!("http://{addr}/v1/spaces/A/messages?key=k&token=t"),
        };
        let p = payload();
        let result = notifier
            .send_message(
                &config,
                GoogleChatNotifier::format_message(&p),
                Some(&p.issue.id),
            )
            .await;
        assert!(result.success, "{:?}", result.error_message);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "the 429 is retried once");
        let request = &seen[1];
        assert!(
            request.starts_with("POST /v1/spaces/A/messages?key=k&token=t&messageReplyOption=REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD "),
            "{request}"
        );
        let body: serde_json::Value =
            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["thread"]["threadKey"], p.issue.id);
        assert_eq!(body["cardsV2"][0]["card"]["header"]["subtitle"], "SHOP-1");
    }

    #[tokio::test]
    async fn a_space_still_busy_after_the_waits_fails_for_the_retry_worker() {
        super::super::allow_private_destinations(true);
        let (addr, seen) = chat_server(vec!["429 Too Many Requests"; 3]).await;
        let notifier = GoogleChatNotifier::with_rate_limit_waits(TWO_WAITS);
        let config = GoogleChatConfig {
            webhook_url: format!("http://{addr}/v1/spaces/A/messages?key=k&token=t"),
        };
        let result = notifier
            .send_message(&config, json!({ "text": "hi" }), None)
            .await;
        assert!(!result.success);
        assert_eq!(result.http_status, Some(429));
        assert!(result.error_message.unwrap().contains("rate limit"));
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_transport_failure_does_not_repeat_the_key_or_token() {
        let url = url::Url::parse(URL).unwrap();
        let failure = NotificationResult::failure(
            format!("Request failed: error sending request for url ({URL})"),
            None,
        );
        let message = redacted(failure, &url).error_message.unwrap();
        assert!(
            !message.contains("k-1") && !message.contains("t-1"),
            "{message}"
        );
    }

    #[test]
    fn google_errors_are_read_without_repeating_the_url() {
        let body = r#"{"error":{"code":400,"message":"Invalid JSON payload","status":"INVALID_ARGUMENT"}}"#;
        assert_eq!(
            GoogleChatNotifier::error_message(400, body),
            "Google Chat API error: Invalid JSON payload"
        );
        assert_eq!(
            GoogleChatNotifier::error_message(500, ""),
            "Google Chat API error: HTTP 500"
        );
        assert!(GoogleChatNotifier::error_message(429, "").contains("rate limit"));
    }
}
