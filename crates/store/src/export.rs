//! Vector export: take the index somewhere else.
//!
//! INTENT: an index you cannot get out of is a lock-in. Export reads the
//! bucket — chunks plus the content-addressed cache — so it works identically
//! whichever vector backend is live, and it writes plain formats any tool can
//! read: JSONL for a one-shot load, or a raw `float32` matrix plus sidecar
//! metadata for `numpy.fromfile` and friends.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};

use findery_core::ids::ProjectId;
use findery_core::model::Chunk;
use findery_core::{Error, Result};

use crate::bucket::{Bucket, vec_to_blob};

/// On-disk shape of an export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// One JSON object per line, vector inlined.
    #[default]
    Jsonl,
    /// A single JSON array. Convenient, but loads whole into memory.
    Json,
    /// `vectors.f32` (row-major little-endian) + `meta.jsonl` + `manifest.json`.
    /// The compact option: 4 bytes per float, loadable with one `fromfile`.
    Binary,
}

impl ExportFormat {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "jsonl" | "ndjson" => Ok(Self::Jsonl),
            "json" => Ok(Self::Json),
            "binary" | "f32" | "npy" | "raw" => Ok(Self::Binary),
            other => Err(Error::Invalid(format!(
                "unknown export format `{other}`; expected jsonl, json or binary"
            ))),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jsonl => "jsonl",
            Self::Json => "json",
            Self::Binary => "binary",
        }
    }
}

// The report is wire vocabulary: defined in L0 so the Rust client can decode it
// without depending on this crate.
pub use findery_core::api::ExportReport;

/// Sidecar written next to a binary export.
#[derive(Serialize)]
struct Manifest<'a> {
    project: &'a str,
    model: &'a str,
    recipe: &'a str,
    dim: usize,
    count: u64,
    dtype: &'static str,
    layout: &'static str,
    normalized: bool,
    metric: &'static str,
}

impl<'a> Manifest<'a> {
    fn new(project: &'a ProjectId, model: &'a str, recipe: &'a str, totals: &Totals) -> Self {
        Self {
            project: project.as_str(),
            model,
            recipe,
            dim: totals.dim,
            count: totals.vectors,
            dtype: "float32",
            layout: "row-major",
            normalized: true,
            metric: "cosine",
        }
    }
}

/// Chunks whose vectors are in RAM at once during an export.
const EXPORT_BATCH: usize = 512;

/// Exports one project's vectors and metadata into `dest_dir/<project>/`.
pub async fn export_project(
    bucket: &Bucket,
    project: &ProjectId,
    recipe: &str,
    model: &str,
    format: ExportFormat,
    dest_dir: &Path,
) -> Result<ExportReport> {
    let chunks = bucket.all_chunks(project).await?;
    let dir = dest_dir.join(project.as_str());
    tokio::fs::create_dir_all(&dir).await?;

    let mut output = Output::create(format, &dir).await?;
    let mut totals = Totals::default();
    for batch in chunks.chunks(EXPORT_BATCH) {
        let hashes = batch.iter().map(|c| c.content_hash.clone()).collect();
        let vectors = bucket.cached_vectors(recipe, hashes).await?;
        write_batch(&mut output, &mut totals, batch, &vectors).await?;
    }
    let files = match output {
        Output::Json(json) => json.finish().await?,
        Output::Binary(binary) => {
            let manifest = Manifest::new(project, model, recipe, &totals);
            binary.finish(&dir, &manifest).await?
        }
    };

    Ok(ExportReport {
        project: project.to_string(),
        format: format.as_str().to_string(),
        directory: dir.display().to_string(),
        files,
        chunks: chunks.len() as u64,
        vectors: totals.vectors,
        dim: totals.dim,
        bytes: totals.bytes,
    })
}

#[derive(Default)]
struct Totals {
    vectors: u64,
    dim: usize,
    bytes: u64,
}

async fn write_batch(
    output: &mut Output,
    totals: &mut Totals,
    batch: &[Chunk],
    vectors: &HashMap<String, Vec<f32>>,
) -> Result<()> {
    for chunk in batch {
        // A chunk not embedded under this recipe is left out of the export.
        let Some(vector) = vectors.get(chunk.content_hash.as_str()) else {
            continue;
        };
        totals.bytes += match output {
            Output::Json(json) => json.write(chunk, vector).await?,
            Output::Binary(binary) => binary.write(chunk, vector).await?,
        };
        totals.vectors += 1;
        totals.dim = vector.len();
    }
    Ok(())
}

/// The files being written. `write` returns the bytes a row took, `finish` the
/// names of the files.
enum Output {
    Json(JsonOutput),
    Binary(BinaryOutput),
}

