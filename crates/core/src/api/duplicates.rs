//! `POST /v1/projects/{id}/duplicates`: the code a project holds more than
//! once.

use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::model::{ChunkKind, Lang, SearchFilter};

/// What to compare, and how alike two pieces of code must be. Everything is
/// optional; the thresholds left out are the daemon's (`search.duplicate_*`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DuplicatesRequest {
    /// Narrows what is compared. Without languages, code only; without kinds,
    /// the items that carry logic: no test, no module header, no plain text.
    pub filter: SearchFilter,
    /// A named restriction from the project's `scopes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// How close in meaning two copies must be: the cosine of their vectors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_similarity: Option<f32>,
    /// How many of their words two copies must share, from 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_overlap: Option<f32>,
    /// Shorter chunks are not compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_lines: Option<u32>,
    /// Most groups returned, the most alike first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// The groups found, the most alike first.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuplicatesResponse {
    pub project: ProjectId,
    pub groups: Vec<DuplicateGroup>,
    /// Groups found, those beyond the limit included.
    pub total: usize,
    /// Chunks that were compared with one another.
    pub compared: usize,
    /// Why the answer is narrower than asked, each naming the repair.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Pieces of code that say the same thing, each close to at least one other.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuplicateGroup {
    /// Cosine of the two closest copies.
    pub similarity: f32,
    /// Share of their words those two have in common.
    pub overlap: f32,
    pub copies: Vec<DuplicateCopy>,
}

/// Where one copy is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateCopy {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub lang: Lang,
    pub kind: ChunkKind,
    /// The breadcrumb (`Client > retry`), or the bare symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

impl DuplicateCopy {
    /// `path:L12-L48`, the form a read and a `like` search take back.
    pub fn locator(&self) -> String {
        format!("{}:L{}-L{}", self.path, self.start_line, self.end_line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_request_is_valid_and_a_misspelled_knob_is_refused() {
        let empty: DuplicatesRequest = serde_json::from_str("{}").expect("all optional");
        assert!(empty.min_similarity.is_none());
        assert!(serde_json::from_str::<DuplicatesRequest>(r#"{"min": 0.9}"#).is_err());
    }
}
