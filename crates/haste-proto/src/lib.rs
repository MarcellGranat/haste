//! Wire protocol between the daemon and its thin clients (TUI, CLI).
//!
//! Frames are a 4-byte big-endian length followed by a UTF-8 JSON body.

use std::io::{self, Read, Write};

use haste_core::herdr::{AgentStatusRecord, MachineState};
use haste_core::model::{Event as CalendarEvent, Message, Reminder, Thread, Triage};
use haste_core::policy::PrincipalKind;
use haste_core::proposal::{Payload, Proposal, ProposalState};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 12;
/// Largest frame either side accepts.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    pub token: String,
    pub body: RequestBody,
}

impl Request {
    #[must_use]
    pub fn new(token: &str, body: RequestBody) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            token: token.to_owned(),
            body,
        }
    }
}

/// What a back-reference points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Thread,
    Reminder,
    Event,
}

impl RefKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Thread => "thread",
            Self::Reminder => "reminder",
            Self::Event => "event",
        }
    }
}

/// Where an AI suggestion stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiState {
    /// Stored and current.
    Ready,
    /// A job is queued or waiting for the machine to be free.
    Pending,
    /// None: the sender is not approved, the model had nothing, or it refused.
    None,
    /// The AI helpers are off or the local model cannot run.
    Unavailable,
}

/// A memory as the TUI may see it: no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMemoryView {
    pub id: String,
    pub title: String,
}

/// A back-reference request. There is deliberately no text field, and unknown fields are a
/// decode error, so a title or subject cannot ride along.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteReferenceArgs {
    pub kind: RefKind,
    pub id: String,
    /// Human-supplied topic label; its slug names the note.
    pub topic: String,
    /// A known workspace label: the note goes under `projects/<project>/tasks/`.
    #[serde(default)]
    pub project: Option<String>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Threads,
    Proposals,
    Notices,
}

