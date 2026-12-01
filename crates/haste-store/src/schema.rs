//! Forward-only migrations tracked by `PRAGMA user_version`.

use rusqlite::Connection;

use crate::{StoreError, StoreResult};

const MIGRATIONS: &[&str] = &[
    // 1: initial schema
    "
    CREATE TABLE threads (
        id TEXT PRIMARY KEY,
        source TEXT NOT NULL,
        external_id TEXT NOT NULL,
        subject TEXT NOT NULL,
        participants TEXT NOT NULL,
        last_activity_at INTEGER NOT NULL,
        version INTEGER NOT NULL,
        UNIQUE (source, external_id)
    );
    CREATE TABLE messages (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id),
        source TEXT NOT NULL,
        external_id TEXT NOT NULL,
        sender_person_id TEXT REFERENCES people(id),
        sender_identifier TEXT,
        body_text TEXT NOT NULL,
        sent_at INTEGER NOT NULL,
        UNIQUE (source, external_id)
    );
    CREATE TABLE people (
        id TEXT PRIMARY KEY,
        display_name TEXT NOT NULL
    );
    CREATE TABLE identifiers (
        kind TEXT NOT NULL,
        value TEXT NOT NULL,
        person_id TEXT NOT NULL REFERENCES people(id),
        PRIMARY KEY (kind, value)
    );
    CREATE TABLE triage (
        object_id TEXT NOT NULL,
        object_kind TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 0,
        snoozed_until INTEGER,
        set_aside INTEGER NOT NULL DEFAULT 0,
        archived INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (object_id, object_kind)
    );
    CREATE TABLE links (
        from_kind TEXT NOT NULL,
        from_id TEXT NOT NULL,
        to_kind TEXT NOT NULL,
        to_id TEXT NOT NULL,
        link_type TEXT NOT NULL CHECK (link_type IN ('replies_to','about','references','mentions')),
        PRIMARY KEY (from_kind, from_id, to_kind, to_id, link_type)
    );
    CREATE TABLE principals (
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        allowed_actions TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE tokens (
        token_id TEXT PRIMARY KEY,
        principal_id TEXT NOT NULL REFERENCES principals(id),
        salt TEXT NOT NULL,
        hash TEXT NOT NULL,
        revoked INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE proposals (
        id TEXT PRIMARY KEY,
        idempotency_key TEXT NOT NULL,
        principal_id TEXT NOT NULL,
        action TEXT NOT NULL,
        payload TEXT NOT NULL,
        source_thread_id TEXT,
        source_thread_version INTEGER,
        state TEXT NOT NULL,
        stale INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        result TEXT,
        delivered INTEGER NOT NULL DEFAULT 0,
        delivery_attempts INTEGER NOT NULL DEFAULT 0,
        UNIQUE (principal_id, idempotency_key)
    );
    CREATE TABLE connector_state (
        source TEXT PRIMARY KEY,
        kill_switch INTEGER NOT NULL DEFAULT 0,
        cursor TEXT
    );
    ",
    // 2: herdr project tags and proposal attribution (nullable, no backfill)
    "
    ALTER TABLE threads ADD COLUMN scope_tags TEXT;
    ALTER TABLE proposals ADD COLUMN project TEXT;
    ALTER TABLE proposals ADD COLUMN origin_machine TEXT;
    CREATE TABLE machine_labels (
        machine TEXT NOT NULL,
        label TEXT NOT NULL,
        PRIMARY KEY (machine, label)
    );
    ",
    // 3: Apple Reminders. Tags live in their own table, keyed by the external id, so a re-sync
    // that rewrites a reminder row can never drop them.
    "
    CREATE TABLE reminders (
        id TEXT PRIMARY KEY,
        external_id TEXT NOT NULL UNIQUE,
        title TEXT NOT NULL,
        notes_snippet TEXT NOT NULL DEFAULT '',
        due_at INTEGER,
        completed INTEGER NOT NULL DEFAULT 0,
        list_name TEXT NOT NULL DEFAULT '',
        remote_modified_at INTEGER NOT NULL DEFAULT 0,
        missing_since INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        sweep_id TEXT
    );
    CREATE TABLE reminder_scope_tags (
        external_id TEXT NOT NULL,
        tag TEXT NOT NULL,
        PRIMARY KEY (external_id, tag)
    );
    ",
    // 4: Google Calendar events. Same shape as reminders: tags apart, keyed by external id.
    "
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        external_id TEXT NOT NULL UNIQUE,
        calendar TEXT NOT NULL,
        title TEXT NOT NULL,
        start_at INTEGER NOT NULL,
        end_at INTEGER NOT NULL,
        all_day INTEGER NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'confirmed',
        attendees TEXT NOT NULL DEFAULT '[]',
        location TEXT NOT NULL DEFAULT '',
        description_snippet TEXT NOT NULL DEFAULT '',
        updated_at INTEGER NOT NULL DEFAULT 0,
        missing_since INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        sweep_id TEXT
    );
    CREATE INDEX events_start ON events (start_at);
    CREATE TABLE event_scope_tags (
        external_id TEXT NOT NULL,
        tag TEXT NOT NULL,
        PRIMARY KEY (external_id, tag)
    );
    ",
    // 5: how a principal's note appends are decided (`auto` by default, or `approval`).
    "ALTER TABLE principals ADD COLUMN note_mode TEXT NOT NULL DEFAULT 'auto';",
    // 6: mail sends. The recipients are frozen when a send begins; `send_started_at` feeds the
    // per-hour limit (it counts `executing` sends, so a crash cannot reset it); `send_outcome`
    // holds the fixed label of an ambiguous outcome.
    "
    ALTER TABLE proposals ADD COLUMN send_recipients TEXT;
    ALTER TABLE proposals ADD COLUMN send_started_at INTEGER;
    ALTER TABLE proposals ADD COLUMN send_outcome TEXT;
    ",
    // 7: whether the human wrote a message (chats), for the reader's chat layout.
    "ALTER TABLE messages ADD COLUMN is_own INTEGER NOT NULL DEFAULT 0;",
    // 8: whether a mail thread is unread. A thread without a row counts as read, so mail
    // stored before this existed shows as read until its provider reports otherwise.
    "
    CREATE TABLE thread_flags (
        thread_id TEXT PRIMARY KEY REFERENCES threads(id),
        unread INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    ",
    // 9: senders the human has engaged with (mail read or answered). Marking a thread unread
    // again must not make its sender a stranger.
    "CREATE TABLE known_senders (address TEXT PRIMARY KEY);",
    // 10: how reminders repeat, keyed by the Reminders item (it survives a re-sync).
    "
    CREATE TABLE reminder_repeats (
        external_id TEXT PRIMARY KEY,
        freq TEXT NOT NULL,
        every INTEGER NOT NULL
    );
    ",
    // 11: calendar events moved or resized here only (Google keeps its own times), keyed by the
    // provider's event so a re-sync leaves them alone.
    "
    CREATE TABLE event_overrides (
        external_id TEXT PRIMARY KEY,
        start_at INTEGER NOT NULL,
        end_at INTEGER NOT NULL
    );
    ",
    // 12: how long a task takes on the calendar (Reminders has no such thing), by the item's
    // external id; a task without a row takes the default.
    "
    CREATE TABLE reminder_durations (
        external_id TEXT PRIMARY KEY,
        minutes INTEGER NOT NULL
    );
    ",
    // 13: how important a task is (0 low, 2 high, 3 urgent; middle has no row), here only.
    "
    CREATE TABLE reminder_priorities (
        external_id TEXT PRIMARY KEY,
        priority INTEGER NOT NULL
    );
    ",
    // 14: minutes before the due time of a reminder's early reminder, as Reminders reports it.
    "
    CREATE TABLE reminder_early (
        external_id TEXT PRIMARY KEY,
        minutes INTEGER NOT NULL
    );
    ",
    // 15: a task set aside or snoozed here only: the flag, and the due time shown instead of
    // the one Reminders has (null keeps Reminders' own).
    "
    CREATE TABLE reminder_later (
        external_id TEXT PRIMARY KEY,
        set_aside INTEGER NOT NULL,
        due_at INTEGER
    );
    ",
    // 16: a reply the human wrote and chose a time to send; the daemon sends it then.
    "
    CREATE TABLE scheduled_sends (
        proposal_id TEXT PRIMARY KEY,
        send_at INTEGER NOT NULL,
        actor TEXT NOT NULL
    );
    ",
    // 17: threads archived before a newer message from the other side came in are back in the
    // lists (archive used to hide a thread for good).
    "
    UPDATE triage SET archived = 0
    WHERE object_kind = 'thread' AND archived = 1 AND EXISTS (
        SELECT 1 FROM messages m
        WHERE m.thread_id = triage.object_id AND m.is_own = 0 AND m.sent_at > triage.updated_at
    );
    ",
    // 18: the names of the calendars that events come from (the events carry only the id).
    "
    CREATE TABLE calendar_names (
        calendar TEXT PRIMARY KEY,
        name TEXT NOT NULL
    );
    ",
    // 19: results of the local AI helpers, cached by thread version and memory set so a
    // reopened thread does not call the model again. The payload is the suggestion for the human.
    "
    CREATE TABLE ai_results (
        kind TEXT NOT NULL,
        thread_id TEXT NOT NULL,
        thread_version INTEGER NOT NULL,
        memory_fingerprint TEXT NOT NULL,
        payload TEXT NOT NULL,
        outcome TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (kind, thread_id, thread_version, memory_fingerprint)
    );
    CREATE INDEX ai_results_created ON ai_results (created_at);
    ",
    // The thread list asks for the newest message of every thread (and the newest incoming
    // one); without this index each of those lookups scanned all messages.
    "
    CREATE INDEX messages_thread_sent ON messages (thread_id, sent_at DESC, id DESC);
    ",
];

/// Highest schema version this binary understands.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

pub fn migrate(conn: &mut Connection) -> StoreResult<()> {
    let found: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index + 1)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = crate::Store::open(&path).err().expect("must refuse");
        assert!(matches!(err, StoreError::SchemaTooNew { .. }));
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        drop(crate::Store::open(&path).unwrap());
        assert!(crate::Store::open(&path).is_ok());
    }
}
