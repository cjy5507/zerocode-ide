//! Dense, embedding-backed memory recall — gated behind the `memory-embed`
//! feature (heavy: pulls fastembed + ort/ONNX Runtime). The default build never
//! compiles this module and stays lexical-only.
//!
//! [`DenseMemoryRetriever`] embeds each memory entry once with
//! MultilingualE5Small (384-d, `passage:`/`query:` prefixes) and ranks entries
//! by cosine similarity to the query. Entry embeddings are cached on disk
//! (`<global-project-memory>/.embcache.bin`) keyed by model id + a content signature, so
//! an unchanged index is never re-embedded.

use std::path::Path;
use std::sync::Mutex;

use core_types::{MemoryEntry, MemoryHit, MemoryRetriever};
use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Stable id for the embedding model — also the cache key, so switching models
/// invalidates a stale cache.
const MODEL_ID: &str = "multilingual-e5-small";

/// Cache file under the global memory store.
const EMBCACHE_FILE: &str = ".embcache.bin";

/// Dense retriever holding entry embeddings + the model behind a `Mutex`
/// (embedding the query needs `&mut TextEmbedding`, but `recall` is `&self`).
pub struct DenseMemoryRetriever {
    entries: Vec<MemoryEntry>,
    /// L2-normalized entry embeddings, parallel to `entries`.
    entry_embeddings: Vec<Vec<f32>>,
    model: Mutex<TextEmbedding>,
}

#[derive(Serialize, Deserialize)]
struct EmbeddingCache {
    model: String,
    signature: String,
    slugs: Vec<String>,
    embeddings: Vec<Vec<f32>>,
}

impl DenseMemoryRetriever {
    /// Build a dense retriever for `entries`, reusing cached embeddings under
    /// `memory_dir` when the content signature + model match, otherwise embedding
    /// the entries and refreshing the cache. `memory_dir` is the committed
    /// global project memory directory (the cache is machine-local state).
    ///
    /// # Errors
    /// Returns the model/embedding error as a string if the model cannot load or
    /// embedding fails.
    pub fn new(entries: Vec<MemoryEntry>, memory_dir: &Path) -> Result<Self, String> {
        let mut model = build_model()?;

        let signature = content_signature(&entries);
        let cache_path = memory_dir.join(EMBCACHE_FILE);
        let entry_embeddings = match load_cache(&cache_path, &signature, &entries) {
            Some(cached) => cached,
            None => {
                let embeddings = embed_passages(&mut model, &entries)?;
                store_cache(&cache_path, &signature, &entries, &embeddings);
                embeddings
            }
        };

        Ok(Self {
            entries,
            entry_embeddings,
            model: Mutex::new(model),
        })
    }

    /// Embed `query`, recovering from a poisoned lock by REBUILDING the model
    /// rather than reusing possibly-torn ONNX state. Returns `None` (degrading
    /// this recall) when no healthy model is available — it never embeds on a
    /// corrupt session.
    fn embed_query(&self, query: &str) -> Option<Vec<f32>> {
        let mut model = match self.model.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // A prior recall panicked mid-embed and poisoned the lock. The
                // ONNX session may hold torn internal state, so do NOT embed on
                // it: rebuild a fresh model in place. Clear the poison ONLY after
                // a healthy model is installed — if the rebuild fails we leave the
                // lock poisoned and degrade this recall, so the next recall
                // retries the rebuild instead of silently embedding on a corrupt
                // session. Runs in `spawn_blocking` (off the render loop) and only
                // after an exceptional panic — never on the hot path.
                let mut guard = poisoned.into_inner();
                let Ok(fresh) = build_model() else {
                    return None;
                };
                *guard = fresh;
                self.model.clear_poison();
                guard
            }
        };
        match model.embed(vec![as_query(query)], None) {
            Ok(mut vectors) => vectors.pop(),
            Err(_) => None,
        }
    }
}

/// Minimum cosine similarity for a dense embedding hit.
///
/// Acts as a conservative positive floor that filters non-finite, opposite,
/// orthogonal, and near-zero vectors before RRF rank-only promotion without
/// risking rejection of cross-lingual or synonym matches across embedding
/// models (mirrors `OpenClaw` `minScore` / Mem0 `threshold`).
pub(crate) const MIN_DENSE_COSINE_SIMILARITY: f32 = 0.25;

impl MemoryRetriever for DenseMemoryRetriever {
    fn recall(&self, query: &str, k: usize) -> Vec<MemoryHit> {
        if k == 0 || self.entries.is_empty() {
            return Vec::new();
        }
        let Some(mut query_vector) = self.embed_query(query) else {
            return Vec::new();
        };
        l2_normalize(&mut query_vector);
        rank_dense_entries(&query_vector, &self.entries, &self.entry_embeddings, k)
    }
}

fn rank_dense_entries(
    query_vector: &[f32],
    entries: &[MemoryEntry],
    embeddings: &[Vec<f32>],
    k: usize,
) -> Vec<MemoryHit> {
    if k == 0 || entries.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<MemoryHit> = entries
        .iter()
        .zip(embeddings)
        .filter_map(|(entry, embedding)| {
            // Both vectors are L2-normalized, so the dot product is cosine.
            let cosine = dot(query_vector, embedding);
            if !cosine.is_finite() || cosine < MIN_DENSE_COSINE_SIMILARITY {
                return None;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let score = (cosine.min(1.0) * 10_000.0) as u32;
            Some(MemoryHit {
                entry: entry.clone(),
                score,
            })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.entry.slug.cmp(&b.entry.slug))
    });
    hits.truncate(k);
    hits
}

