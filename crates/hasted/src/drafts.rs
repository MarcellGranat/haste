//! Drafts kept the same at the provider and here (Gmail).
//!
//! haste -> provider: approving a draft makes the provider draft, an edit updates it and
//! withdrawing it deletes it (see `dispatch`). This module is the way back, once per sync cycle:
//!
//! - a provider draft haste does not know, on a thread haste has, becomes an approved draft of the
//!   human (it shows in the Outbox);
//! - a provider draft whose text changed there replaces the proposal's text: the provider wins,
//!   and the old proposal stays as a superseded one;
//! - a provider draft that is gone twice in a row withdraws its proposal (deleted there, or sent
//!   from there).
//!
//! Nothing here sends and nothing is written to the provider. Drafts that are not plain text, or
//! carry attachments, are left alone, and so are drafts that changed in the last
//! [`ECHO_GRACE_SECS`] (they may be the one haste just wrote).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use haste_core::connector::{Connector, Guarded, RemoteDraft};
use haste_core::model::Source;
use haste_core::proposal::{Payload, Proposal, ProposalState};
use haste_core::time::now_secs;
use haste_proto::Event;
use haste_store::NewProposal;
use haste_store::Store;

use crate::state::State;

/// A change newer than this is left for the next cycle.
pub const ECHO_GRACE_SECS: i64 = 60;
/// A draft must be missing from this many lists in a row before its proposal is withdrawn.
pub const MISSES_BEFORE_WITHDRAW: u8 = 2;
/// The principal drafts found at the provider belong to.
const HUMAN: &str = "human";
const RESULT_PREFIX: &str = "draft:";
const ACTOR: &str = "sync";

static MISSES: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();

fn body_of(p: &Proposal) -> Option<&str> {
    match &p.payload {
        Payload::Draft { body, .. } => Some(body),
        _ => None,
    }
}

/// Text compared without line-ending and trailing-space differences.
fn normal(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_owned()
}

fn draft_id(p: &Proposal) -> Option<&str> {
    p.result.as_deref()?.strip_prefix(RESULT_PREFIX)
}

/// One cycle for one connector: read its drafts and reconcile them with the proposals. A failed
/// read changes nothing (a failed list must never look like deleted drafts).
pub async fn sync_drafts(state: &Arc<State>, connector: &Arc<dyn Connector>) {
    if !connector.capabilities().draft {
        return;
    }
    let guard = Guarded {
        connector: connector.as_ref(),
        hooks: state.as_ref(),
    };
    let Ok(remote) = guard.list_drafts().await else {
        return;
    };
    let source = connector.source();
    let st = Arc::clone(state);
    let changed = tokio::task::spawn_blocking(move || {
        let mut misses = MISSES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reconcile(&st.store, &source, &remote, now_secs(), &mut misses)
    })
    .await
    .unwrap_or_default();
    for p in changed {
        state.audit(ACTOR, "draft.sync", "changed", Some(&p.id), None);
        state.publish(Event::ProposalChanged {
            proposal_id: p.id,
            state: p.state,
        });
    }
}

/// Reconcile the provider's drafts with the proposals; returns the proposals that changed.
pub fn reconcile(
    store: &Store,
    source: &Source,
    remote: &[RemoteDraft],
    now: i64,
    misses: &mut HashMap<String, u8>,
) -> Vec<Proposal> {
    let mut changed = Vec::new();
    let Ok(links) = store.draft_links() else {
        return changed;
    };
    // only the drafts of threads of this source
    let links: Vec<Proposal> = links
        .into_iter()
        .filter(|p| {
            p.source_thread_id
                .as_deref()
                .and_then(|id| store.get_thread(id).ok().flatten())
                .is_some_and(|(t, _)| &t.source == source)
        })
        .collect();
    let known: HashSet<&str> = links.iter().filter_map(draft_id).collect();
    let live_threads: HashSet<&str> = links
        .iter()
        .filter(|p| p.state == ProposalState::Approved)
        .filter_map(|p| p.source_thread_id.as_deref())
        .collect();
    let present: HashSet<&str> = remote.iter().map(|d| d.draft_id.as_str()).collect();

    for r in remote {
        misses.remove(&r.draft_id);
        if !r.editable || now - r.changed_at < ECHO_GRACE_SECS {
            continue;
        }
        let active = links
            .iter()
            .find(|p| draft_id(p) == Some(&r.draft_id) && p.state == ProposalState::Approved);
        if let Some(active) = active {
            let differs = body_of(active).is_some_and(|b| normal(b) != normal(&r.body));
            if differs
                && r.changed_at > active.updated_at
                && now - active.updated_at >= ECHO_GRACE_SECS
            {
                let to = match &active.payload {
                    Payload::Draft { to, .. } => r.to.clone().or_else(|| to.clone()),
                    _ => None,
                };
                if let Some(p) = adopt(
                    store,
                    &active.principal_id,
                    active.source_thread_id.clone(),
                    to,
                    r,
                    now,
                ) {
                    changed.push(p);
                }
            }
        } else if !known.contains(r.draft_id.as_str()) {
            let Some(thread) = r
                .thread_external_id
                .as_deref()
                .and_then(|ext| store.find_thread(source, ext).ok().flatten())
            else {
                continue;
            };
            if live_threads.contains(thread.id.as_str()) {
                continue; // one live draft per thread: never push another one out
            }
            if let Some(p) = adopt(store, HUMAN, Some(thread.id), r.to.clone(), r, now) {
                changed.push(p);
            }
        }
    }

    for p in links.iter().filter(|p| p.state == ProposalState::Approved) {
        let Some(id) = draft_id(p) else { continue };
        if present.contains(id) || now - p.updated_at < ECHO_GRACE_SECS {
            continue;
        }
        let count = misses.entry(id.to_owned()).or_insert(0);
        *count += 1;
        if *count >= MISSES_BEFORE_WITHDRAW {
            misses.remove(id);
            if let Ok(done) = store.reject_proposal(&p.id, Some("deleted in the provider"), now) {
                changed.push(done);
            }
        }
    }
    changed
}

/// A new approved draft with the provider's text; it supersedes the proposal before it and is
/// tied to the same provider draft. Nothing is sent to the provider (it is the source here).
fn adopt(
    store: &Store,
    principal_id: &str,
    thread_id: Option<String>,
    to: Option<String>,
    remote: &RemoteDraft,
    now: i64,
) -> Option<Proposal> {
    let new = NewProposal {
        principal_id: principal_id.to_owned(),
        idempotency_key: format!("provider-draft:{}:{}", remote.draft_id, remote.changed_at),
        payload: Payload::Draft {
            to,
            body: remote.body.clone(),
            attachments: Vec::new(),
        },
        thread_id,
        now,
        ttl_secs: i64::MAX / 4,
        project: None,
        origin_machine: None,
    };
    let (proposal, created, _) = store.create_proposal(&new).ok()?;
    if !created {
        return None;
    }
    store.approve_proposal(&proposal.id, true, now).ok()?;
    store
        .set_proposal_result(
            &proposal.id,
            &format!("{RESULT_PREFIX}{}", remote.draft_id),
            now,
        )
        .ok()
}
