//! Pre-tokenized flat binary inverted index (`*.inv.bin`) for O(log T) sub-millisecond BM25 queries.
//! Zero external dependencies, zero JSON parsing, zero per-document tokenization on hot Turn-1 calls!
//!
//! Layout (little-endian):
//!   Header (28 bytes):
//!     magic: [u8; 4] = *b"HSI1"
//!     fetched_at: u64
//!     total_server: u32
//!     avg_len: f32
//!     num_docs: u32
//!     num_terms: u32
//!   DocTable (num_docs * 16 bytes):
//!     text_off: u32, text_len: u32, date_days: i32, doc_len: u16, proof_count: u16
//!   TermTable (num_terms * 16 bytes, sorted ascending by hash):
//!     hash: u64, df: u32, post_off: u32 (index into Postings array, NOT byte offset)
//!     (postings count for term i is next_post_off - post_off, with sentinel u32 at end!)
//!   PostingsSentinel: u32 (total postings count)
//!   Postings (total_postings * 6 bytes):
//!     doc_id: u32, tf: u16
//!   TextBlob (remaining bytes):
//!     concatenated UTF-8 item texts

use crate::rank::{
    bound_recall_query, parse_ymd_days, tokenize_doc_terms, tokenize_query_weights, MemoryItem,
    RankResult,
};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MAGIC: &[u8; 4] = b"HSI1";
const HEADER_SIZE: usize = 28;

/// 64-bit FNV-1a hash for compact fixed-width sorted term lookup table.
#[inline]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn build_binary_index(
    items: &[MemoryItem],
    fetched_at: u64,
    total_server: u32,
) -> Vec<u8> {
    let num_docs = items.len();
    let mut text_blob = Vec::with_capacity(num_docs * 220);
    let mut doc_meta: Vec<(u32, u32, i32, u16, u16)> = Vec::with_capacity(num_docs);
    let mut term_postings: HashMap<u64, Vec<(u32, u16)>> = HashMap::with_capacity(num_docs * 16);
    let mut total_len: usize = 0;

    for (doc_id, it) in items.iter().enumerate() {
        let text_off = text_blob.len() as u32;
        text_blob.extend_from_slice(it.text.as_bytes());
        let text_len = it.text.len() as u32;
        let date_days = parse_ymd_days(&it.date).unwrap_or(i32::MIN as i64) as i32;
        let (counts, d_len) = tokenize_doc_terms(&it.text, &it.entities);
        total_len += d_len;
        let doc_len_u16 = d_len.min(u16::MAX as usize) as u16;
        let proof_u16 = it.proof_count.min(u16::MAX as u64) as u16;
        doc_meta.push((text_off, text_len, date_days, doc_len_u16, proof_u16));

        for (tok, tf) in counts {
            let h = fnv1a_64(tok.as_bytes());
            term_postings
                .entry(h)
                .or_default()
                .push((doc_id as u32, tf.min(u16::MAX as u32) as u16));
        }
    }

    let avg_len = (total_len as f32) / (num_docs.max(1) as f32);
    let mut terms: Vec<(u64, Vec<(u32, u16)>)> = term_postings.into_iter().collect();
    terms.sort_unstable_by_key(|(h, _)| *h);

    let num_terms = terms.len();
    let total_postings: usize = terms.iter().map(|(_, p)| p.len()).sum();

    let total_bytes = HEADER_SIZE
        + num_docs * 16
        + num_terms * 16
        + 4
        + total_postings * 6
        + text_blob.len();
    let mut buf = Vec::with_capacity(total_bytes);

    // Header (28 bytes)
    buf.extend_from_slice(MAGIC);
    buf.extend_from_slice(&fetched_at.to_le_bytes());
    buf.extend_from_slice(&total_server.to_le_bytes());
    buf.extend_from_slice(&avg_len.to_le_bytes());
    buf.extend_from_slice(&(num_docs as u32).to_le_bytes());
    buf.extend_from_slice(&(num_terms as u32).to_le_bytes());

    // DocTable (num_docs * 16)
    for (off, len, ddays, dlen, proof) in doc_meta {
        buf.extend_from_slice(&off.to_le_bytes());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&ddays.to_le_bytes());
        buf.extend_from_slice(&dlen.to_le_bytes());
        buf.extend_from_slice(&proof.to_le_bytes());
    }

    // TermTable (num_terms * 16)
    let mut post_cursor: u32 = 0;
    for (h, posts) in &terms {
        buf.extend_from_slice(&h.to_le_bytes());
        buf.extend_from_slice(&(posts.len() as u32).to_le_bytes());
        buf.extend_from_slice(&post_cursor.to_le_bytes());
        post_cursor += posts.len() as u32;
    }
    // Sentinel (4 bytes)
    buf.extend_from_slice(&post_cursor.to_le_bytes());

    // Postings (total_postings * 6)
    for (_, posts) in &terms {
        for &(doc_id, tf) in posts {
            buf.extend_from_slice(&doc_id.to_le_bytes());
            buf.extend_from_slice(&tf.to_le_bytes());
        }
    }

    // TextBlob
    buf.extend_from_slice(&text_blob);
    buf
}