// Requests live for one round trip, so the size gap between `Propose` and the small variants
// costs nothing; boxing the payload would only churn every call site.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RequestBody {
    ThreadList {
        sources: Vec<String>,
        include_archived: bool,
        include_snoozed: bool,
    },
    ThreadShow {
        thread_id: String,
    },
    /// Create a proposal (draft, archive, snooze or reminder) for human review.
    Propose {
        payload: Payload,
        thread_id: Option<String>,
        idempotency_key: String,
        /// Where the agent runs in herdr. Routing hints only; never identity.
        #[serde(default)]
        hints: Option<Hints>,
    },
    NoteAppend {
        path: String,
        text: String,
        idempotency_key: String,
    },
    /// Append a dated entry to the note of a Person record (`people/<slug>.md`). The daemon
    /// composes the file: front matter once, then the entry.
    NotePerson {
        person_id: String,
        text: String,
        idempotency_key: String,
    },
    /// Record an identifier-only back-reference (`- haste:<kind>/<id>`). No free text.
    NoteReference(NoteReferenceArgs),
    ProposalStatus {
        proposal_id: String,
    },
    ProposalList {
        states: Vec<ProposalState>,
    },
    Approve {
        proposal_id: String,
        acknowledge_stale: bool,
    },
    Reject {
        proposal_id: String,
        reason: Option<String>,
    },
    /// Human-only; never exposed by the agent CLI. `recipients_digest` is the digest of the
    /// recipients the human saw in the preview; the daemon refuses with `recipients_changed` if
    /// its own resolution differs.
    Send {
        proposal_id: String,
        acknowledge_stale: bool,
        recipients_digest: String,
    },
    /// Human-only: send an approved draft at this unix second, or (`None`) take the time off.
    ScheduleSend {
        proposal_id: String,
        #[serde(default)]
        at: Option<i64>,
    },
    /// Human-only: the drafts that have a send time.
    ScheduledList,
    /// Human-only, read-only: who a send would go to, before anything is sent.
    SendPreview {
        proposal_id: String,
    },
    RegisterPrincipal {
        principal_id: String,
        kind: PrincipalKind,
        allowed_actions: Vec<String>,
    },
    RevokeToken {
        principal_id: String,
    },
    AuditRecent {
        limit: u32,
    },
    /// Human-only: list connectors and whether their kill switch is engaged.
    ConnectorStatus,
    /// The ids of the threads whose subject or any stored message contains this text (capitals
    /// do not matter for plain letters), archived ones included, newest first. Local only.
    ThreadSearch {
        query: String,
    },
    /// Human-only: read a running connector's provider now instead of at the next poll.
    ConnectorRefresh {
        source: String,
    },
    /// Human-only: disengage a connector's kill switch (the stored cursor is kept).
    ConnectorRelease {
        source: String,
    },
    /// Human-only: engage a connector's kill switch.
    /// Human-only: forget the local copy of a mail source (Gmail or iCloud) and read its inbox
    /// again from the start. Nothing changes at the provider.
    ConnectorResync {
        source: String,
    },
    ConnectorEngage {
        source: String,
    },
    /// Human-only: react to a stored chat message with an emoji (sent through the chat network,
    /// once, never retried).
    ReactionAdd {
        message_id: String,
        key: String,
    },
    /// Human-only: fetch one attachment of a stored message from its provider and write it to
    /// `dir` (an absolute folder), or, with no `dir`, to the daemon's private preview folder.
    AttachmentSave {
        message_id: String,
        /// Which attachment line of the message (0 is the first).
        index: usize,
        #[serde(default)]
        dir: Option<String>,
    },
    /// Human-only: record that a connector was (re)authorized out of band, for the audit log.
    ConnectorAuthorized {
        source: String,
    },
    /// Human-only: add a project tag (a known workspace label) to a thread.
    TagAdd {
        thread_id: String,
        tag: String,
    },
    /// Human-only: remove a project tag from a thread.
    TagRemove {
        thread_id: String,
        tag: String,
    },
    /// Human-only: every known project tag.
    TagList,
    /// Agent status by machine, narrowed to what the caller may see.
    AgentList,
    /// Human-only: ask for a fresh sync of the thread's source (the daemon rate-limits it).
    ThreadRefresh {
        thread_id: String,
        /// The human pressed `o` with nothing older stored: read further back, now, with no date
        /// limit (older clients leave it out).
        #[serde(default)]
        older: bool,
    },
    /// Human-only: the stored AI suggestions (draft reply, TODO) for a thread. Enqueues the jobs
    /// that are missing when the sender is an approved one.
    AiSuggestionGet {
        thread_id: String,
    },
    /// Human-only: rewrite the draft in the given mode, now (no queue wait for the gate, no cache).
    AiRewrite {
        thread_id: String,
        draft: String,
        mode: haste_core::ai::RewriteMode,
        /// The human's own instruction for the `custom` mode.
        #[serde(default)]
        instruction: Option<String>,
    },
    /// Human-only: ids and titles of the memories that apply to a thread (never their text).
    AiMemoriesList {
        thread_id: String,
    },
    /// Human-only: create a reminder now (no approval: the human typed it).
    ReminderNew {
        title: String,
        #[serde(default)]
        due: Option<i64>,
        #[serde(default)]
        notes: Option<String>,
        /// Repeats every so often.
        #[serde(default)]
        repeat: Option<haste_core::model::RepeatRule>,
        /// Project tags (known workspace labels) the reminder gets.
        #[serde(default)]
        tags: Vec<String>,
        /// The mail or chat thread it is about (stored as an `about` link).
        #[serde(default)]
        thread_id: Option<String>,
        /// How long it takes on the calendar (here only), when not the default.
        #[serde(default)]
        minutes: Option<u32>,
        /// How important it is (here only), when not the middle one.
        #[serde(default)]
        priority: Option<TaskPriority>,
        /// Minutes before it is due to remind early (set in Reminders as an alert).
        #[serde(default)]
        early: Option<u32>,
    },
    /// Human-only: set a reminder's title and due date and append to its notes.
    ReminderEdit {
        reminder_id: String,
        title: String,
        #[serde(default)]
        due: Option<i64>,
        #[serde(default)]
        append_notes: Option<String>,
        /// With `set_repeat`: the new repeat rule (`None` stops it repeating).
        #[serde(default)]
        repeat: Option<haste_core::model::RepeatRule>,
        #[serde(default)]
        set_repeat: bool,
    },
    /// Mirrored reminders the caller may see (titles included; never exposed in audit).
    RemindersList {
        include_completed: bool,
    },
    /// Human-only: add a project tag (a known workspace label) to a reminder.
    ReminderTagAdd {
        reminder_id: String,
        tag: String,
    },
    /// Human-only: remove a project tag from a reminder.
    ReminderTagRemove {
        reminder_id: String,
        tag: String,
    },
    /// Human-only: counts and permission state of the Reminders connector (no titles).
    RemindersStatus,
    /// Human-only: ask macOS for Reminders access from the daemon's own identity (the system
    /// dialog appears on the Mac's screen and names the daemon, so the grant is the daemon's).
    RemindersAuth,
    /// Human-only: read a note under the notes folder (same containment and hidden-path rules).
    NoteShow {
        path: String,
    },
    /// Human-only: the `note.append` audit rows (path, outcome, bytes or reason; never text).
    NoteLog {
        #[serde(default)]
        since: Option<i64>,
    },
    /// Human-only: set how a principal's note appends are decided (`auto` or `approval`).
    NoteMode {
        principal_id: String,
        mode: haste_core::policy::NoteMode,
    },
    /// Calendar events the caller may see, from `from` (unix seconds) on, soonest first.
    EventsList {
        from: i64,
    },
    /// Human-only: add a project tag (a known workspace label) to a calendar event.
    EventTagAdd {
        event_id: String,
        tag: String,
    },
    /// Human-only: remove a project tag from a calendar event.
    EventTagRemove {
        event_id: String,
        tag: String,
    },
    /// Human-only: change the triage state of a thread directly (archive, set aside, priority,
    /// snooze). Only local state changes; nothing is written to a mailbox or chat network, and
    /// thread content is never touched. `None` leaves a field alone.
    TriageSet {
        thread_id: String,
        #[serde(default)]
        priority: Option<i32>,
        #[serde(default)]
        set_aside: Option<bool>,
        /// `Some(None)` clears the snooze, `Some(Some(t))` snoozes until unix second `t`.
        #[serde(default)]
        snoozed_until: Option<Option<i64>>,
        #[serde(default)]
        archived: Option<bool>,
    },
    /// Human-only: the patterns of the local mute list (`.haste_ignore`), and any bad lines.
    IgnoreList,
    /// Human-only: add the sender of a thread to the mute list (local only: nothing changes in
    /// any mailbox or chat app). The daemon picks the sender and never mutes the human.
    IgnoreMute {
        thread_id: String,
    },
    /// Human-only: mark a mail thread read or unread here and, for Gmail, at the provider.
    ReadSet {
        thread_id: String,
        read: bool,
    },
    /// Human-only: delete the stored mail of the muted sender of this thread (here only; the
    /// mailbox is untouched). The sender stays muted.
    MutedDelete {
        thread_id: String,
    },
    /// Human-only: delete the stored copy of one thread (here only; the mailbox or chat app is
    /// untouched, and a later message in it is stored again).
    ThreadDelete {
        thread_id: String,
    },
    /// Human-only: set a task aside (here only) or snooze it (`until` is the new due time,
    /// written to Reminders); no flag and no time brings an aside task back.
    ReminderLater {
        reminder_id: String,
        set_aside: bool,
        #[serde(default)]
        until: Option<i64>,
    },
    /// Human-only: add an event that lives here only (calendar `local`); nothing is sent to
    /// Google. Times are unix seconds.
    EventCreateLocal {
        title: String,
        start: i64,
        end: i64,
    },
    /// Human-only: delete an event that lives here only (calendar `local`). A Google event is
    /// refused.
    EventDeleteLocal {
        event_id: String,
    },
    /// Human-only: how long a task takes on the calendar (30 minutes, 1, 2, 3 or 4 hours),
    /// here only.
    ReminderDuration {
        reminder_id: String,
        minutes: u32,
    },
    /// Human-only: the early reminder of a task, in minutes before it is due (`None` removes
    /// it). Written to Reminders as an alert.
    ReminderEarly {
        reminder_id: String,
        #[serde(default)]
        minutes: Option<u32>,
    },
    /// Human-only: how important a task is (low, middle, high, urgent), here only.
    ReminderPriority {
        reminder_id: String,
        priority: TaskPriority,
    },
    /// Human-only: move or resize a calendar event here only (`None` puts it back as Google
    /// has it). Nothing is sent to Google.
    EventShift {
        event_id: String,
        #[serde(default)]
        times: Option<(i64, i64)>,
    },
    /// Human-only: the local sender rule files (mute, priority, allowed).
    SenderRules,
    /// Human-only: add or remove the thread's sender (or its whole domain) in a rule file.
    RuleChange {
        thread_id: String,
        rule: RuleKind,
        add: bool,
        /// The whole domain (`@example.com`) instead of this one address.
        #[serde(default)]
        domain: bool,
    },
    /// Human-only: the preset inbox filters from `filters.json` (or the built-in default).
    FilterList,
    /// Human-only: run an approved reminder proposal (`approved -> executing -> sent`).
    Execute {
        proposal_id: String,
        acknowledge_stale: bool,
    },
    /// Human-only: settle a proposal left `executing`: `done` when the effect is visible in
    /// Reminders, otherwise it returns to `approved`.
    ResolveExecuting {
        proposal_id: String,
        done: bool,
    },
    Subscribe {
        topics: Vec<Topic>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedVersion,
    Unauthenticated,
    Unauthorized,
    Denied,
    NotFound,
    Validation,
    IllegalTransition,
    StaleNeedsAcknowledgement,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

/// Hints from the agent's herdr environment: `HASTE_MACHINE` and `HERDR_PANE_ID`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hints {
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub pane: Option<String>,
}

