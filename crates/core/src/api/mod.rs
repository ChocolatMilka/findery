//! The wire vocabulary: what clients send and what the daemon answers.
//!
//! INTENT: these types live in L0, not in the server, so the HTTP transport,
//! the Rust client, the MCP bridge and the CLI all compile against the SAME
//! definitions. A field added here reaches every consumer or breaks their build
//! — which is exactly the failure mode we want, instead of a client silently
//! dropping a field the server started sending.

mod buckets;
mod duplicates;
mod intents;
mod jobs;
mod lifecycle;
mod models;
mod progress;
mod read;
mod search;

pub use buckets::{BucketInfo, BucketMember, BucketRemoved, CreateBucket};
pub use duplicates::{DuplicateCopy, DuplicateGroup, DuplicatesRequest, DuplicatesResponse};
pub use intents::IntentInfo;
pub use jobs::{Job, JobState};
pub use lifecycle::{ProjectDetached, ProjectRemoved};
pub use models::{ModelHealth, ModelInfo, SetDefaultModel};
pub use progress::{Progress, ProgressPhase, RateMeter};
pub use read::{FilesQuery, ReadChunk, ReadQuery, ReadResponse, ReadSource};
pub use search::{
    Duplicate, EchoLeg, HitRef, LegHits, PairMatch, Pairing, ResolvedEcho, SearchResponse,
    SearchWire,
};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::manifest::BucketRef;
use crate::model::{SearchFilter, SyncMode, SyncReport};
use crate::{Error, Result};

/// `POST /v1/projects` — register or update a project.
///
/// Re-registering an id that exists is a MERGE: a field left absent keeps what
/// the project already has — its bucket, scopes, instruction, intents, pin,
/// include and exclude lists. An explicitly empty value clears it: `[]`, `{}`,
/// or `""` for `instruction` and `model`.
///
/// INTENT: a client that only knows a root (the MCP bridge, a script) must not
/// be able to wipe what a manifest declared by registering it again.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct RegisterProject {
    /// Slug; derived from `name`, or from the root, when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Project root as a HOST path. Translated through the configured mounts,
    /// so a client never has to know the daemon runs in a container.
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_gitignore: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_hidden: Option<bool>,
    /// Force push mode instead of letting the daemon test the path.
    ///
    /// The automatic choice is right almost always; this exists for the cases
    /// it cannot see — a stale mount, a daemon that will move, or a client that
    /// simply prefers to own the reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_bytes: Option<u64>,
    /// Which bucket should hold this project.
    ///
    /// Chosen once, at registration: every later command follows the project, so
    /// nobody has to remember which index a directory belongs to. Absent means
    /// the ordinary case — a bucket inside the project, named after it. The
    /// daemon answers with what it actually used, which is not always what was
    /// asked (see [`crate::manifest::BucketRef::resolve`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<BucketRef>,
    /// Named restrictions a search can ask for by name.
    ///
    /// Sent at registration because the daemon resolves the name for every
    /// client: a client reads a manifest only to learn which project it stands
    /// in, never to expand a scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<BTreeMap<String, SearchFilter>>,
    /// Default retrieval intent for a query in this project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<crate::intent::QueryTask>,
    /// The manifest's `[intents.<name>]` layer, carried for the same reason
    /// as `scopes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intents: Option<BTreeMap<String, crate::intent::IntentOverride>>,
    /// The model profile to pin this project to (`[models.<alias>]`, or
    /// `embedder`); absent follows the daemon's default model.
    ///
    /// Text on the wire, validated by the daemon before anything is written:
    /// an alias no profile defines is `model_unknown`, naming the ones that are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl RegisterProject {
    /// The minimal registration: just a root.
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            ..Self::default()
        }
    }
}

/// `GET /v1/health` — liveness of the daemon and of what it depends on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HealthReport {
    pub ok: bool,
    /// Version of the daemon binary that answered.
    ///
    /// INTENT: a CLI talking to an older daemon cannot tell it from a broken
    /// one — the symptom is a 404 on a route this build knows exists, which
    /// points nowhere. The field is itself recent, so a daemon that reports
    /// NOTHING is the older one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    pub model: String,
    pub dim: usize,
    pub store_backend: String,
    pub projects: usize,
    pub embedder_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Things the daemon did, or could not do, on its own that a user should
    /// know about: a legacy bucket file adopted or kept in place, a project id
    /// found in two buckets, a removal left unfinished.
    ///
    /// INTENT: reported rather than only logged, because a daemon that started
    /// itself has no terminal anyone reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    /// Every model profile, the default one included. The top-level `model`,
    /// `dim` and `embedder_ok` describe the default, for older clients.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelHealth>,
}

/// `POST /v1/projects/{id}/sync`
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    /// `incremental` (default), `full`, or `paths` together with `paths`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Paths to sync; implies `mode = "paths"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
    /// Block until the sync finishes and return the report inline. A cold index
    /// outlives any client timeout, so callers start a job and follow it.
    #[serde(default)]
    pub wait: bool,
    /// Waits at most this long for the sync's job, then answers with the job
    /// as it stands — its live progress included — or with the report when it
    /// finished in time. Capped by `server.max_sync_wait_ms`; ignored with
    /// `wait`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
}

