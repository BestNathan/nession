//! Durable remote OCI distribution source records for catalog manifests (#5845).
//!
//! Replaces volatile in-memory pull provenance with SQLite-backed records in
//! `catalog_remote_sources` so `reference_only` and dual-located images keep
//! their verified external OCI locations across Server restarts.
//!
//! Phase 1 supports only `auth_mode = "anonymous"` (public/unauthenticated OCI
//! registries). No credential, token, or userinfo may ever be persisted here.

use anyhow::{Context, Result};
use sea_orm::ConnectionTrait;

use super::repository::validate_repository_name;
use super::sqlite;
use crate::digest::is_valid_digest;

/// Durable metadata describing one verified external OCI location for a Manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSourceRecord {
    pub manifest_digest: String,
    /// Normalized base URL (scheme + authority, no path, no userinfo).
    pub origin: String,
    /// Remote lowercase OCI repository path.
    pub repository: String,
    /// Immutable remote Index/Manifest digest resolved at registration time.
    pub source_digest: String,
    /// Original human-readable reference recorded at registration time.
    pub origin_ref: String,
    /// Authentication mode (`"anonymous"` in Phase 1).
    pub auth_mode: String,
    /// Advisory CDN redirect hostnames observed/configured at registration time.
    pub redirect_hosts: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl RemoteSourceRecord {
    pub fn validate(&self) -> Result<()> {
        if !is_valid_digest(&self.manifest_digest) {
            anyhow::bail!(
                "invalid remote source manifest_digest {:?}",
                self.manifest_digest
            );
        }
        if !is_valid_digest(&self.source_digest) {
            anyhow::bail!(
                "invalid remote source source_digest {:?}",
                self.source_digest
            );
        }
        let origin = self.origin.trim();
        if !(origin.starts_with("http://") || origin.starts_with("https://")) {
            anyhow::bail!("remote source origin {origin:?} must be an http(s) base URL");
        }
        if origin.contains('@')
            || origin.contains('?')
            || origin.contains('#')
            || origin.ends_with('/')
        {
            anyhow::bail!(
                "remote source origin {origin:?} must not contain userinfo, query, fragment, or trailing '/'"
            );
        }
        validate_repository_name(&self.repository)?;
        if self.auth_mode != "anonymous" {
            anyhow::bail!(
                "unsupported remote source auth_mode {:?}; Phase 1 supports only \"anonymous\"",
                self.auth_mode
            );
        }
        for host in &self.redirect_hosts {
            if host.trim().is_empty()
                || host.contains('/')
                || host.contains("://")
                || host.contains('@')
                || host.contains('*')
            {
                anyhow::bail!("invalid remote source redirect host {host:?}");
            }
        }
        Ok(())
    }
}

/// Insert or update a durable remote OCI source record for `manifest_digest`.
pub async fn upsert_remote_source(
    conn: &impl ConnectionTrait,
    record: &RemoteSourceRecord,
) -> Result<()> {
    record.validate()?;
    let redirect_json = serde_json::to_string(&record.redirect_hosts)
        .context("failed to serialize remote source redirect_hosts")?;
    sqlite::execute(
        conn,
        "INSERT INTO catalog_remote_sources \
         (manifest_digest, origin, repository, source_digest, origin_ref, auth_mode, redirect_hosts_json, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (manifest_digest, origin, repository) DO UPDATE SET \
           source_digest = excluded.source_digest, \
           origin_ref = excluded.origin_ref, \
           auth_mode = excluded.auth_mode, \
           redirect_hosts_json = excluded.redirect_hosts_json, \
           updated_at = excluded.updated_at",
        vec![
            record.manifest_digest.as_str().into(),
            record.origin.trim().into(),
            record.repository.as_str().into(),
            record.source_digest.as_str().into(),
            record.origin_ref.as_str().into(),
            record.auth_mode.as_str().into(),
            redirect_json.into(),
            record.created_at.into(),
            record.updated_at.into(),
        ],
    )
    .await?;
    Ok(())
}