/// Which local sender rule file a change applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// `.haste_ignore`: muted senders.
    Mute,
    /// `priority_senders`: their mail is priority unless set otherwise.
    Priority,
    /// `allowed_senders`: senders let through although never read.
    Allowed,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadView {
    pub thread: Thread,
    pub triage: Triage,
    /// Project tags (herdr workspace labels).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Newest message of the thread, for the list preview.
    #[serde(default)]
    pub last: Option<LastMessage>,
    /// Mail not read yet (here or at the provider).
    #[serde(default)]
    pub unread: bool,
    /// The human wrote the newest message.
    #[serde(default)]
    pub replied: bool,
    /// Mail: the sender has had mail read or answered before. Chats are always known.
    #[serde(default = "yes")]
    pub sender_known: bool,
    /// Mail: the newest sender who is not the human (what the sender rules are matched on).
    #[serde(default)]
    pub sender: Option<String>,
}

/// Sender and the first words of a thread's newest message (a list preview, never the full text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastMessage {
    pub sender: Option<String>,
    pub snippet: String,
    /// Some message of the thread has a file attached.
    #[serde(default)]
    pub has_attachment: bool,
}

/// One herdr machine as the daemon sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineView {
    pub machine: String,
    pub state: MachineState,
    pub agents: Vec<AgentStatusRecord>,
}