pub fn write_binary_index_atomic(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension(format!("bin.{}.tmp", std::process::id()));
    if let Ok(mut f) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
    {
        if f.write_all(bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
            return;
        }
    }
    let _ = fs::remove_file(&tmp);
}

#[inline]
fn r_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn r_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn r_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
#[inline]
fn r_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

pub struct BinIndexMeta {
    pub fetched_at: u64,
    pub total_server: usize,
    pub num_docs: usize,
}

pub fn read_bin_header(data: &[u8]) -> Option<BinIndexMeta> {
    if data.len() < HEADER_SIZE || &data[0..4] != MAGIC {
        return None;
    }
    let fetched_at = r_u64(data, 4);
    let total_server = r_u32(data, 12) as usize;
    let num_docs = r_u32(data, 20) as usize;
    let num_terms = r_u32(data, 24) as usize;
    let sentinel_off = HEADER_SIZE + num_docs * 16 + num_terms * 16;
    if data.len() < sentinel_off + 4 {
        return None;
    }
    let total_postings = r_u32(data, sentinel_off) as usize;
    let text_base = sentinel_off + 4 + total_postings * 6;
    if data.len() < text_base {
        return None;
    }
    Some(BinIndexMeta {
        fetched_at,
        total_server,
        num_docs,
    })
}

