//! `n` on a thread list: start a new message. Pick the channel; for mail, pick the recipients
//! with a fuzzy finder (several are allowed) and go on to the editor; for a chat, pick an
//! existing chat and open it. Pure state; the caller turns the result into screens and requests.

use crate::app::Key;
use crate::editor::fuzzy;

/// Most candidates shown under the input.
pub const VISIBLE: usize = 8;

/// A place a message can be started in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub label: &'static str,
    /// `Source::as_name` of the source.
    pub source: &'static str,
    pub mail: bool,
}

/// Every channel, mail first. A source the daemon has no connector for is left out by the caller.
pub const CHANNELS: [Channel; 6] = [
    Channel {
        label: "Gmail",
        source: "gmail",
        mail: true,
    },
    Channel {
        label: "iCloud mail",
        source: "icloud",
        mail: true,
    },
    Channel {
        label: "WhatsApp",
        source: "whatsapp",
        mail: false,
    },
    Channel {
        label: "Messenger",
        source: "messenger",
        mail: false,
    },
    Channel {
        label: "iMessage",
        source: "imessage",
        mail: false,
    },
    Channel {
        label: "Google Chat",
        source: "googlechat",
        mail: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Which channel.
    Channel,
    /// Mail: who to (type to narrow, Enter adds, Enter on an empty line goes on).
    Recipients,
    /// Chat: which existing chat to open.
    Chat,
}

/// What a key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Open,
    Cancel,
    /// Mail: the editor opens, to these recipients, from this source.
    Compose {
        source: &'static str,
        to: Vec<String>,
    },
    /// Chat: open this existing thread.
    OpenThread {
        thread_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessage {
    pub step: Step,
    pub channels: Vec<Channel>,
    pub channel: usize,
    pub input: String,
    pub selected: usize,
    /// Mail: the recipients picked so far.
    pub chosen: Vec<String>,
    /// Mail: `(shown, address)` of the people mail was exchanged with, most often first.
    pub people: Vec<(String, String)>,
    /// Chat: `(thread id, title)` of the existing chats of the channel.
    pub chats: Vec<(String, String)>,
    /// The people and chats of every channel, filled by the caller when a channel is chosen.
    pub people_of: Vec<(&'static str, Vec<(String, String)>)>,
    pub chats_of: Vec<(&'static str, Vec<(String, String)>)>,
}

impl NewMessage {
    #[must_use]
    pub fn new(
        channels: Vec<Channel>,
        people_of: Vec<(&'static str, Vec<(String, String)>)>,
        chats_of: Vec<(&'static str, Vec<(String, String)>)>,
    ) -> Self {
        Self {
            step: Step::Channel,
            channels,
            channel: 0,
            input: String::new(),
            selected: 0,
            chosen: Vec::new(),
            people: Vec::new(),
            chats: Vec::new(),
            people_of,
            chats_of,
        }
    }

    /// The candidates that match what was typed (recipients, or chats).
    #[must_use]
    pub fn matches(&self) -> Vec<(String, String)> {
        let pool = match self.step {
            Step::Chat => &self.chats,
            _ => &self.people,
        };
        pool.iter()
            .filter(|(shown, key)| {
                !self.chosen.contains(key) && (fuzzy(&self.input, shown) || fuzzy(&self.input, key))
            })
            .cloned()
            .collect()
    }

    fn pool_of(
        of: &[(&'static str, Vec<(String, String)>)],
        source: &str,
    ) -> Vec<(String, String)> {
        of.iter()
            .find(|(s, _)| *s == source)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    /// An address typed in full (`name@host.tld`), taken as it is when nothing in the list fits.
    fn typed_address(&self) -> Option<String> {
        let t = self.input.trim();
        let (local, host) = t.split_once('@')?;
        (!local.is_empty() && host.contains('.') && !t.contains(char::is_whitespace))
            .then(|| t.to_owned())
    }

    pub fn handle(&mut self, key: Key) -> Outcome {
        match self.step {
            Step::Channel => match key {
                Key::Esc => return Outcome::Cancel,
                Key::Down | Key::Char('j') | Key::Tab => {
                    self.channel = (self.channel + 1).min(self.channels.len().saturating_sub(1));
                }
                Key::Up | Key::Char('k') | Key::BackTab => {
                    self.channel = self.channel.saturating_sub(1);
                }
                Key::Enter => {
                    let Some(ch) = self.channels.get(self.channel).cloned() else {
                        return Outcome::Cancel;
                    };
                    self.input.clear();
                    self.selected = 0;
                    if ch.mail {
                        self.people = Self::pool_of(&self.people_of, ch.source);
                        self.step = Step::Recipients;
                    } else {
                        self.chats = Self::pool_of(&self.chats_of, ch.source);
                        self.step = Step::Chat;
                    }
                }
                _ => {}
            },
            Step::Recipients | Step::Chat => {
                let matches = self.matches();
                match key {
                    Key::Esc => return Outcome::Cancel,
                    Key::Down | Key::Tab | Key::Ctrl('n') => {
                        self.selected = (self.selected + 1).min(matches.len().saturating_sub(1));
                    }
                    Key::Up | Key::BackTab | Key::Ctrl('p') => {
                        self.selected = self.selected.saturating_sub(1);
                    }
                    Key::Backspace => {
                        if self.input.pop().is_none() && self.step == Step::Recipients {
                            // nothing typed: take the last recipient back
                            self.chosen.pop();
                        }
                        self.selected = 0;
                    }
                    Key::Char(c) if !c.is_control() => {
                        self.input.push(c);
                        self.selected = 0;
                    }
                    Key::Enter => {
                        let source = self.channels[self.channel].source;
                        if self.step == Step::Chat {
                            if let Some((id, _)) = matches.get(self.selected) {
                                return Outcome::OpenThread {
                                    thread_id: id.clone(),
                                };
                            }
                        } else if self.input.trim().is_empty() && !self.chosen.is_empty() {
                            // nothing typed, someone picked: go on to the editor
                            return Outcome::Compose {
                                source,
                                to: self.chosen.clone(),
                            };
                        } else if let Some((_, address)) = matches.get(self.selected) {
                            self.chosen.push(address.clone());
                            self.input.clear();
                            self.selected = 0;
                        } else if let Some(address) = self.typed_address() {
                            self.chosen.push(address);
                            self.input.clear();
                            self.selected = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
        Outcome::Open
    }
}

/// `Name <a@x.org>` or `a@x.org` -> the bare address, when there is one.
#[must_use]
pub fn bare_address(participant: &str) -> Option<String> {
    let inner = match (participant.rfind('<'), participant.rfind('>')) {
        (Some(a), Some(b)) if a < b => &participant[a + 1..b],
        _ => participant,
    };
    let inner = inner.trim();
    let (local, host) = inner.split_once('@')?;
    (!local.is_empty() && host.contains('.') && !inner.contains(char::is_whitespace))
        .then(|| inner.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_text(m: &mut NewMessage, text: &str) {
        for c in text.chars() {
            m.handle(Key::Char(c));
        }
    }

    fn gmail_picker() -> NewMessage {
        let people = vec![
            ("Ana Kiss <ana@x.org>".to_owned(), "ana@x.org".to_owned()),
            ("bela@y.org".to_owned(), "bela@y.org".to_owned()),
        ];
        NewMessage::new(
            vec![CHANNELS[0].clone(), CHANNELS[2].clone()],
            vec![("gmail", people)],
            vec![("whatsapp", vec![("t9".to_owned(), "Anyuka".to_owned())])],
        )
    }

    #[test]
    fn mail_picks_several_recipients_with_the_fuzzy_finder_then_goes_on() {
        let mut m = gmail_picker();
        assert_eq!(m.handle(Key::Enter), Outcome::Open); // Gmail
        assert_eq!(m.step, Step::Recipients);
        type_text(&mut m, "ak");
        assert_eq!(m.matches().len(), 1, "a subsequence of `ana kiss` fits");
        m.handle(Key::Enter);
        assert_eq!(m.chosen, ["ana@x.org"]);
        // a full address typed by hand is taken as it is
        type_text(&mut m, "new@z.com");
        m.handle(Key::Enter);
        assert_eq!(m.chosen, ["ana@x.org", "new@z.com"]);
        // an empty line goes on, with everyone picked
        assert_eq!(
            m.handle(Key::Enter),
            Outcome::Compose {
                source: "gmail",
                to: vec!["ana@x.org".into(), "new@z.com".into()]
            }
        );
    }

    #[test]
    fn a_chat_channel_opens_an_existing_chat() {
        let mut m = gmail_picker();
        m.handle(Key::Down); // WhatsApp
        m.handle(Key::Enter);
        assert_eq!(m.step, Step::Chat);
        type_text(&mut m, "any");
        assert_eq!(
            m.handle(Key::Enter),
            Outcome::OpenThread {
                thread_id: "t9".into()
            }
        );
    }

    #[test]
    fn nothing_goes_on_without_a_recipient_and_escape_cancels() {
        let mut m = gmail_picker();
        m.handle(Key::Enter);
        assert_eq!(m.handle(Key::Enter), Outcome::Open);
        assert_eq!(m.handle(Key::Esc), Outcome::Cancel);
    }

    #[test]
    fn display_names_are_cut_down_to_the_address() {
        assert_eq!(
            bare_address("Ana Kiss <Ana@X.org>").as_deref(),
            Some("ana@x.org")
        );
        assert_eq!(bare_address("Anyuka"), None);
        assert_eq!(bare_address("@a:beeper.com"), None);
    }
}