impl Output {
    async fn create(format: ExportFormat, dir: &Path) -> Result<Self> {
        Ok(match format {
            ExportFormat::Jsonl => {
                Self::Json(JsonOutput::create(dir, "vectors.jsonl", JSON_LINES).await?)
            }
            ExportFormat::Json => {
                Self::Json(JsonOutput::create(dir, "vectors.json", JSON_ARRAY).await?)
            }
            ExportFormat::Binary => Self::Binary(BinaryOutput::create(dir).await?),
        })
    }
}

/// What surrounds the rows of a JSON file.
struct Layout {
    open: &'static str,
    between: &'static str,
    row_end: &'static str,
    close: &'static str,
}

const JSON_LINES: Layout = Layout {
    open: "",
    between: "",
    row_end: "\n",
    close: "",
};

const JSON_ARRAY: Layout = Layout {
    open: "[\n",
    between: ",\n",
    row_end: "",
    close: "\n]\n",
};

struct JsonOutput {
    name: &'static str,
    file: BufWriter<File>,
    layout: Layout,
    /// Written before the next row: `between`, except ahead of the first one.
    separator: &'static str,
}

impl JsonOutput {
    async fn create(dir: &Path, name: &'static str, layout: Layout) -> Result<Self> {
        let mut file = create_file(dir, name).await?;
        file.write_all(layout.open.as_bytes()).await?;
        Ok(Self {
            name,
            file,
            layout,
            separator: "",
        })
    }

    async fn write(&mut self, chunk: &Chunk, vector: &[f32]) -> Result<u64> {
        let json = serde_json::to_string(&Record::new(chunk, vector))?;
        let row = [self.separator, &json, self.layout.row_end].concat();
        self.file.write_all(row.as_bytes()).await?;
        self.separator = self.layout.between;
        Ok(row.len() as u64)
    }

    async fn finish(mut self) -> Result<Vec<String>> {
        self.file.write_all(self.layout.close.as_bytes()).await?;
        self.file.flush().await?;
        Ok(vec![self.name.into()])
    }
}

/// Raw vectors, one metadata line per vector in the same order, and the manifest
/// that says how to read them.
struct BinaryOutput {
    vectors: BufWriter<File>,
    meta: BufWriter<File>,
    /// Width of the rows, set by the first.
    dim: Option<usize>,
}

impl BinaryOutput {
    async fn create(dir: &Path) -> Result<Self> {
        Ok(Self {
            vectors: create_file(dir, "vectors.f32").await?,
            meta: create_file(dir, "meta.jsonl").await?,
            dim: None,
        })
    }

    async fn write(&mut self, chunk: &Chunk, vector: &[f32]) -> Result<u64> {
        // The file is a matrix: one row of another width shifts all the next.
        let (dim, expected) = (vector.len(), *self.dim.get_or_insert(vector.len()));
        if dim != expected {
            return Err(Error::Store(format!(
                "chunk {} has {dim} dimensions, expected {expected}",
                chunk.id
            )));
        }

        let raw = vec_to_blob(vector);
        self.vectors.write_all(&raw).await?;
        let meta = serde_json::to_string(&Record::new(chunk, &[]))?;
        self.meta.write_all(meta.as_bytes()).await?;
        self.meta.write_all(b"\n").await?;
        Ok(raw.len() as u64)
    }

    async fn finish(mut self, dir: &Path, manifest: &Manifest<'_>) -> Result<Vec<String>> {
        self.vectors.flush().await?;
        self.meta.flush().await?;
        let json = serde_json::to_vec_pretty(manifest)?;
        tokio::fs::write(dir.join("manifest.json"), json).await?;
        Ok(vec![
            "vectors.f32".into(),
            "meta.jsonl".into(),
            "manifest.json".into(),
        ])
    }
}

async fn create_file(dir: &Path, name: &str) -> Result<BufWriter<File>> {
    Ok(BufWriter::new(File::create(dir.join(name)).await?))
}

/// One exported row. `vector` is skipped when empty so the binary sidecar stays
/// metadata-only.
#[derive(Serialize)]
struct Record<'a> {
    id: &'a str,
    path: &'a str,
    lang: &'a str,
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    breadcrumb: &'a Option<String>,
    start_line: u32,
    end_line: u32,
    content_hash: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "<[f32]>::is_empty")]
    vector: &'a [f32],
}

impl<'a> Record<'a> {
    fn new(chunk: &'a Chunk, vector: &'a [f32]) -> Self {
        Self {
            id: chunk.id.as_str(),
            path: &chunk.path,
            lang: chunk.lang.as_str(),
            kind: chunk.kind.as_str(),
            symbol: &chunk.symbol,
            breadcrumb: &chunk.breadcrumb,
            start_line: chunk.start_line,
            end_line: chunk.end_line,
            content_hash: chunk.content_hash.as_str(),
            text: &chunk.text,
            vector,
        }
    }
}

