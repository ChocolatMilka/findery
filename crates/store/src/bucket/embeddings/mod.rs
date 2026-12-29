//! The vectors a bucket file holds.
//!
//! The [`cache`] holds every vector computed, the [`live`] set those of the chunks
//! a project has now. Both write one the same way: little-endian `f32`, end to end.

mod cache;
mod live;

use rusqlite::Row;

use findery_core::{Error, Result};

use super::sql::SqlResult;

/// Serializes a vector as little-endian `f32`.
pub fn vec_to_blob(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// Parses a little-endian `f32` blob back into a vector.
pub fn blob_to_vec(blob: &[u8]) -> Result<Vec<f32>> {
    if !blob.len().is_multiple_of(4) {
        return Err(Error::Store(format!(
            "vector blob of {} bytes is not f32-aligned",
            blob.len()
        )));
    }
    // `as_chunks` hands back the whole 4-byte groups and whatever tail is left
    // over; the alignment check above is what makes that tail empty.
    let (words, _) = blob.as_chunks::<4>();
    Ok(words.iter().copied().map(f32::from_le_bytes).collect())
}

/// Decodes the `vec` column straight from SQLite's own buffer.
fn read_vector(row: &Row<'_>) -> SqlResult<Vec<f32>> {
    let blob = row
        .get_ref("vec")?
        .as_blob()
        .map_err(rusqlite::Error::from)?;
    Ok(blob_to_vec(blob)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_blobs_round_trip() {
        let v = vec![1.0f32, -0.5, 0.25];
        let blob = vec_to_blob(&v);
        assert_eq!(blob_to_vec(&blob).expect("parse"), v);
        assert!(blob_to_vec(&[0u8; 3]).is_err());
    }
}