/// A preset inbox filter. A thread matches when every present key matches; within one key any
/// value may match.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FilterView {
    pub name: String,
    /// Case-insensitive substrings of a participant address.
    #[serde(default)]
    pub sender: Vec<String>,
    /// Case-insensitive substrings of the subject.
    #[serde(default)]
    pub subject: Vec<String>,
    /// Source names (`gmail`, `whatsapp`, ...).
    #[serde(default)]
    pub source: Vec<String>,
    /// Lowest priority shown.
    #[serde(default)]
    pub min_priority: Option<i32>,
}

/// A reminder with its project tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderView {
    pub reminder: Reminder,
    #[serde(default)]
    pub tags: Vec<String>,
    /// How it repeats, when it does.
    #[serde(default)]
    pub repeat: Option<haste_core::model::RepeatRule>,
    /// How long it takes on the calendar, in minutes.
    #[serde(default = "default_task_minutes")]
    pub minutes: u32,
    /// How important it is (here only).
    #[serde(default)]
    pub priority: TaskPriority,
    /// Minutes before it is due of its early reminder, when it has one.
    #[serde(default)]
    pub early: Option<u32>,
    /// Set aside here only: it waits on the Later tab.
    #[serde(default)]
    pub set_aside: bool,
    /// Snoozed here only: `reminder.due_at` is the snooze time, not the one Reminders has.
    #[serde(default)]
    pub snoozed: bool,
}

/// The longest early reminder: a week, in minutes.
pub const MAX_EARLY_MINUTES: u32 = 7 * 24 * 60;

pub use haste_core::model::TaskPriority;

/// How long a task takes on the calendar until it is set.
pub const DEFAULT_TASK_MINUTES: u32 = 30;
/// The lengths Up and Down step through for a task, in minutes.
pub const TASK_MINUTES: [u32; 6] = [10, 30, 60, 120, 180, 240];
/// The shortest and the longest a task may take, in minutes.
pub const MIN_TASK_MINUTES: u32 = 5;
pub const MAX_TASK_MINUTES: u32 = 240;

