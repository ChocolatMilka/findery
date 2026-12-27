//! The code a project holds more than once, found without a model call: every
//! chunk is compared with every other, by the vectors already stored.
//!
//! INTENT: two chunks are copies when they are close in meaning AND share
//! their words. Vectors alone put every `struct` beside its `impl` and every
//! route beside the next one; words alone miss nothing but pair boilerplate.
//! Asking for both is what leaves an answer short enough to read.

mod corpus;
mod group;
mod scan;

use std::sync::Arc;

use findery_core::api::{DuplicateGroup, DuplicatesRequest, DuplicatesResponse};
use findery_core::config::SearchConfig;
use findery_core::ids::ProjectId;
use findery_core::model::filter::CompiledFilter;
use findery_core::model::{ChunkKind, Lang, Project, SearchFilter};
use findery_core::{Error, Result};

use crate::Indexer;
use crate::gates::{Access, Lease};
use crate::search::vectors::vector_member;
use crate::storage::blocking::blocking;
use crate::storage::families::BucketHandle;
use corpus::Corpus;

/// The kinds that carry logic. A test repeats its neighbour on purpose, and a
/// module header is a list of imports.
const ITEM_KINDS: [ChunkKind; 8] = [
    ChunkKind::Function,
    ChunkKind::Method,
    ChunkKind::Struct,
    ChunkKind::Enum,
    ChunkKind::Trait,
    ChunkKind::Impl,
    ChunkKind::Macro,
    ChunkKind::Const,
];

/// What makes two chunks copies, and how many of them are compared.
#[derive(Clone, Copy, Debug)]
struct Limits {
    similarity: f32,
    overlap: f32,
    lines: u32,
    chunks: usize,
}

impl Limits {
    /// The request's thresholds over the daemon's, refused when out of range.
    fn resolve(cfg: &SearchConfig, request: &DuplicatesRequest) -> Result<Self> {
        let limits = Self {
            similarity: request.min_similarity.unwrap_or(cfg.duplicate_min),
            overlap: request.min_overlap.unwrap_or(cfg.duplicate_min_overlap),
            lines: request.min_lines.unwrap_or(cfg.duplicate_min_lines),
            chunks: cfg.max_duplicate_chunks,
        };
        if !(-1.0..=1.0).contains(&limits.similarity) {
            return Err(Error::Invalid(format!(
                "`min_similarity` is a cosine, within [-1, 1], got {}",
                limits.similarity
            )));
        }
        if !(0.0..=1.0).contains(&limits.overlap) {
            return Err(Error::Invalid(format!(
                "`min_overlap` is a share, within [0, 1], got {}",
                limits.overlap
            )));
        }
        Ok(limits)
    }
}

impl Indexer {
    /// The groups of near-identical code in a project, the most alike first.
    pub async fn duplicates(
        &self,
        id: &ProjectId,
        request: &DuplicatesRequest,
    ) -> Result<DuplicatesResponse> {
        let cfg = &self.cfg.search;
        let limits = Limits::resolve(cfg, request)?;
        let lease = self.lease(id, Access::Read).await?;
        let filter = CompiledFilter::new(&compared(&lease.project, request)?)?;
        let member = vector_member(&lease).await?;

        let corpus = load(&lease, &member, filter, limits).await?;
        let compared = corpus.len();
        let warnings = missing_vectors(&corpus, &lease);
        let mut groups = blocking(move || Ok(find(&corpus, limits))).await?;

        let total = groups.len();
        groups.truncate(request.limit.unwrap_or(cfg.duplicate_groups).min(cfg.max_k));
        Ok(DuplicatesResponse {
            project: id.clone(),
            groups,
            total,
            compared,
            warnings,
        })
    }
}

/// What the request compares: its filter over its scope, over the default of
/// code items only.
fn compared(project: &Project, request: &DuplicatesRequest) -> Result<SearchFilter> {
    let code = Lang::ALL.iter().copied().filter(|lang| lang.is_code());
    let items = SearchFilter {
        langs: code.collect(),
        kinds: ITEM_KINDS.to_vec(),
        ..SearchFilter::default()
    };
    let scoped = match &request.scope {
        Some(name) => items.layer(project.spec.scope(name)?),
        None => items,
    };
    Ok(scoped.layer(&request.filter))
}

/// The chunks to compare, read with their vectors in one pass.
///
/// The vectors come from the content-addressed cache, which every backend
/// fills, so a project whose vectors live in Qdrant answers the same way.
async fn load(
    lease: &Lease,
    member: &Arc<BucketHandle>,
    filter: CompiledFilter,
    limits: Limits,
) -> Result<Corpus> {
    let corpus = Corpus::new(filter, limits.lines, limits.chunks);
    member
        .bucket
        .fold_embedded_chunks(
            &lease.project.id,
            lease.recipe.as_str(),
            corpus,
            Corpus::add,
        )
        .await
}

fn find(corpus: &Corpus, limits: Limits) -> Vec<DuplicateGroup> {
    let pairs = scan::pairs(corpus, limits);
    group::group(corpus, &pairs)
}

fn missing_vectors(corpus: &Corpus, lease: &Lease) -> Vec<String> {
    match corpus.without_vector() {
        0 => Vec::new(),
        missing => vec![format!(
            "{missing} chunk(s) have no stored vector under model `{}` and were not compared; \
             run `findery sync -p {}`",
            lease.alias, lease.project.id
        )],
    }
}
