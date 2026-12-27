//! Remote harness model catalog queries over the peer link (`peer.models.v1`).
//!
//! Responsibility (remote_models)
//! - Owns: this node's outstanding `models_query` requests (by id, with the
//!   link they went out on and their reply channel), the bound on concurrent
//!   inbound queries per link, and the hand-off of an inbound request to the
//!   daemon's [`ModelsProvider`].
//! - Hides: request ids and the link a query travels on.
//! - Must not: embed a static model list or touch any seat/journal state; the
//!   answering node runs read-only discovery against its own installed binary
//!   and config/profile scope.
//! - Role: fed by `SyncHandle::query_remote_models` and by `on_frame`; a
//!   link's end fails its requests; housekeeping drops expired ones.
//!
//! Core and harness-neutral.

use std::sync::OnceLock;

use super::*;
use crate::sync::frame::{
    MAX_MODELS_DETAIL_BYTES, MAX_MODELS_TEXT_BYTES, MAX_WIRE_MODELS, ModelsQuery, ModelsReply,
    ModelsWireOutcome, PEER_MODELS_CAP, WireCatalogModel,
};

/// Queries one peer may have in flight on this node (bounds concurrent probe subprocesses);
/// past it the answer is `unavailable: busy`.
pub const MAX_INBOUND_IN_FLIGHT: usize = 4;
/// Queries this node may have outstanding across all links.
const MAX_OUTSTANDING: usize = 32;
/// A query still unanswered after this long is dropped by housekeeping
/// (the caller's own wait is shorter).
const OUTSTANDING_TTL_MS: u64 = 60_000;

/// Discovers a harness's selectable model catalog on this node for a linked peer.
/// Called on a blocking thread.
pub trait ModelsProvider: Send + Sync {
    fn query(&self, kind: &str, profile_dir: Option<&str>) -> ModelsWireOutcome;
}

/// Where the daemon's provider is installed once its launcher service exists.
pub type ModelsSlot = Arc<OnceLock<Arc<dyn ModelsProvider>>>;

/// What became of one outbound model catalog query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteModelsAnswer {
    /// The node answered.
    Answered(ModelsWireOutcome),
    /// No established active link to the node.
    NotLinked,
    /// The link does not carry `cap`, which the request needs; the peer's
    /// version when known.
    NoCap {
        cap: String,
        version: Option<String>,
    },
    /// The link ended before the answer.
    LinkLost,
}

pub(super) struct Outstanding {
    link_id: u64,
    at: MonoInstant,
    reply: oneshot::Sender<RemoteModelsAnswer>,
}

/// One inbound query, answered on a blocking thread.
pub(super) struct Served {
    link_id: u64,
    id: Uuid,
    outcome: ModelsWireOutcome,
}

pub(super) struct RemoteModelsState {
    pub(super) provider: ModelsSlot,
    outstanding: BTreeMap<Uuid, Outstanding>,
    in_flight: BTreeMap<u64, usize>,
    pub(super) serving: JoinSet<Served>,
}

impl RemoteModelsState {
    pub(super) fn new(provider: ModelsSlot) -> Self {
        Self {
            provider,
            outstanding: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            serving: JoinSet::new(),
        }
    }
}