/// List all durable remote OCI sources for one Manifest in deterministic order.
pub async fn list_remote_sources(
    conn: &impl ConnectionTrait,
    manifest_digest: &str,
) -> Result<Vec<RemoteSourceRecord>> {
    if !is_valid_digest(manifest_digest) {
        anyhow::bail!("invalid manifest_digest {manifest_digest:?}");
    }
    let rows = sqlite::query_all(
        conn,
        "SELECT manifest_digest, origin, repository, source_digest, origin_ref, auth_mode, \
                redirect_hosts_json, created_at, updated_at \
         FROM catalog_remote_sources \
         WHERE manifest_digest = ? \
         ORDER BY created_at ASC, origin ASC, repository ASC",
        vec![manifest_digest.into()],
    )
    .await?;
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let redirect_json: String = row
            .try_get("", "redirect_hosts_json")
            .context("catalog_remote_sources.redirect_hosts_json is invalid")?;
        let redirect_hosts: Vec<String> = serde_json::from_str(&redirect_json)
            .context("catalog_remote_sources.redirect_hosts_json is not valid JSON")?;
        records.push(RemoteSourceRecord {
            manifest_digest: row
                .try_get("", "manifest_digest")
                .context("catalog_remote_sources.manifest_digest is invalid")?,
            origin: row
                .try_get("", "origin")
                .context("catalog_remote_sources.origin is invalid")?,
            repository: row
                .try_get("", "repository")
                .context("catalog_remote_sources.repository is invalid")?,
            source_digest: row
                .try_get("", "source_digest")
                .context("catalog_remote_sources.source_digest is invalid")?,
            origin_ref: row
                .try_get("", "origin_ref")
                .context("catalog_remote_sources.origin_ref is invalid")?,
            auth_mode: row
                .try_get("", "auth_mode")
                .context("catalog_remote_sources.auth_mode is invalid")?,
            redirect_hosts,
            created_at: row
                .try_get("", "created_at")
                .context("catalog_remote_sources.created_at is invalid")?,
            updated_at: row
                .try_get("", "updated_at")
                .context("catalog_remote_sources.updated_at is invalid")?,
        });
    }
    Ok(records)
}

/// Remove all durable remote source records for one Manifest.
pub async fn delete_remote_sources_for_manifest(
    conn: &impl ConnectionTrait,
    manifest_digest: &str,
) -> Result<u64> {
    if !is_valid_digest(manifest_digest) {
        anyhow::bail!("invalid manifest_digest {manifest_digest:?}");
    }
    sqlite::execute(
        conn,
        "DELETE FROM catalog_remote_sources WHERE manifest_digest = ?",
        vec![manifest_digest.into()],
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::sqlite::tests::memory_connection;

    #[tokio::test]
    async fn upgrades_v1_schema_and_persists_remote_sources() {
        let conn = memory_connection().await;
        // Seed a v1 catalog_schema table to simulate upgrade.
        conn.execute_unprepared("CREATE TABLE catalog_schema (version INTEGER NOT NULL)")
            .await
            .unwrap();
        conn.execute_unprepared("INSERT INTO catalog_schema (version) VALUES (1)")
            .await
            .unwrap();
        sqlite::migrate(&conn).await.unwrap();

        let digest = format!("sha256:{}", "a".repeat(64));
        let src_digest = format!("sha256:{}", "b".repeat(64));
        let rec = RemoteSourceRecord {
            manifest_digest: digest.clone(),
            origin: "https://ghcr.io".to_string(),
            repository: "bestnathan/nession-toolchain".to_string(),
            source_digest: src_digest.clone(),
            origin_ref: "ghcr.io/bestnathan/nession-toolchain:jq-1.8.1".to_string(),
            auth_mode: "anonymous".to_string(),
            redirect_hosts: vec!["pkg-containers.githubusercontent.com".to_string()],
            created_at: 100,
            updated_at: 100,
        };
        upsert_remote_source(&conn, &rec).await.unwrap();
        let list = list_remote_sources(&conn, &digest).await.unwrap();
        assert_eq!(list, vec![rec]);

        let mut bad = list[0].clone();
        bad.auth_mode = "basic".to_string();
        assert!(upsert_remote_source(&conn, &bad).await.is_err());

        let mut with_userinfo = list[0].clone();
        with_userinfo.origin = "https://user:pass@ghcr.io".to_string();
        assert!(upsert_remote_source(&conn, &with_userinfo).await.is_err());

        assert_eq!(
            delete_remote_sources_for_manifest(&conn, &digest)
                .await
                .unwrap(),
            1
        );
        assert!(list_remote_sources(&conn, &digest)
            .await
            .unwrap()
            .is_empty());
    }
}
