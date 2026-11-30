//! What the copy keys (`c` then `c`, `b`, `l` or `a`) put on the clipboard or hand to the agent.

use haste_core::model::{Message, Thread};
use haste_proto::ThreadView;

/// The longest text handed to the agent; the newest messages are kept.
pub const MAX_AGENT_CHARS: usize = 20_000;

/// What to copy from a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyWhat {
    /// `cc`: the sender and the subject.
    SenderAndSubject,
    /// `cb`: every message, as markdown.
    AllMessages,
    /// `cl`: the last message only.
    LastMessage,
}

/// `Ana Kiss <ana@x.org> — Re: lunch (gmail)`.
#[must_use]
pub fn sender_line(view: &ThreadView) -> String {
    let who = view
        .sender
        .clone()
        .or_else(|| view.thread.participants.first().cloned())
        .unwrap_or_else(|| "(unknown sender)".into());
    format!(
        "{who} — {} ({})",
        view.thread.subject,
        view.thread.source.as_name()
    )
}

fn stamp(secs: i64, tz_offset: i64) -> String {
    let (y, m, d, h, mi) = haste_core::time::to_civil(secs + tz_offset);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}")
}

fn author(message: &Message) -> String {
    if message.is_own {
        "me".into()
    } else {
        message
            .sender_identifier
            .clone()
            .unwrap_or_else(|| "(unknown)".into())
    }
}

fn heading(thread: &Thread) -> String {
    format!(
        "# {}\n\n{} · {}\n",
        thread.subject,
        thread.source.as_name(),
        thread.participants.join(", ")
    )
}

fn message_block(message: &Message, tz_offset: i64) -> String {
    format!(
        "### {} · {}\n\n{}\n",
        author(message),
        stamp(message.sent_at, tz_offset),
        crate::chat::displayed_text(&message.body_text)
    )
}

/// The text for `what`; `None` when the thread has no message to copy.
#[must_use]
pub fn text_for(
    what: CopyWhat,
    view: &ThreadView,
    messages: &[Message],
    tz_offset: i64,
) -> Option<String> {
    match what {
        CopyWhat::SenderAndSubject => Some(sender_line(view)),
        CopyWhat::LastMessage => messages
            .last()
            .map(|m| format!("{}\n{}", heading(&view.thread), message_block(m, tz_offset))),
        CopyWhat::AllMessages => {
            if messages.is_empty() {
                return None;
            }
            let blocks: Vec<String> = messages
                .iter()
                .map(|m| message_block(m, tz_offset))
                .collect();
            Some(format!(
                "{}\n{}",
                heading(&view.thread),
                blocks.join("\n---\n\n")
            ))
        }
    }
}

/// What the agent is given: where the thread is, then the messages (the newest ones when the
/// whole thread is too long).
#[must_use]
pub fn for_agent(view: &ThreadView, messages: &[Message], tz_offset: i64) -> String {
    let mut body = text_for(CopyWhat::AllMessages, view, messages, tz_offset).unwrap_or_default();
    let total = body.chars().count();
    if total > MAX_AGENT_CHARS {
        let keep: String = body.chars().skip(total - MAX_AGENT_CHARS).collect();
        body = format!("(older text left out)\n…{keep}");
    }
    format!(
        "About this thread (haste thread id {}, `haste thread show {}`):\n\n{body}\n",
        view.thread.id, view.thread.id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use haste_core::model::Source;

    fn view() -> ThreadView {
        ThreadView {
            thread: Thread {
                id: "t1".into(),
                source: Source::Gmail,
                external_id: "e".into(),
                subject: "Re: lunch".into(),
                participants: vec!["ana@x.org".into()],
                last_activity_at: 0,
                version: 1,
            },
            triage: haste_core::model::Triage::new("t1", haste_core::model::ObjectKind::Thread),
            tags: vec![],
            last: None,
            unread: false,
            replied: false,
            sender_known: true,
            sender: Some("Ana Kiss <ana@x.org>".into()),
        }
    }

    fn message(id: &str, text: &str, own: bool, at: i64) -> Message {
        Message {
            id: id.into(),
            thread_id: "t1".into(),
            source: Source::Gmail,
            external_id: id.into(),
            sender_person_id: None,
            sender_identifier: Some("ana@x.org".into()),
            body_text: text.into(),
            sent_at: at,
            is_own: own,
        }
    }

    #[test]
    fn the_sender_line_names_who_what_and_where() {
        assert_eq!(
            sender_line(&view()),
            "Ana Kiss <ana@x.org> — Re: lunch (gmail)"
        );
    }

    #[test]
    fn all_messages_become_markdown_and_the_last_one_alone_too() {
        let messages = [
            message("m1", "Friday?", false, 1_700_000_000),
            message("m2", "Yes, noon.", true, 1_700_003_600),
        ];
        let all = text_for(CopyWhat::AllMessages, &view(), &messages, 0).unwrap();
        assert!(all.starts_with("# Re: lunch\n"), "{all}");
        assert!(all.contains("### ana@x.org · 2023-11-14 22:13"), "{all}");
        assert!(all.contains("### me · 2023-11-14 23:13"), "{all}");
        assert!(all.contains("Friday?") && all.contains("Yes, noon."));
        let last = text_for(CopyWhat::LastMessage, &view(), &messages, 0).unwrap();
        assert!(last.contains("Yes, noon.") && !last.contains("Friday?"));
        assert!(text_for(CopyWhat::AllMessages, &view(), &[], 0).is_none());
    }

    #[test]
    fn the_agent_gets_the_thread_id_and_a_bounded_text() {
        let long = "x".repeat(MAX_AGENT_CHARS * 2);
        let messages = [message("m1", &long, false, 0)];
        let text = for_agent(&view(), &messages, 0);
        assert!(text.contains("haste thread show t1"));
        assert!(text.chars().count() < MAX_AGENT_CHARS + 400);
    }
}