/// The next longer (`up`) or shorter task length after `current`, within the allowed range.
#[must_use]
pub fn next_task_minutes(current: u32, up: bool) -> u32 {
    if up {
        TASK_MINUTES
            .iter()
            .copied()
            .find(|m| *m > current)
            .unwrap_or(MAX_TASK_MINUTES)
    } else {
        TASK_MINUTES
            .iter()
            .rev()
            .copied()
            .find(|m| *m < current)
            .unwrap_or(TASK_MINUTES[0])
    }
}

/// Is this a length a task may have: 5 to 240 minutes, in steps of 5.
#[must_use]
pub fn valid_task_minutes(minutes: u32) -> bool {
    (MIN_TASK_MINUTES..=MAX_TASK_MINUTES).contains(&minutes) && minutes.is_multiple_of(5)
}

fn default_task_minutes() -> u32 {
    DEFAULT_TASK_MINUTES
}

/// A file attached to a send, as the confirmation shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub name: String,
    pub bytes: usize,
}

/// What a send would do. Shown for confirmation; nothing has happened yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPreviewView {
    pub source: String,
    /// Every resolved recipient (one in v1).
    pub recipients: Vec<String>,
    pub subject: String,
    pub body_bytes: usize,
    /// Files that go out with it (names and sizes; only the human can attach).
    #[serde(default)]
    pub attachments: Vec<AttachmentInfo>,
    pub stale: bool,
    /// Sends left this hour.
    pub sends_remaining: u32,
    /// Send this back with the confirmation.
    pub recipients_digest: String,
}

/// One `note.append` audit row. There is no text: the audit never holds any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteLogRow {
    pub ts: i64,
    pub principal: String,
    /// `written`, `denied` or `io_error`.
    pub outcome: String,
    pub path: Option<String>,
    /// `bytes=<n>` for a write, a reason code for a refusal.
    pub detail: Option<String>,
}

/// A calendar event with its project tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventView {
    pub event: CalendarEvent,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Moved or resized here: `event` carries the local times, Google keeps its own.
    #[serde(default)]
    pub shifted: bool,
    /// The name of the event's calendar, empty when it is not known (yet).
    #[serde(default)]
    pub calendar_name: String,
}