/// `text` cut to at most `max` bytes on a char boundary.
fn bounded(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn oversized(request: &ModelsQuery) -> bool {
    request.kind.is_empty()
        || request.kind.len() > MAX_MODELS_TEXT_BYTES
        || request
            .profile_dir
            .as_ref()
            .is_some_and(|p| p.len() > MAX_MODELS_TEXT_BYTES)
}

fn refused(detail: &str) -> ModelsWireOutcome {
    ModelsWireOutcome::Refused {
        detail: bounded(detail, MAX_MODELS_DETAIL_BYTES),
    }
}

fn unavailable(harness: &str, reason: &str) -> ModelsWireOutcome {
    ModelsWireOutcome::Unavailable {
        harness: bounded(harness, MAX_MODELS_TEXT_BYTES),
        source: None,
        binary: None,
        scope: None,
        reason: bounded(reason, MAX_MODELS_DETAIL_BYTES),
    }
}

fn bound_model(mut model: WireCatalogModel) -> WireCatalogModel {
    let b = |t: String| bounded(&t, MAX_MODELS_DETAIL_BYTES);
    model.id = b(model.id);
    model.display_name = model.display_name.map(b);
    model.aliases.truncate(32);
    for alias in &mut model.aliases {
        *alias = b(std::mem::take(alias));
    }
    model.default_effort = model.default_effort.map(b);
    model.efforts.truncate(32);
    for effort in &mut model.efforts {
        *effort = b(std::mem::take(effort));
    }
    model
}

fn append_omitted_note(note: &mut Option<String>, omitted: usize) {
    if omitted == 0 {
        return;
    }
    let suffix = format!("{omitted} models omitted by wire frame bound");
    let combined = match note.take() {
        Some(existing) if !existing.is_empty() => format!("{existing}; {suffix}"),
        _ => suffix,
    };
    *note = Some(bounded(&combined, MAX_MODELS_DETAIL_BYTES));
}

fn bound_outcome(outcome: ModelsWireOutcome) -> ModelsWireOutcome {
    let b_detail = |t: String| bounded(&t, MAX_MODELS_DETAIL_BYTES);
    let b_path = |t: String| bounded(&t, MAX_MODELS_TEXT_BYTES);
    match outcome {
        ModelsWireOutcome::Available {
            harness,
            authority,
            source,
            binary,
            scope,
            fetched_at,
            mut note,
            mut models,
        } => {
            let extra = models.len().saturating_sub(MAX_WIRE_MODELS);
            models.truncate(MAX_WIRE_MODELS);
            models = models.into_iter().map(bound_model).collect();
            note = note.map(b_detail);
            append_omitted_note(&mut note, extra);
            ModelsWireOutcome::Available {
                harness: b_detail(harness),
                authority: b_detail(authority),
                source: b_detail(source),
                binary: binary.map(b_path),
                scope: scope.map(b_path),
                fetched_at: fetched_at.map(b_detail),
                note,
                models,
            }
        }
        ModelsWireOutcome::Unavailable {
            harness,
            source,
            binary,
            scope,
            reason,
        } => ModelsWireOutcome::Unavailable {
            harness: b_detail(harness),
            source: source.map(b_detail),
            binary: binary.map(b_path),
            scope: scope.map(b_path),
            reason: b_detail(reason),
        },
        ModelsWireOutcome::Refused { detail } => refused(&detail),
        other => other,
    }
}

/// `reply` cut to fit `max` encoded bytes (the link's `max_frame`) by dropping trailing models
/// and noting the truncation.
fn fit_frame(mut reply: ModelsReply, max: usize) -> ModelsReply {
    let mut dropped = 0usize;
    loop {
        let size = PeerFrame::ModelsReply(Box::new(reply.clone()))
            .encode()
            .map_or(usize::MAX, |bytes| bytes.len());
        let ModelsWireOutcome::Available { models, .. } = &mut reply.outcome else {
            return reply;
        };
        if size <= max || models.is_empty() {
            break;
        }
        let len = models.len();
        let keep = (len * max / size.max(1)).min(len - 1);
        dropped = dropped.saturating_add(len - keep);
        models.truncate(keep);
    }
    if dropped > 0 {
        if let ModelsWireOutcome::Available { note, .. } = &mut reply.outcome {
            append_omitted_note(note, dropped);
        }
        loop {
            let over = PeerFrame::ModelsReply(Box::new(reply.clone()))
                .encode()
                .map_or(usize::MAX, |bytes| bytes.len())
                > max;
            if !over {
                break;
            }
            let ModelsWireOutcome::Available { models, .. } = &mut reply.outcome else {
                break;
            };
            if models.pop().is_none() {
                break;
            }
        }
    }
    reply
}

impl Actor {
    fn models_link(&self, node: &NodeUuid) -> Option<u64> {
        self.by_node
            .get(node)?
            .iter()
            .copied()
            .find(|id| self.links.get(id).is_some_and(LinkEntry::is_active))
    }

    /// Send a model catalog query for `kind` / `profile_dir` to `node` and answer `reply`.
    pub(super) fn on_query_remote_models(
        &mut self,
        node: NodeUuid,
        kind: String,
        profile_dir: Option<String>,
        reply: oneshot::Sender<RemoteModelsAnswer>,
    ) {
        let Some(link_id) = self.models_link(&node) else {
            let _ = reply.send(RemoteModelsAnswer::NotLinked);
            return;
        };
        let entry = &self.links[&link_id];
        if !entry
            .handle
            .peer()
            .caps
            .iter()
            .any(|c| c == PEER_MODELS_CAP)
        {
            let _ = reply.send(RemoteModelsAnswer::NoCap {
                cap: PEER_MODELS_CAP.to_owned(),
                version: entry.peer_version.clone(),
            });
            return;
        }
        if self.models.outstanding.len() >= MAX_OUTSTANDING {
            let _ = reply.send(RemoteModelsAnswer::Answered(unavailable(
                &kind,
                "too many remote model queries in flight on the asking node",
            )));
            return;
        }
        let id = Uuid::new_v4();
        if entry
            .handle
            .send(PeerFrame::ModelsQuery(ModelsQuery {
                id,
                kind,
                profile_dir,
            }))
            .is_err()
        {
            let _ = reply.send(RemoteModelsAnswer::LinkLost);
            return;
        }
        let at = self.mono();
        self.models
            .outstanding
            .insert(id, Outstanding { link_id, at, reply });
    }

    /// An inbound `models_query` from a peer: answered on a blocking thread, or immediately on
    /// shape/capacity refusal.
    pub(super) fn on_models_query(&mut self, link_id: u64, request: ModelsQuery) {
        let Some(entry) = self.links.get(&link_id) else {
            return;
        };
        if !entry
            .handle
            .peer()
            .caps
            .iter()
            .any(|c| c == PEER_MODELS_CAP)
        {
            return;
        }
        let answer_now = |outcome: ModelsWireOutcome| {
            let _ = entry
                .handle
                .send(PeerFrame::ModelsReply(Box::new(ModelsReply {
                    id: request.id,
                    outcome,
                })));
        };
        if oversized(&request) {
            return answer_now(refused("models query fields out of range"));
        }
        let Some(provider) = self.models.provider.get().cloned() else {
            return answer_now(unavailable(&request.kind, "models provider unavailable"));
        };
        let busy = self.models.in_flight.entry(link_id).or_default();
        if *busy >= MAX_INBOUND_IN_FLIGHT {
            return answer_now(unavailable(&request.kind, "busy"));
        }
        *busy += 1;
        let id = request.id;
        let kind = request.kind;
        let fallback_kind = kind.clone();
        let profile_dir = request.profile_dir;
        self.models.serving.spawn(async move {
            let outcome =
                tokio::task::spawn_blocking(move || provider.query(&kind, profile_dir.as_deref()))
                    .await
                    .unwrap_or_else(|_| unavailable(&fallback_kind, "models provider failed"));
            Served {
                link_id,
                id,
                outcome,
            }
        });
    }

    /// A served query: its answer goes back on the link it came on.
    pub(super) fn on_models_served(&mut self, joined: Result<Served, tokio::task::JoinError>) {
        let Ok(served) = joined else {
            return;
        };
        if let Some(busy) = self.models.in_flight.get_mut(&served.link_id) {
            *busy = busy.saturating_sub(1);
            if *busy == 0 {
                self.models.in_flight.remove(&served.link_id);
            }
        }
        if let Some(entry) = self.links.get(&served.link_id) {
            let max = entry.handle.peer().limits.max_frame as usize;
            let _ = entry.handle.send(PeerFrame::ModelsReply(Box::new(fit_frame(
                ModelsReply {
                    id: served.id,
                    outcome: bound_outcome(served.outcome),
                },
                max,
            ))));
        }
    }

    /// A `models_reply`: completes the query of that id, only from the link it went out on.
    pub(super) fn on_models_reply(&mut self, link_id: u64, reply: ModelsReply) {
        if self
            .models
            .outstanding
            .get(&reply.id)
            .is_some_and(|o| o.link_id == link_id)
            && let Some(done) = self.models.outstanding.remove(&reply.id)
        {
            let _ = done.reply.send(RemoteModelsAnswer::Answered(reply.outcome));
        }
    }

    /// A link ended: its outstanding queries fail at once.
    pub(super) fn models_link_ended(&mut self, link_id: u64) {
        self.models.in_flight.remove(&link_id);
        let lost: Vec<Uuid> = self
            .models
            .outstanding
            .iter()
            .filter(|(_, o)| o.link_id == link_id)
            .map(|(id, _)| *id)
            .collect();
        for id in lost {
            if let Some(done) = self.models.outstanding.remove(&id) {
                let _ = done.reply.send(RemoteModelsAnswer::LinkLost);
            }
        }
    }

    /// Housekeeping: queries nobody waits for any more are dropped.
    pub(super) fn models_housekeeping(&mut self) {
        let now = self.mono();
        self.models.outstanding.retain(|_, o| {
            !o.reply.is_closed() && now.0.saturating_sub(o.at.0) <= OUTSTANDING_TTL_MS
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_replies_are_bounded_and_fit_link_frame() {
        let long = "x".repeat(MAX_MODELS_DETAIL_BYTES + 20);
        let models: Vec<WireCatalogModel> = (0..60)
            .map(|i| WireCatalogModel {
                id: format!("model-{i}-{}", "m".repeat(120)),
                display_name: Some(long.clone()),
                aliases: vec![format!("alias-{i}")],
                default_effort: Some("high".into()),
                efforts: vec!["low".into(), "high".into()],
                thinking: Some(true),
                hidden: false,
                disabled: false,
            })
            .collect();
        let bounded = bound_outcome(ModelsWireOutcome::Available {
            harness: "synth".into(),
            authority: "authoritative".into(),
            source: "models_cache".into(),
            binary: Some("/usr/bin/synth".into()),
            scope: Some("/home/u/.synth".into()),
            fetched_at: None,
            note: None,
            models,
        });
        let fitted = fit_frame(
            ModelsReply {
                id: Uuid::from_u128(7),
                outcome: bounded,
            },
            4_096,
        );
        let encoded = PeerFrame::ModelsReply(Box::new(fitted.clone()))
            .encode()
            .unwrap();
        assert!(encoded.len() <= 4_096, "len={}", encoded.len());
        let ModelsWireOutcome::Available { models, note, .. } = fitted.outcome else {
            panic!("expected available");
        };
        assert!(!models.is_empty());
        assert!(models.len() < 60);
        assert!(
            note.as_deref()
                .is_some_and(|n| n.contains("omitted by wire frame bound")),
            "note={note:?}"
        );
    }

    #[test]
    fn bound_outcome_caps_wire_model_count_and_appends_note() {
        let models: Vec<WireCatalogModel> = (0..(MAX_WIRE_MODELS + 5))
            .map(|i| WireCatalogModel {
                id: format!("m-{i}"),
                ..Default::default()
            })
            .collect();
        let ModelsWireOutcome::Available { models, note, .. } =
            bound_outcome(ModelsWireOutcome::Available {
                harness: "synth".into(),
                authority: "authoritative".into(),
                source: "cache".into(),
                binary: None,
                scope: None,
                fetched_at: None,
                note: Some("partial scope".into()),
                models,
            })
        else {
            panic!("expected available");
        };
        assert_eq!(models.len(), MAX_WIRE_MODELS);
        assert_eq!(
            note.as_deref(),
            Some("partial scope; 5 models omitted by wire frame bound")
        );
    }

    #[test]
    fn oversized_queries_are_detected() {
        let long = "k".repeat(MAX_MODELS_TEXT_BYTES + 1);
        assert!(oversized(&ModelsQuery {
            id: Uuid::nil(),
            kind: String::new(),
            profile_dir: None,
        }));
        assert!(oversized(&ModelsQuery {
            id: Uuid::nil(),
            kind: long.clone(),
            profile_dir: None,
        }));
        assert!(oversized(&ModelsQuery {
            id: Uuid::nil(),
            kind: "synth".into(),
            profile_dir: Some(long),
        }));
        assert!(!oversized(&ModelsQuery {
            id: Uuid::nil(),
            kind: "synth".into(),
            profile_dir: Some("/abs/profile".into()),
        }));
    }
}
