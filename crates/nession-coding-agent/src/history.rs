use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{HistoryPage, HistoryQuery, HistoryScope, HistorySnapshot, Refusal, SessionRef};

/// The client selects a context or an opaque ID. Only the owning Agent can
/// map either to an authorized storage namespace.
#[derive(Clone, Copy)]
pub enum HistorySelector<'a> {
    Default,
    Session(&'a SessionRef),
    Explicit(&'a str),
}

#[async_trait::async_trait]
pub trait HistoryScopeResolver: Send + Sync {
    /// Resolve from the current execution profile and storage authorization.
    /// The returned identity must survive runtime exit and Agent restart.
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal>;
}

const MAX_PAGE_ITEMS: u16 = 200;
const MAX_PAGE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_SNAPSHOT_ITEMS: usize = 10_000;
const MAX_CURSOR_BYTES: usize = 256;

#[derive(Serialize, Deserialize)]
struct Cursor {
    snapshot: [u8; 32],
    offset: usize,
}

pub(crate) fn validate_limit(limit: Option<u16>, default: u16) -> Result<usize, Refusal> {
    match limit.unwrap_or(default) {
        limit @ 1..=MAX_PAGE_ITEMS => Ok(limit.into()),
        _ => Err(Refusal::InvalidArgument),
    }
}

fn offset(encoded: Option<&str>, snapshot: [u8; 32], length: usize) -> Result<usize, Refusal> {
    let Some(value) = encoded else { return Ok(0) };
    if value.len() > MAX_CURSOR_BYTES {
        return Err(Refusal::StaleCursor);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| Refusal::StaleCursor)?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| Refusal::StaleCursor)?;
    if cursor.snapshot != snapshot || cursor.offset == 0 || cursor.offset >= length {
        return Err(Refusal::StaleCursor);
    }
    Ok(cursor.offset)
}

pub(crate) fn page(
    query: &HistoryQuery,
    mut snapshot: HistorySnapshot,
) -> Result<HistoryPage, Refusal> {
    let limit = validate_limit(query.limit, 20)?;
    if snapshot.items.len() > MAX_SNAPSHOT_ITEMS || snapshot.generation.is_empty() {
        return Err(Refusal::BackendError);
    }

    if snapshot.items.iter().any(|row| {
        row.conversation_ref.scope != query.scope
            || row.conversation_ref.provider_conversation_id.is_empty()
    }) {
        return Err(Refusal::BackendError);
    }

    if let Some(cwd) = &query.cwd {
        snapshot.items.retain(|item| item.cwd.as_ref() == Some(cwd));
    }
    snapshot.items.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| a.conversation_ref.cmp(&b.conversation_ref))
    });

    let (items, next_cursor) = window(
        snapshot.items,
        query.cursor.as_deref(),
        limit,
        &(&query.scope, &query.cwd, &snapshot.generation),
    )?;
    Ok(HistoryPage {
        items,
        next_cursor,
        completeness: snapshot.completeness,
    })
}

pub(crate) fn window<T: Serialize>(
    rows: Vec<T>,
    cursor: Option<&str>,
    limit: usize,
    scope: &impl Serialize,
) -> Result<(Vec<T>, Option<String>), Refusal> {
    let scope = serde_json::to_vec(scope).map_err(|_| Refusal::BackendError)?;
    let fingerprint = Sha256::digest(&scope).into();
    let offset = offset(cursor, fingerprint, rows.len())?;
    let length = rows.len();
    let mut items = Vec::new();
    let mut bytes = 0;
    for item in rows.into_iter().skip(offset).take(limit) {
        let size = serde_json::to_vec(&item)
            .map_err(|_| Refusal::BackendError)?
            .len()
            + 1;
        bytes += size;
        if bytes > MAX_PAGE_BYTES {
            if items.is_empty() {
                return Err(Refusal::BackendError);
            }
            break;
        }
        items.push(item);
    }
    let end = offset + items.len();
    let next_cursor = if end < length {
        let bytes = serde_json::to_vec(&Cursor {
            snapshot: fingerprint,
            offset: end,
        })
        .map_err(|_| Refusal::BackendError)?;
        Some(URL_SAFE_NO_PAD.encode(bytes))
    } else {
        None
    };
    Ok((items, next_cursor))
}