/// Counts and permission state only: no titles, notes or list names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemindersStatusView {
    pub registered: bool,
    pub engaged: bool,
    /// `granted`, `denied`, `not_determined`, `restricted`, or `unknown` when it cannot be read.
    pub permission: String,
    pub total: u64,
    pub open: u64,
    pub missing: u64,
    /// Proposals left `executing` that need a human check.
    pub needs_check: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorView {
    pub source: String,
    pub engaged: bool,
    /// A connector implementation is currently loaded in the daemon.
    pub registered: bool,
    /// When its last read of the provider succeeded (unix seconds); nothing until the first one
    /// since the daemon started.
    #[serde(default)]
    pub last_synced: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    ThreadChanged {
        thread_id: String,
    },
    ProposalChanged {
        proposal_id: String,
        state: ProposalState,
    },
    Notice {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditLine {
    pub seq: u64,
    pub ts: i64,
    pub principal: String,
    pub action: String,
    pub outcome: String,
    pub object: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// The AI suggestions for a thread; each part has its own state.
    AiSuggestion {
        draft_state: AiState,
        #[serde(default)]
        draft: Option<String>,
        todo_state: AiState,
        #[serde(default)]
        todo: Option<haste_core::ai::TodoSuggestion>,
    },
    /// The result of a rewrite: `text` is set when the outcome is `ok`.
    AiRewritten {
        outcome: haste_core::ai::AiOutcome,
        #[serde(default)]
        text: Option<String>,
    },
    /// The memories that apply to a thread.
    AiMemories {
        memories: Vec<AiMemoryView>,
    },
    /// An attachment was written: where, under what name, and how big.
    AttachmentSaved {
        path: String,
        name: String,
        bytes: usize,
    },
    /// The ids of the threads a search found.
    ThreadIds {
        ids: Vec<String>,
    },
    Threads {
        threads: Vec<ThreadView>,
    },
    Thread {
        view: ThreadView,
        messages: Vec<Message>,
        /// The account's own address (mail), so the reader can tell which messages are yours.
        #[serde(default)]
        own: Option<String>,
    },
    /// Result of a pending outcome: the proposal was created (or returned again).
    Proposal {
        proposal: Proposal,
    },
    /// The drafts with a send time: proposal id and unix second.
    Scheduled {
        items: Vec<(String, i64)>,
    },
    Proposals {
        proposals: Vec<Proposal>,
    },
    Registered {
        principal_id: String,
        token: String,
    },
    Appended {
        path: String,
        bytes: u64,
    },
    Audit {
        records: Vec<AuditLine>,
    },
    Connectors {
        connectors: Vec<ConnectorView>,
    },
    Tags {
        tags: Vec<String>,
    },
    Ignore {
        patterns: Vec<String>,
        /// Line numbers and reasons only, never the patterns.
        #[serde(default)]
        errors: Vec<String>,
    },
    Muted {
        pattern: String,
    },
    /// Mail messages deleted from the local store.
    Deleted {
        messages: usize,
    },
    /// The patterns of the three sender rule files, and bad lines in them (numbers only).
    Rules {
        mute: Vec<String>,
        priority: Vec<String>,
        allowed: Vec<String>,
        errors: Vec<String>,
    },
    Filters {
        filters: Vec<FilterView>,
        /// Set when `filters.json` was rejected (names the filter and key; no thread data). The
        /// previous valid set stays active in the client.
        #[serde(default)]
        error: Option<String>,
    },
    Reminders {
        reminders: Vec<ReminderView>,
    },
    Note {
        path: String,
        text: String,
    },
    SendPreview {
        preview: SendPreviewView,
    },
    NoteLog {
        rows: Vec<NoteLogRow>,
    },
    Events {
        events: Vec<EventView>,
    },
    RemindersStatus {
        status: RemindersStatusView,
    },
    /// The Reminders permission after the request: `granted`, `denied`, `not_determined`, ...
    RemindersAccess {
        status: String,
    },
    Agents {
        machines: Vec<MachineView>,
    },
    Subscribed,
    Done,
    Event {
        event: Event,
    },
    Error {
        error: ErrorBody,
    },
}

impl Response {
    #[must_use]
    pub fn error(code: ErrorCode, message: &str) -> Self {
        Self::Error {
            error: ErrorBody {
                code,
                message: message.to_owned(),
            },
        }
    }
}

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    TooLarge(usize),
    Json(serde_json::Error),
}

impl From<io::Error> for FrameError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Encode a value into one frame.
///
/// # Errors
/// Fails if serialization fails or the body exceeds [`MAX_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(value).map_err(FrameError::Json)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(body.len()))?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Validate a frame header and return the announced body length.
///
/// # Errors
/// [`FrameError::TooLarge`] when the length exceeds [`MAX_FRAME_BYTES`].
pub fn parse_header(header: [u8; 4]) -> Result<usize, FrameError> {
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }
    Ok(len)
}

/// Blocking write of one frame.
///
/// # Errors
/// See [`encode_frame`]; also I/O errors.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), FrameError> {
    writer.write_all(&encode_frame(value)?)?;
    writer.flush()?;
    Ok(())
}