impl SyncRequest {
    /// Resolves the request into a [`SyncMode`].
    pub fn resolve(&self) -> Result<SyncMode> {
        if let Some(paths) = &self.paths
            && !paths.is_empty()
        {
            return Ok(SyncMode::Paths(paths.clone()));
        }
        match self.mode.as_deref() {
            None | Some("incremental") => Ok(SyncMode::Incremental),
            Some("full") => Ok(SyncMode::Full),
            Some("paths") => Err(Error::Invalid(
                "mode `paths` requires a non-empty `paths` list".into(),
            )),
            Some(other) => Err(Error::Invalid(format!(
                "unknown sync mode `{other}`; expected incremental, full or paths"
            ))),
        }
    }
}

/// Either an accepted job or a finished report, depending on `wait`.
///
/// The job is boxed because it is more than twice the report's size: unboxed,
/// every `SyncResponse` — the inline report included — would carry the room
/// for one. The wire does not see the box.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SyncResponse {
    Completed { report: SyncReport },
    Accepted { job: Box<Job> },
}

impl SyncResponse {
    /// The report, when the call was synchronous.
    pub fn report(&self) -> Option<&SyncReport> {
        match self {
            Self::Completed { report } => Some(report),
            Self::Accepted { .. } => None,
        }
    }

    /// The job, when the call was asynchronous.
    pub fn job(&self) -> Option<&Job> {
        match self {
            Self::Accepted { job } => Some(job.as_ref()),
            Self::Completed { .. } => None,
        }
    }
}

/// `POST /v1/projects/{id}/documents`
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddDocument {
    /// Path relative to the project root.
    pub path: String,
    /// Inline content. When omitted the file is read from disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `POST /v1/projects/{id}/documents/batch` — push several documents at once.
///
/// INTENT: a first index of a large repository is thousands of files. One HTTP
/// request each, even on loopback, spends minutes in round trips.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PushDocuments {
    pub documents: Vec<AddDocument>,
}

/// `POST /v1/projects/{id}/prune` — delete pushed files the client no longer has.
///
/// The client sends every path it saw; whatever the bucket holds beyond that
/// list disappeared on its side.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PruneRequest {
    pub keep: Vec<String>,
}

/// `POST /v1/projects/{id}/watch`
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WatchRequest {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_debounce")]
    pub debounce_ms: u64,
}

impl Default for WatchRequest {
    fn default() -> Self {
        Self {
            enabled: true,
            debounce_ms: default_debounce(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_debounce() -> u64 {
    1_500
}

/// `POST /v1/projects/{id}/export`
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    /// `jsonl` (default), `json` or `binary`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Destination directory, host-side. Defaults to `store.export_dir`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

/// What an export produced. Returned by `POST /v1/projects/{id}/export`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportReport {
    pub project: String,
    pub format: String,
    /// Directory the files landed in, as the daemon sees it.
    pub directory: String,
    pub files: Vec<String>,
    pub chunks: u64,
    /// Chunks whose vector was found; the rest were never embedded under this
    /// recipe and are reported rather than silently dropped.
    pub vectors: u64,
    pub dim: usize,
    pub bytes: u64,
}

/// Uniform error body. Clients branch on `code`, humans read `message`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

/// Envelope for endpoints returning a plain count.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Removed {
    pub removed: u64,
}

/// Envelope for `POST /v1/shutdown`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stopping {
    pub stopping: bool,
}

/// Envelope for watch toggling.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Watching {
    pub project: String,
    pub watching: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_sync_is_incremental() {
        let req: SyncRequest = serde_json::from_str("{}").expect("parse");
        assert_eq!(req.resolve().expect("mode"), SyncMode::Incremental);
        assert!(!req.wait);
    }

    #[test]
    fn a_path_list_wins_over_the_mode_field() {
        let req: SyncRequest =
            serde_json::from_str(r#"{"mode":"full","paths":["src/a.rs"]}"#).expect("parse");
        assert_eq!(
            req.resolve().expect("mode"),
            SyncMode::Paths(vec!["src/a.rs".into()])
        );
    }

    #[test]
    fn an_unknown_mode_is_refused_rather_than_defaulted() {
        let req: SyncRequest = serde_json::from_str(r#"{"mode":"turbo"}"#).expect("parse");
        assert_eq!(req.resolve().expect_err("must fail").code(), "invalid");
        let req: SyncRequest = serde_json::from_str(r#"{"mode":"paths"}"#).expect("parse");
        assert!(req.resolve().is_err());
    }

    #[test]
    fn unknown_fields_are_rejected_so_typos_are_not_silent() {
        assert!(serde_json::from_str::<SyncRequest>(r#"{"waitt":true}"#).is_err());
        assert!(serde_json::from_str::<AddDocument>(r#"{"path":"a","txt":"x"}"#).is_err());
    }

    #[test]
    fn the_sync_response_discriminates_both_shapes() {
        let completed: SyncResponse =
            serde_json::from_str(r#"{"report":{"project":"p","mode":"full"}}"#).expect("parse");
        assert!(completed.report().is_some());
        assert!(completed.job().is_none());

        let accepted: SyncResponse = serde_json::from_str(
            r#"{"job":{"id":"1","project":"p","kind":"incremental","state":"queued","created_at":0}}"#,
        )
        .expect("parse");
        assert_eq!(accepted.job().expect("job").state, JobState::Queued);
        assert!(accepted.report().is_none());
    }
}
