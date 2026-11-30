//! Thin Gmail REST client. Every failure is mapped to a `ConnectorError`.

use std::sync::Arc;

use haste_core::connector::ConnectorError;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::auth::TokenSource;
use crate::errors::classify;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub email_address: String,
    pub history_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ThreadRef {
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadList {
    #[serde(default)]
    pub threads: Vec<ThreadRef>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct HistoryMessage {
    #[serde(rename = "threadId", default)]
    pub thread_id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct HistoryRecord {
    #[serde(default)]
    pub messages: Vec<HistoryMessage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryList {
    #[serde(default)]
    pub history: Vec<HistoryRecord>,
    pub history_id: Option<String>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DraftCreated {
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DraftRef {
    pub id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftList {
    #[serde(default)]
    pub drafts: Vec<DraftRef>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiDraft {
    pub id: String,
    pub message: ApiMessage,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApiBody {
    pub data: Option<String>,
    /// Size in bytes of the part (attachments are listed by this and `filename`, never fetched).
    #[serde(default)]
    pub size: u64,
    /// Gmail's id for fetching an attachment's content later.
    #[serde(default, rename = "attachmentId")]
    pub attachment_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiPart {
    #[serde(default)]
    pub mime_type: String,
    /// Non-empty for an attachment.
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub headers: Vec<ApiHeader>,
    #[serde(default)]
    pub body: ApiBody,
    #[serde(default)]
    pub parts: Vec<ApiPart>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiMessage {
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub label_ids: Vec<String>,
    #[serde(default)]
    pub snippet: String,
    pub internal_date: Option<String>,
    pub payload: Option<ApiPart>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApiThread {
    pub id: String,
    #[serde(default)]
    pub messages: Vec<ApiMessage>,
}

#[derive(Clone)]
pub struct GmailClient {
    http: reqwest::Client,
    base: String,
    tokens: Arc<TokenSource>,
}

/// The timestamp in "Retry after 2026-11-17T15:30:00.000Z" of a Google answer, or nothing. Only a
/// string of the exact timestamp shape is returned.
fn retry_after(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    let Some(at) = lower.find("retry after ") else {
        return String::new();
    };
    let Some(rest) = body.get(at + "retry after ".len()..) else {
        return String::new();
    };
    let tail: String = rest.chars().take(24).collect();
    let shaped = tail.len() == 24
        && tail.chars().enumerate().all(|(i, c)| match i {
            4 | 7 => c == '-',
            10 => c == 'T',
            13 | 16 => c == ':',
            19 => c == '.',
            23 => c == 'Z',
            _ => c.is_ascii_digit(),
        });
    if shaped {
        tail
    } else {
        String::new()
    }
}

type Query<'a> = &'a [(&'a str, String)];

impl GmailClient {
    #[must_use]
    pub fn new(http: reqwest::Client, base_url: &str, tokens: Arc<TokenSource>) -> Self {
        Self {
            http,
            base: base_url.trim_end_matches('/').to_owned(),
            tokens,
        }
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<Option<String>, ConnectorError> {
        let token = self.tokens.access_token().await?;
        let response = request.bearer_auth(token).send().await.map_err(|e| {
            ConnectorError::Transient(format!(
                "gmail unreachable: {}",
                haste_google_oauth::errors::request_kind(&e)
            ))
        })?;
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        match status {
            200..=299 => Ok(Some(body)),
            404 => Ok(None),
            _ => {
                // the status, and the time Google says to retry after when it names one
                // (a fixed-format timestamp, never text of the answer)
                haste_core::log::warn(
                    "gmail",
                    "http_refused",
                    &[
                        haste_core::log::n("status", usize::from(status)),
                        haste_core::log::id("retry_after", &retry_after(&body)),
                    ],
                );
                Err(classify(status, &body))
            }
        }
    }

    fn parse<T: DeserializeOwned>(body: &str) -> Result<T, ConnectorError> {
        serde_json::from_str(body)
            .map_err(|_| ConnectorError::Other("malformed gmail response".into()))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: Query<'_>,
    ) -> Result<Option<T>, ConnectorError> {
        let request = self.http.get(format!("{}{path}", self.base)).query(query);
        let answer = self.send(request).await;
        if let Err(e) = &answer {
            // which kind of read failed and why, as fixed labels only
            let kind = if path.ends_with("/profile") {
                "profile"
            } else if path.ends_with("/history") {
                "history"
            } else if path.contains("/threads/") {
                "thread"
            } else {
                "list"
            };
            // a thread's id is an opaque provider id, never content; it says whether one thread
            // keeps failing
            let id = path.rsplit('/').next().unwrap_or("");
            let id = if kind == "thread" { id } else { "" };
            haste_core::log::warn(
                "gmail",
                "request_failed",
                &[
                    haste_core::log::l("kind", kind),
                    haste_core::log::l("class", haste_core::connector::transient_label(e)),
                    haste_core::log::id("thread", id),
                ],
            );
        }
        match answer? {
            Some(body) => Self::parse(&body).map(Some),
            None => Ok(None),
        }
    }

    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn profile(&self) -> Result<Profile, ConnectorError> {
        self.get("/gmail/v1/users/me/profile", &[])
            .await?
            .ok_or_else(|| ConnectorError::Other("profile not found".into()))
    }

    /// One page of threads newer than `days` days.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn list_threads(
        &self,
        days: u32,
        page: Option<&str>,
        primary_only: bool,
    ) -> Result<ThreadList, ConnectorError> {
        let tab = if primary_only {
            " category:primary"
        } else {
            ""
        };
        let mut query = vec![
            ("q", format!("in:inbox{tab} newer_than:{days}d")),
            ("maxResults", "100".to_owned()),
        ];
        if let Some(p) = page {
            query.push(("pageToken", p.to_owned()));
        }
        Ok(self
            .get("/gmail/v1/users/me/threads", &query)
            .await?
            .unwrap_or_default())
    }

    /// Full thread, or `None` when it no longer exists.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn get_thread(&self, id: &str) -> Result<Option<ApiThread>, ConnectorError> {
        self.get(
            &format!("/gmail/v1/users/me/threads/{id}"),
            &[("format", "full".to_owned())],
        )
        .await
    }

    /// The ids of the newest messages that match a Gmail search (`messages.list`), at most `max`.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn list_message_ids(
        &self,
        query: &str,
        max: usize,
    ) -> Result<Vec<String>, ConnectorError> {
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(default)]
            messages: Vec<DraftRef>,
            next_page_token: Option<String>,
        }
        let mut ids = Vec::new();
        let mut token: Option<String> = None;
        while ids.len() < max {
            let mut q = vec![("q", query.to_owned()), ("maxResults", "100".to_owned())];
            if let Some(t) = &token {
                q.push(("pageToken", t.clone()));
            }
            let Some(page): Option<Page> = self.get("/gmail/v1/users/me/messages", &q).await?
            else {
                break;
            };
            ids.extend(page.messages.into_iter().map(|m| m.id));
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
        ids.truncate(max);
        Ok(ids)
    }

    /// One message in full (`messages.get`); `None` when it no longer exists.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn get_message(&self, id: &str) -> Result<Option<ApiMessage>, ConnectorError> {
        self.get(
            &format!("/gmail/v1/users/me/messages/{id}"),
            &[("format", "full".to_owned())],
        )
        .await
    }

    /// One attachment's bytes (`messages.attachments.get`), refused above `max` bytes.
    ///
    /// # Errors
    /// `Other` when it is gone or too big; otherwise a classified [`ConnectorError`].
    pub async fn get_attachment(
        &self,
        message_id: &str,
        attachment_id: &str,
        max: usize,
    ) -> Result<Vec<u8>, ConnectorError> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;
        #[derive(Deserialize)]
        struct Part {
            #[serde(default)]
            size: u64,
            data: Option<String>,
        }
        let path = format!("/gmail/v1/users/me/messages/{message_id}/attachments/{attachment_id}");
        let part: Part = self
            .get(&path, &[])
            .await?
            .ok_or_else(|| ConnectorError::Other("attachment not found".into()))?;
        if part.size > max as u64 {
            return Err(ConnectorError::Other("attachment is too big".into()));
        }
        let data = part
            .data
            .ok_or_else(|| ConnectorError::Other("attachment had no content".into()))?;
        URL_SAFE_NO_PAD
            .decode(data.trim_end_matches('='))
            .map_err(|_| ConnectorError::Other("attachment could not be decoded".into()))
    }

    /// Take a thread out of the inbox: `threads.modify` removing the `INBOX` label, nothing else.
    /// Nothing is deleted and the thread stays in All Mail.
    ///
    /// # Errors
    /// `Other` when the token lacks the `gmail.modify` permission (sign in again) or the thread
    /// is gone; otherwise a classified [`ConnectorError`].
    pub async fn archive_thread(&self, id: &str) -> Result<(), ConnectorError> {
        let token = self.tokens.access_token().await?;
        let response = self
            .http
            .post(format!(
                "{}/gmail/v1/users/me/threads/{id}/modify",
                self.base
            ))
            .bearer_auth(token)
            .json(&serde_json::json!({ "removeLabelIds": ["INBOX"] }))
            .send()
            .await
            .map_err(|e| {
                ConnectorError::Transient(format!(
                    "gmail unreachable: {}",
                    haste_google_oauth::errors::request_kind(&e)
                ))
            })?;
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        match status {
            200..=299 => Ok(()),
            // an old token without the modify scope: ask for a fresh sign-in, do not trip anything
            403 if body.contains("insufficient") || body.contains("ACCESS_TOKEN_SCOPE") => {
                Err(ConnectorError::Other(
                    "archiving needs the gmail.modify permission: run `haste connector gmail auth` again".into(),
                ))
            }
            404 => Err(ConnectorError::Other("thread not found".into())),
            _ => Err(classify(status, &body)),
        }
    }

    /// Mark every message of a thread read (remove the UNREAD label) or unread (add it).
    ///
    /// # Errors
    /// `Other` for a missing permission or thread; otherwise a classified [`ConnectorError`].
    pub async fn set_thread_unread(&self, id: &str, unread: bool) -> Result<(), ConnectorError> {
        let token = self.tokens.access_token().await?;
        let body = if unread {
            serde_json::json!({ "addLabelIds": ["UNREAD"] })
        } else {
            serde_json::json!({ "removeLabelIds": ["UNREAD"] })
        };
        let response = self
            .http
            .post(format!(
                "{}/gmail/v1/users/me/threads/{id}/modify",
                self.base
            ))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                ConnectorError::Transient(format!(
                    "gmail unreachable: {}",
                    haste_google_oauth::errors::request_kind(&e)
                ))
            })?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        match status {
            200..=299 => Ok(()),
            403 if text.contains("insufficient") || text.contains("ACCESS_TOKEN_SCOPE") => {
                Err(ConnectorError::Other(
                    "marking read needs the gmail.modify permission: run `haste connector gmail auth` again".into(),
                ))
            }
            404 => Err(ConnectorError::Other("thread not found".into())),
            _ => Err(classify(status, &text)),
        }
    }

    /// Headers only; used to thread a reply.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn get_thread_headers(&self, id: &str) -> Result<Option<ApiThread>, ConnectorError> {
        let mut query = vec![("format", "metadata".to_owned())];
        for h in ["Subject", "Message-ID", "References", "Reply-To", "From"] {
            query.push(("metadataHeaders", h.to_owned()));
        }
        self.get(&format!("/gmail/v1/users/me/threads/{id}"), &query)
            .await
    }

    /// History since `start`; `None` when Gmail no longer has that history (HTTP 404).
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn list_history(
        &self,
        start: &str,
        page: Option<&str>,
    ) -> Result<Option<HistoryList>, ConnectorError> {
        let mut query = vec![
            ("startHistoryId", start.to_owned()),
            ("maxResults", "500".to_owned()),
        ];
        if let Some(p) = page {
            query.push(("pageToken", p.to_owned()));
        }
        self.get("/gmail/v1/users/me/history", &query).await
    }

    /// Send a message (`users.messages.send`): exactly one HTTP request, never retried. The
    /// outcome is classified for the at-most-once rule: a refusal that certainly delivered
    /// nothing is `Other("send refused: …")` or `Transient` (could not connect), a restriction
    /// is `Checkpoint`/`Challenge`, and anything that may have reached Gmail (a 5xx, a timeout,
    /// an unreadable answer) is `Ambiguous`.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn send_message(
        &self,
        raw: &str,
        thread_id: Option<&str>,
    ) -> Result<String, ConnectorError> {
        // Before the request: a token problem means nothing was sent.
        let token = self.tokens.access_token().await?;
        let mut body = serde_json::json!({ "raw": raw });
        if let Some(t) = thread_id {
            body["threadId"] = serde_json::Value::String(t.to_owned());
        }
        let response = self
            .http
            .post(format!("{}/gmail/v1/users/me/messages/send", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                if e.is_connect() {
                    ConnectorError::Transient("gmail unreachable".into())
                } else {
                    ConnectorError::Ambiguous("send outcome unknown".into())
                }
            })?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        match status {
            200..=299 => serde_json::from_str::<DraftCreated>(&text)
                .map(|m| m.id)
                .map_err(|_| ConnectorError::Ambiguous("send answer unreadable".into())),
            400..=499 => Err(match classify(status, &text) {
                e @ (ConnectorError::Checkpoint(_) | ConnectorError::Challenge(_)) => e,
                _ => ConnectorError::Other(format!("send refused: http {status}")),
            }),
            _ => Err(ConnectorError::Ambiguous(format!("http {status}"))),
        }
    }

    /// Delete a provider draft (`users.drafts.delete`). One request, errors returned to be ignored
    /// by the caller: this is cleanup after a successful send and is never retried.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn delete_draft(&self, id: &str) -> Result<(), ConnectorError> {
        let token = self.tokens.access_token().await?;
        let response = self
            .http
            .delete(format!("{}/gmail/v1/users/me/drafts/{id}", self.base))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| {
                ConnectorError::Transient(format!("gmail unreachable: {}", e.without_url()))
            })?;
        match response.status().as_u16() {
            200..=299 | 404 => Ok(()),
            s => Err(ConnectorError::Other(format!("http {s}"))),
        }
    }

    /// The ids of the drafts (`users.drafts.list`), at most `max`.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn list_drafts(&self, max: usize) -> Result<Vec<String>, ConnectorError> {
        let mut ids = Vec::new();
        let mut page: Option<String> = None;
        while ids.len() < max {
            let mut query = vec![("maxResults", "100".to_owned())];
            if let Some(p) = &page {
                query.push(("pageToken", p.clone()));
            }
            let Some(list): Option<DraftList> =
                self.get("/gmail/v1/users/me/drafts", &query).await?
            else {
                break;
            };
            ids.extend(list.drafts.into_iter().map(|d| d.id));
            match list.next_page_token {
                Some(token) => page = Some(token),
                None => break,
            }
        }
        ids.truncate(max);
        Ok(ids)
    }

    /// One draft with its message (`users.drafts.get`); `None` when it no longer exists.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn get_draft(&self, id: &str) -> Result<Option<ApiDraft>, ConnectorError> {
        self.get(
            &format!("/gmail/v1/users/me/drafts/{id}"),
            &[("format", "full".to_owned())],
        )
        .await
    }

    /// Replace the content of a draft (`users.drafts.update`) from a base64url MIME message.
    ///
    /// # Errors
    /// Classified [`ConnectorError`]; a draft that no longer exists is an error too.
    pub async fn update_draft(
        &self,
        id: &str,
        raw: &str,
        thread_id: Option<&str>,
    ) -> Result<DraftCreated, ConnectorError> {
        let mut message = serde_json::json!({ "raw": raw });
        if let Some(t) = thread_id {
            message["threadId"] = serde_json::Value::String(t.to_owned());
        }
        let request = self
            .http
            .put(format!("{}/gmail/v1/users/me/drafts/{id}", self.base))
            .json(&serde_json::json!({ "message": message }));
        match self.send(request).await? {
            Some(body) => Self::parse(&body),
            None => Err(ConnectorError::Other("draft not found".into())),
        }
    }

    /// Create a draft from a base64url MIME message, optionally inside a thread.
    ///
    /// # Errors
    /// Classified [`ConnectorError`].
    pub async fn create_draft(
        &self,
        raw: &str,
        thread_id: Option<&str>,
    ) -> Result<DraftCreated, ConnectorError> {
        let mut message = serde_json::json!({ "raw": raw });
        if let Some(t) = thread_id {
            message["threadId"] = serde_json::Value::String(t.to_owned());
        }
        let request = self
            .http
            .post(format!("{}/gmail/v1/users/me/drafts", self.base))
            .json(&serde_json::json!({ "message": message }));
        match self.send(request).await? {
            Some(body) => Self::parse(&body),
            None => Err(ConnectorError::Other("draft endpoint not found".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::retry_after;

    #[test]
    fn the_retry_after_time_is_read_only_when_it_has_the_exact_shape() {
        assert_eq!(
            retry_after("User-rate limit exceeded.  Retry after 2026-11-17T15:30:00.000Z"),
            "2026-11-17T15:30:00.000Z"
        );
        assert_eq!(retry_after("Retry after tomorrow, ok?"), "");
        assert_eq!(retry_after("no hint ÄÖÜ"), "");
        assert_eq!(retry_after("Retry after ÄÖÜÄÖÜÄÖÜÄÖÜÄÖÜÄÖÜÄÖÜÄÖÜ"), "");
    }
}