/// Blocking read of one frame.
///
/// # Errors
/// I/O errors, oversized frames, or invalid JSON.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T, FrameError> {
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header)?;
    let len = parse_header(header)?;
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(FrameError::Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_request_has_no_text_field_and_unknown_fields_fail_to_decode() {
        let ok = r#"{"type":"note_reference","kind":"thread","id":"T1","topic":"Billing","idempotency_key":"k"}"#;
        let parsed: RequestBody = serde_json::from_str(ok).unwrap();
        assert!(
            matches!(parsed, RequestBody::NoteReference(a) if a.kind == RefKind::Thread && a.project.is_none())
        );
        for extra in ["text", "subject", "title", "body"] {
            let bad = format!(
                r#"{{"type":"note_reference","kind":"thread","id":"T1","topic":"B","idempotency_key":"k","{extra}":"smuggled"}}"#
            );
            assert!(
                serde_json::from_str::<RequestBody>(&bad).is_err(),
                "{extra}"
            );
        }
        let unknown_kind = r#"{"type":"note_reference","kind":"message","id":"T1","topic":"B","idempotency_key":"k"}"#;
        assert!(serde_json::from_str::<RequestBody>(unknown_kind).is_err());
    }

    #[test]
    fn frame_round_trip() {
        let req = Request::new(
            "tok",
            RequestBody::ProposalStatus {
                proposal_id: "p1".into(),
            },
        );
        let bytes = encode_frame(&req).unwrap();
        let back: Request = read_frame(&mut bytes.as_slice()).unwrap();
        assert_eq!(req, back);
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let header = u32::try_from(MAX_FRAME_BYTES + 1).unwrap().to_be_bytes();
        assert!(matches!(parse_header(header), Err(FrameError::TooLarge(_))));
        let mut data = header.to_vec();
        data.extend_from_slice(b"{}");
        let r: Result<Request, _> = read_frame(&mut data.as_slice());
        assert!(matches!(r, Err(FrameError::TooLarge(_))));
    }

    #[test]
    fn connector_admin_requests_round_trip() {
        for body in [
            RequestBody::ConnectorStatus,
            RequestBody::ConnectorRelease {
                source: "gmail".into(),
            },
            RequestBody::ConnectorEngage {
                source: "gmail".into(),
            },
            RequestBody::ConnectorAuthorized {
                source: "gmail".into(),
            },
        ] {
            let req = Request::new("t", body);
            let back: Request = read_frame(&mut encode_frame(&req).unwrap().as_slice()).unwrap();
            assert_eq!(req, back);
        }
        let resp = Response::Connectors {
            connectors: vec![ConnectorView {
                source: "gmail".into(),
                engaged: true,
                registered: true,
                last_synced: Some(1_700_000_000),
            }],
        };
        let back: Response = read_frame(&mut encode_frame(&resp).unwrap().as_slice()).unwrap();
        assert_eq!(resp, back);
    }

    #[test]
    fn herdr_requests_and_hints_round_trip_and_old_clients_still_parse() {
        for body in [
            RequestBody::TagAdd {
                thread_id: "t".into(),
                tag: "haste".into(),
            },
            RequestBody::TagRemove {
                thread_id: "t".into(),
                tag: "haste".into(),
            },
            RequestBody::TagList,
            RequestBody::AgentList,
            RequestBody::Propose {
                payload: Payload::Archive,
                thread_id: Some("t".into()),
                idempotency_key: "k".into(),
                hints: Some(Hints {
                    machine: Some("m1".into()),
                    pane: Some("w1:p1".into()),
                }),
            },
        ] {
            let req = Request::new("t", body);
            let back: Request = read_frame(&mut encode_frame(&req).unwrap().as_slice()).unwrap();
            assert_eq!(req, back);
        }
        // a Propose without `hints` (an older client) still parses
        let json = r#"{"version":1,"token":"t","body":{"type":"propose","payload":{"kind":"archive"},"thread_id":null,"idempotency_key":"k"}}"#;
        let req: Request = serde_json::from_str(json).unwrap();
        assert!(matches!(req.body, RequestBody::Propose { hints: None, .. }));
    }

    #[test]
    fn ai_requests_and_responses_round_trip() {
        use haste_core::ai::{AiOutcome, RewriteMode};
        for body in [
            RequestBody::AiSuggestionGet {
                thread_id: "t".into(),
            },
            RequestBody::AiRewrite {
                thread_id: "t".into(),
                draft: "hi".into(),
                mode: RewriteMode::Formal,
                instruction: None,
            },
            RequestBody::AiMemoriesList {
                thread_id: "t".into(),
            },
        ] {
            let req = Request::new("tok", body);
            let back: Request = read_frame(&mut encode_frame(&req).unwrap().as_slice()).unwrap();
            assert_eq!(req, back);
        }
        let resp = Response::AiRewritten {
            outcome: AiOutcome::Ok,
            text: Some("Dear".into()),
        };
        let back: Response = read_frame(&mut encode_frame(&resp).unwrap().as_slice()).unwrap();
        assert_eq!(resp, back);
        assert_eq!(PROTOCOL_VERSION, 12);
    }

    #[test]
    fn unknown_version_survives_decoding_so_daemon_can_reject_it() {
        let json =
            r#"{"version":99,"token":"t","body":{"type":"subscribe","topics":["proposals"]}}"#;
        let req: Request = serde_json::from_str(json).unwrap();
        assert_ne!(req.version, PROTOCOL_VERSION);
    }
}