#[cfg(test)]
mod tests {
    use findery_core::ids::{ChunkId, ContentHash};
    use findery_core::model::{ChunkKind, Lang};

    use super::*;
    use crate::test_support::project;

    async fn seeded() -> (Bucket, ProjectId, tempfile::TempDir) {
        let cat = Bucket::open_in_memory().expect("bucket");
        let demo = project("demo");
        cat.put_project(&demo).await.expect("project");
        let p = demo.id;

        let text = "fn main() {}";
        let hash = ContentHash::of(text.as_bytes());
        let chunk = Chunk {
            id: ChunkId::derive(&p, "src/main.rs", 0),
            project: p.clone(),
            path: "src/main.rs".into(),
            lang: Lang::Rust,
            ordinal: 0,
            kind: ChunkKind::Function,
            symbol: Some("main".into()),
            breadcrumb: None,
            start_line: 1,
            end_line: 1,
            content_hash: hash.clone(),
            text: text.into(),
        };
        cat.replace_file_chunks(&p, "src/main.rs", vec![chunk])
            .await
            .expect("chunks");
        cat.put_cached_vectors("r:4", vec![(hash, vec![0.5, 0.5, 0.5, 0.5])])
            .await
            .expect("cache");
        (cat, p, tempfile::tempdir().expect("tempdir"))
    }

    #[tokio::test]
    async fn jsonl_export_carries_metadata_and_vectors() {
        let (cat, p, dir) = seeded().await;
        let report = export_project(&cat, &p, "r:4", "m", ExportFormat::Jsonl, dir.path())
            .await
            .expect("export");
        assert_eq!(report.vectors, 1);
        assert_eq!(report.dim, 4);

        let body =
            std::fs::read_to_string(dir.path().join("demo/vectors.jsonl")).expect("read back");
        let row: serde_json::Value = serde_json::from_str(body.trim()).expect("parse");
        assert_eq!(row["path"], "src/main.rs");
        assert_eq!(row["vector"].as_array().expect("vector").len(), 4);
    }

    #[tokio::test]
    async fn json_exports_parse_whatever_their_number_of_rows() {
        let (cat, p, dir) = seeded().await;
        let mut second = cat.all_chunks(&p).await.expect("chunks").remove(0);
        second.id = ChunkId::derive(&p, "src/lib.rs", 0);
        second.path = "src/lib.rs".into();
        cat.replace_file_chunks(&p, "src/lib.rs", vec![second])
            .await
            .expect("chunks");

        for (recipe, rows) in [("r:4", 2), ("other:4", 0)] {
            for format in [ExportFormat::Json, ExportFormat::Jsonl] {
                export_project(&cat, &p, recipe, "m", format, dir.path())
                    .await
                    .expect("export");
            }
            let read = |name: &str| {
                std::fs::read_to_string(dir.path().join("demo").join(name)).expect("read back")
            };
            let array: Vec<serde_json::Value> =
                serde_json::from_str(&read("vectors.json")).expect("one array");
            assert_eq!(array.len(), rows);
            assert_eq!(read("vectors.jsonl").lines().count(), rows);
        }
    }

    #[tokio::test]
    async fn binary_export_writes_a_loadable_matrix_and_manifest() {
        let (cat, p, dir) = seeded().await;
        let report = export_project(&cat, &p, "r:4", "qwen3", ExportFormat::Binary, dir.path())
            .await
            .expect("export");
        assert_eq!(report.files.len(), 3);

        let raw = std::fs::read(dir.path().join("demo/vectors.f32")).expect("matrix");
        assert_eq!(raw.len(), 4 * 4, "one row of four float32");

        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("demo/manifest.json")).expect("manifest"),
        )
        .expect("parse");
        assert_eq!(manifest["dim"], 4);
        assert_eq!(manifest["dtype"], "float32");
        assert_eq!(manifest["model"], "qwen3");

        // Metadata sidecar must not duplicate the vectors.
        let meta = std::fs::read_to_string(dir.path().join("demo/meta.jsonl")).expect("meta");
        assert!(!meta.contains("\"vector\""));
    }

    #[tokio::test]
    async fn a_chunk_with_no_cached_vector_is_reported_not_invented() {
        let (cat, p, dir) = seeded().await;
        // A recipe nothing was embedded under.
        let report = export_project(&cat, &p, "other:4", "m", ExportFormat::Jsonl, dir.path())
            .await
            .expect("export");
        assert_eq!(report.chunks, 1);
        assert_eq!(report.vectors, 0);
    }

    #[test]
    fn format_parsing_refuses_the_unknown() {
        assert_eq!(
            ExportFormat::parse("JSONL").expect("parse"),
            ExportFormat::Jsonl
        );
        assert_eq!(
            ExportFormat::parse("npy").expect("parse"),
            ExportFormat::Binary
        );
        assert!(ExportFormat::parse("parquet").is_err());
    }
}