pub fn query_binary_index(
    data: &[u8],
    query: &str,
    max_tokens: usize,
    max_query_chars: usize,
    top_k: usize,
    now_epoch_secs: u64,
) -> Option<(RankResult, BinIndexMeta)> {
    let meta = read_bin_header(data)?;
    let num_docs = meta.num_docs;
    let avg_len = f32::from_le_bytes([data[16], data[17], data[18], data[19]]) as f64;
    let num_terms = r_u32(data, 24) as usize;
    let docs_base = HEADER_SIZE;
    let terms_base = docs_base + num_docs * 16;
    let sentinel_off = terms_base + num_terms * 16;
    let total_postings = r_u32(data, sentinel_off) as usize;
    let post_base = sentinel_off + 4;
    let text_base = post_base + total_postings * 6;

    if num_docs == 0 {
        return Some((
            RankResult {
                bullets: Vec::new(),
                top_score: 0.0,
                strong_matches: 0,
            },
            meta,
        ));
    }

    let q_bounded = bound_recall_query(query, Some(max_query_chars));
    let q_weights = tokenize_query_weights(&q_bounded);
    if q_weights.is_empty() {
        return Some((
            RankResult {
                bullets: Vec::new(),
                top_score: 0.0,
                strong_matches: 0,
            },
            meta,
        ));
    }

    let k1 = 1.2f64;
    let b = 0.7f64;
    let n_f = num_docs as f64;
    let avg_l = avg_len.max(1.0);

    // Sparse score accumulator indexed by doc_id (only allocates touches!)
    let mut scores = vec![0.0f64; num_docs];
    let mut strongs = vec![0u16; num_docs];
    let mut touched: Vec<usize> = Vec::with_capacity(64);

    for (tok, qw, is_strong) in &q_weights {
        let target = fnv1a_64(tok.as_bytes());
        // Binary search TermTable
        let mut lo = 0usize;
        let mut hi = num_terms;
        let mut found = None;
        while lo < hi {
            let mid = (lo + hi) >> 1;
            let h = r_u64(data, terms_base + mid * 16);
            if h < target {
                lo = mid + 1;
            } else if h > target {
                hi = mid;
            } else {
                found = Some(mid);
                break;
            }
        }
        let Some(t_idx) = found else { continue };
        let t_off = terms_base + t_idx * 16;
        let df = r_u32(data, t_off + 8).max(1) as f64;
        let p_start = r_u32(data, t_off + 12) as usize;
        let p_end = if t_idx + 1 < num_terms {
            r_u32(data, terms_base + (t_idx + 1) * 16 + 12) as usize
        } else {
            total_postings
        };
        if p_end > total_postings || p_start > p_end {
            continue;
        }
        let idf = (1.0 + (n_f - df + 0.5) / (df + 0.5)).ln();
        let coeff = qw * idf * (k1 + 1.0);

        for pi in p_start..p_end {
            let po = post_base + pi * 6;
            let doc_id = r_u32(data, po) as usize;
            let tf = r_u16(data, po + 4) as f64;
            if doc_id >= num_docs {
                continue;
            }
            if scores[doc_id] == 0.0 {
                touched.push(doc_id);
            }
            let d_len = r_u16(data, docs_base + doc_id * 16 + 12) as f64;
            let dl_norm = k1 * (1.0 - b + b * d_len / avg_l);
            scores[doc_id] += coeff * (tf / (tf + dl_norm));
            if *is_strong {
                strongs[doc_id] = strongs[doc_id].saturating_add(1);
            }
        }
    }

    let now_days = (now_epoch_secs / 86400) as i64;
    let mut ranked: Vec<(usize, f64, usize)> = Vec::with_capacity(touched.len());
    for doc_id in touched {
        let mut s = scores[doc_id];
        let d_days = r_i32(data, docs_base + doc_id * 16 + 8);
        if d_days != i32::MIN {
            let age_days = (now_days - d_days as i64).max(0) as f64;
            s *= 1.0 + 0.08 * (-age_days / 30.0).exp();
        }
        ranked.push((doc_id, s, strongs[doc_id] as usize));
    }
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let read_doc_text = |doc_id: usize| -> Option<String> {
        let d_off = docs_base + doc_id * 16;
        let t_off = r_u32(data, d_off) as usize;
        let t_len = r_u32(data, d_off + 4) as usize;
        let proof = r_u16(data, d_off + 14);
        let slice = data.get(text_base + t_off..text_base + t_off + t_len)?;
        let txt = std::str::from_utf8(slice).ok()?;
        if proof > 0 {
            Some(format!("{} (sources: {})", txt, proof))
        } else {
            Some(txt.to_string())
        }
    };

    let mut bullets = Vec::with_capacity(top_k);
    let mut tok_cost = 0usize;
    for &(doc_id, _, _) in &ranked {
        let Some(text) = read_doc_text(doc_id) else {
            continue;
        };
        let est = ((text.chars().count() as f64) / 2.8).ceil() as usize;
        if !bullets.is_empty() && tok_cost + est > max_tokens {
            break;
        }
        bullets.push(text);
        tok_cost += est;
        if bullets.len() >= top_k {
            break;
        }
    }

    if bullets.is_empty() {
        let mut fb_tok = 0usize;
        for doc_id in 0..num_docs.min(6) {
            let Some(text) = read_doc_text(doc_id) else {
                continue;
            };
            let est = ((text.chars().count() as f64) / 2.8).ceil() as usize;
            if !bullets.is_empty() && fb_tok + est > max_tokens {
                break;
            }
            bullets.push(text);
            fb_tok += est;
        }
    }

    Some((
        RankResult {
            bullets,
            top_score: ranked.first().map(|r| r.1).unwrap_or(0.0),
            strong_matches: ranked.first().map(|r| r.2).unwrap_or(0),
        },
        meta,
    ))
}