/// Build the embedding model. Shared by [`DenseMemoryRetriever::new`] and the
/// poison-recovery path in `recall`, so both construct it identically.
fn build_model() -> Result<TextEmbedding, String> {
    TextEmbedding::try_new(
        InitOptions::new(EmbeddingModel::MultilingualE5Small).with_show_download_progress(false),
    )
    .map_err(|error| error.to_string())
}

/// E5 models are trained with `passage:`/`query:` prefixes; keep them.
fn as_query(text: &str) -> String {
    format!("query: {text}")
}

fn as_passage(entry: &MemoryEntry) -> String {
    format!("passage: {} {} {}", entry.slug, entry.path, entry.summary)
}

fn embed_passages(
    model: &mut TextEmbedding,
    entries: &[MemoryEntry],
) -> Result<Vec<Vec<f32>>, String> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let passages: Vec<String> = entries.iter().map(as_passage).collect();
    let mut embeddings = model.embed(passages, None).map_err(|e| e.to_string())?;
    for vector in &mut embeddings {
        l2_normalize(vector);
    }
    Ok(embeddings)
}

/// Content signature over the entries (slug + summary), so any index edit
/// invalidates the cache without depending on filesystem mtimes.
fn content_signature(entries: &[MemoryEntry]) -> String {
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.slug.as_bytes());
        hasher.update([0x1f]);
        hasher.update(entry.summary.as_bytes());
        hasher.update([0x1e]);
    }
    format!("{:x}", hasher.finalize())
}

/// Load cached embeddings only when the model, content signature, and slug set
/// all match — otherwise the cache is stale and ignored.
fn load_cache(path: &Path, signature: &str, entries: &[MemoryEntry]) -> Option<Vec<Vec<f32>>> {
    let bytes = std::fs::read(path).ok()?;
    let cache: EmbeddingCache = serde_json::from_slice(&bytes).ok()?;
    let slugs: Vec<&str> = entries.iter().map(|entry| entry.slug.as_str()).collect();
    if cache.model == MODEL_ID
        && cache.signature == signature
        && cache.slugs == slugs
        && cache.embeddings.len() == entries.len()
    {
        Some(cache.embeddings)
    } else {
        None
    }
}

fn store_cache(path: &Path, signature: &str, entries: &[MemoryEntry], embeddings: &[Vec<f32>]) {
    let cache = EmbeddingCache {
        model: MODEL_ID.to_string(),
        signature: signature.to_string(),
        slugs: entries.iter().map(|entry| entry.slug.clone()).collect(),
        embeddings: embeddings.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&cache) {
        let _ = std::fs::write(path, bytes);
    }
}

fn l2_normalize(vector: &mut [f32]) {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in vector {
            *value /= norm;
        }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::{rank_dense_entries, MIN_DENSE_COSINE_SIMILARITY};
    use core_types::MemoryEntry;

    fn entry(slug: &str) -> MemoryEntry {
        MemoryEntry {
            slug: slug.to_string(),
            path: format!("{slug}.md"),
            summary: format!("summary for {slug}"),
        }
    }

    #[test]
    fn rank_dense_entries_drops_orthogonal_negative_nan_and_below_floor_vectors() {
        let query = vec![1.0_f32, 0.0_f32];
        let below = MIN_DENSE_COSINE_SIMILARITY - 0.01;
        let below_y = (1.0 - below * below).sqrt();
        let entries = vec![
            entry("orthogonal"),
            entry("negative"),
            entry("nan"),
            entry("below-floor"),
            entry("zero-query-like"),
        ];
        let embeddings = vec![
            vec![0.0_f32, 1.0_f32],
            vec![-0.9_f32, 0.0_f32],
            vec![f32::NAN, 0.0_f32],
            vec![below, below_y],
            vec![0.0_f32, 0.0_f32],
        ];

        assert!(rank_dense_entries(&query, &entries, &embeddings, 5).is_empty());
    }

    #[test]
    fn rank_dense_entries_ranks_above_floor_entries_by_cosine_and_slug() {
        let query = vec![1.0_f32, 0.0_f32];
        let entries = vec![entry("mid"), entry("tie-b"), entry("tie-a"), entry("low")];
        let embeddings = vec![
            vec![0.5_f32, (1.0_f32 - 0.25).sqrt()],
            vec![0.8_f32, 0.6_f32],
            vec![0.8_f32, 0.6_f32],
            vec![0.25_f32, (1.0_f32 - 0.0625).sqrt()],
        ];

        let hits = rank_dense_entries(&query, &entries, &embeddings, 3);
        let slugs: Vec<&str> = hits.iter().map(|hit| hit.entry.slug.as_str()).collect();
        assert_eq!(slugs, vec!["tie-a", "tie-b", "mid"]);
        assert_eq!(hits[0].score, 8_000);
        assert_eq!(hits[2].score, 5_000);
    }
}
