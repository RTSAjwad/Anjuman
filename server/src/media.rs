//! Media serving — stage 12, Phase 5.
//!
//! Imported decks reference media inline (`<img src="…">`, `[sound:…]`). The
//! renderer rewrites those references to **signed, short-lived capability URLs**
//! (`/media/{id}?exp=…&sig=…`) — necessary because `<img>`/`<audio>` requests
//! cannot carry the bearer token. A valid, unexpired signature is the
//! authorization: URLs are issued per field render (see
//! [`crate::note_types::resolve_media_for_fields`]), only for media in the
//! caller's school.
//!
//! Bytes resolve from the gitignored media directory (`ANJUMAN_MEDIA_DIR`,
//! default `data/media`), keyed by the content-addressed `storage_path` written
//! at import. The handler supports `Range` requests and sets a long-lived
//! immutable cache header (content is addressed by SHA-256).

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

/// How long a signed media URL stays valid.
const TTL_SECS: i64 = 3600;

/// Directory under which media bytes are stored.
#[must_use]
pub fn media_dir() -> std::path::PathBuf {
    std::env::var("ANJUMAN_MEDIA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("data/media"))
}

fn secret() -> Vec<u8> {
    crate::auth::jwt_secret().into_bytes()
}

fn sign(id: i64, exp: i64) -> String {
    let mut mac = HmacSha256::new_from_slice(&secret()).expect("HMAC accepts any key length");
    mac.update(format!("{id}:{exp}").as_bytes());
    hex(&mac.finalize().into_bytes())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}

/// True if `sig` is a valid, unexpired signature for `(id, exp)`.
#[must_use]
pub fn verify(id: i64, exp: i64, sig: &str) -> bool {
    if exp < Utc::now().timestamp() {
        return false;
    }
    let Some(provided) = unhex(sig) else {
        return false;
    };
    let mut mac = HmacSha256::new_from_slice(&secret()).expect("HMAC accepts any key length");
    mac.update(format!("{id}:{exp}").as_bytes());
    // Constant-time comparison.
    mac.verify_slice(&provided).is_ok()
}

/// Build a signed capability URL for a media id (valid for [`TTL_SECS`]).
#[must_use]
pub fn signed_url(id: i64) -> String {
    let exp = Utc::now().timestamp() + TTL_SECS;
    format!("/media/{id}?exp={exp}&sig={}", sign(id, exp))
}

#[derive(Debug, serde::Deserialize)]
pub struct MediaQuery {
    exp: Option<i64>,
    sig: Option<String>,
}

/// `GET /media/{id}?exp=…&sig=…` — serve media bytes from a signed URL.
pub async fn get_media(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<MediaQuery>,
    headers: HeaderMap,
) -> Response {
    let (Some(exp), Some(sig)) = (q.exp, q.sig.as_deref()) else {
        return (StatusCode::FORBIDDEN, "missing media signature").into_response();
    };
    if !verify(id, exp, sig) {
        return (StatusCode::FORBIDDEN, "invalid or expired media signature").into_response();
    }

    let row: Option<(String, String)> =
        sqlx::query_as("SELECT mime, storage_path FROM media WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
    let Some((mime, storage_path)) = row else {
        return (StatusCode::NOT_FOUND, "media not found").into_response();
    };

    let data = match tokio::fs::read(media_dir().join(&storage_path)).await {
        Ok(d) => d,
        Err(_) => return (StatusCode::NOT_FOUND, "media file missing").into_response(),
    };

    let total = data.len();
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_range(s, total));

    let immutably_cache = "public, max-age=31536000, immutable";

    match range {
        Some((start, end)) => Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            )
            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
            .header(header::CACHE_CONTROL, immutably_cache)
            .body(Body::from(data[start..=end].to_vec()))
            .unwrap(),
        None => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, total.to_string())
            .header(header::CACHE_CONTROL, immutably_cache)
            .body(Body::from(data))
            .unwrap(),
    }
}

/// Parse a single-range `Range: bytes=…` header into an inclusive `(start, end)`.
/// Returns `None` for malformed/unsatisfiable ranges (the caller then serves the
/// full body, per HTTP's "ignore an invalid Range" guidance).
#[must_use]
pub fn parse_range(header: &str, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?.trim();
    // Only a single range is supported.
    let (start_s, end_s) = spec.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        // Suffix form: last N bytes.
        let n: usize = end_s.parse().ok()?;
        if n == 0 {
            return None;
        }
        let n = n.min(len);
        Some((len - n, len - 1))
    } else {
        let start: usize = start_s.parse().ok()?;
        if start >= len {
            return None;
        }
        let end = if end_s.is_empty() {
            len - 1
        } else {
            end_s.parse::<usize>().ok()?.min(len - 1)
        };
        if end < start {
            return None;
        }
        Some((start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_roundtrip_and_rejects_tampering() {
        let exp = Utc::now().timestamp() + 60;
        let sig = sign(7, exp);
        assert!(verify(7, exp, &sig));
        // Different id / exp / signature all fail.
        assert!(!verify(8, exp, &sig));
        assert!(!verify(7, exp + 1, &sig));
        assert!(!verify(7, exp, "deadbeef"));
        assert!(!verify(7, exp, "not-hex"));
    }

    #[test]
    fn expired_signature_is_rejected() {
        let exp = Utc::now().timestamp() - 1;
        let sig = sign(7, exp);
        assert!(!verify(7, exp, &sig));
    }

    #[test]
    fn parse_range_forms() {
        // Full range.
        assert_eq!(parse_range("bytes=0-9", 100), Some((0, 9)));
        // Open-ended.
        assert_eq!(parse_range("bytes=10-", 100), Some((10, 99)));
        // Suffix.
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 99)));
        // Clamped end.
        assert_eq!(parse_range("bytes=90-1000", 100), Some((90, 99)));
        // Invalid / unsatisfiable → None (serve full body).
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("bytes=5-2", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
        assert_eq!(parse_range("bytes=0-0", 0), None);
    }

    #[test]
    fn signed_url_contains_exp_and_sig() {
        let url = signed_url(42);
        assert!(url.starts_with("/media/42?exp="), "{url}");
        assert!(url.contains("&sig="), "{url}");
    }
}
