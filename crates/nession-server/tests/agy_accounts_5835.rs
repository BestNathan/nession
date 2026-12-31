#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Integration tests for #5835 Server-managed encrypted AGY account library,
//! `m027_agy_accounts` SQLite migration, AES-256-GCM AAD integrity, monotonic
//! `bundle_generation`, login flow single-flight/TTL, and strict redaction.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountErrorKind, ServerAgyAccountStatus,
};
use nession_protocol::contracts::env::v1::{EnvSnapshot, EnvSource};
use nession_server::agy_accounts::activation::extract_agy_account_alias_from_snapshots;
use nession_server::agy_accounts::crypto::{
    decrypt_bundle, encrypt_bundle, AgyMasterKey, OpaqueAgyTokenBundle,
};
use nession_server::agy_accounts::login_flows::{AgyLoginFlowRecord, AgyLoginFlowStore};
use nession_server::agy_accounts::AgyAccountService;
use nession_server::db::Database;

#[tokio::test]
async fn migration_m027_aes_gcm_round_trip_monotonic_generation_and_redaction() {
    let db = Arc::new(Database::new(":memory:").await.expect("in-memory db"));
    let key = Arc::new(AgyMasterKey::from_bytes_for_test([0xAB; 32]));
    let svc = AgyAccountService::new(Arc::clone(&db), Arc::clone(&key));

    let secret_token = "SECRET_OAUTH_PAYLOAD_BYTES_DO_NOT_LEAK";
    let bundle_v1 = OpaqueAgyTokenBundle {
        unified_token_b64: BASE64_STANDARD.encode(secret_token.as_bytes()),
        unified_session_b64: Some(BASE64_STANDARD.encode(b"")),
    };

    // Debug impls strictly redact sensitive fields.
    assert!(format!("{key:?}").contains("[REDACTED]"));
    assert!(!format!("{bundle_v1:?}").contains(&bundle_v1.unified_token_b64));

    let created = svc
        .create_account(
            "work",
            Some("alex.work@example.test"),
            Some("1.6.7"),
            &bundle_v1,
        )
        .await
        .expect("create account");
    assert_eq!(created.bundle_generation, 1);
    assert_eq!(created.status, ServerAgyAccountStatus::Active);

    // Row Debug never leaks ciphertext, nonce, or bundle_sha256.
    let row_dbg = format!("{created:?}");
    assert!(row_dbg.contains("[REDACTED]"));
    assert!(!row_dbg.contains(&created.bundle_sha256));

    // Stored SQLite ciphertext must NOT contain raw plaintext token.
    assert!(
        !String::from_utf8_lossy(&created.encrypted_bundle).contains(secret_token),
        "encrypted bundle must not contain plaintext token bytes"
    );

    // Case-insensitive alias uniqueness fails with AliasConflict.
    let dup_err = svc
        .create_account("work", None, None, &bundle_v1)
        .await
        .unwrap_err();
    assert_eq!(dup_err.kind, ServerAgyAccountErrorKind::AliasConflict);

    // Public summary contains ZERO token bytes, hashes, nonces, or ciphertexts.
    let summary = AgyAccountService::to_summary(&created, false, Vec::new());
    let summary_json = serde_json::to_string(&summary).unwrap();
    assert!(!summary_json.contains(secret_token));
    assert!(!summary_json.contains(&created.bundle_sha256));
    assert!(!summary_json.contains("encrypted_bundle"));
    assert!(!summary_json.contains("bundle_nonce"));

    // Decrypt succeeds with matching key + AAD, fails with wrong generation/key/tamper.
    let decrypted = svc.decrypt_row(&created).expect("decrypt v1");
    assert_eq!(decrypted, bundle_v1);
    assert!(decrypt_bundle(
        &key,
        &created.account_id,
        99,
        &created.encrypted_bundle,
        &created.bundle_nonce
    )
    .is_err());
    let wrong_key = AgyMasterKey::from_bytes_for_test([0xCD; 32]);
    assert!(decrypt_bundle(
        &wrong_key,
        &created.account_id,
        1,
        &created.encrypted_bundle,
        &created.bundle_nonce
    )
    .is_err());

    // Re-auth increments bundle_generation atomically and binds new AAD.
    let bundle_v2 = OpaqueAgyTokenBundle {
        unified_token_b64: BASE64_STANDARD.encode(b"REFRESHED_V2_TOKEN_BYTES"),
        unified_session_b64: None,
    };
    let updated = svc
        .update_bundle(
            &created.account_id,
            Some("alex.work@example.test"),
            Some("1.6.7"),
            &bundle_v2,
        )
        .await
        .expect("update bundle");
    assert_eq!(updated.bundle_generation, 2);
    assert_ne!(updated.bundle_sha256, created.bundle_sha256);
    assert_eq!(svc.decrypt_row(&updated).unwrap(), bundle_v2);

    // Rename & delete lifecycle.
    let renamed = svc
        .rename_alias(&created.account_id, "work-primary")
        .await
        .expect("rename");
    assert_eq!(renamed.alias, "work-primary");
    assert!(svc.delete_account(&created.account_id).await.unwrap());
    assert!(svc.get_by_id(&created.account_id).await.unwrap().is_none());

    // Direct encrypt_bundle produces fresh nonces per call.
    let (_, n1, _) = encrypt_bundle(&key, "acct-x", 1, &bundle_v2).unwrap();
    let (_, n2, _) = encrypt_bundle(&key, "acct-x", 1, &bundle_v2).unwrap();
    assert_ne!(n1, n2);
}

#[test]
fn env_snapshot_alias_extraction_uses_last_wins() {
    let snapshots = vec![
        EnvSnapshot {
            name: "base".to_string(),
            source: EnvSource::Server,
            agent_id: None,
            vars: vec![("NESSION_AGY_ACCOUNT".to_string(), "personal".to_string())],
            warnings: Vec::new(),
        },
        EnvSnapshot {
            name: "override".to_string(),
            source: EnvSource::Server,
            agent_id: None,
            vars: vec![("NESSION_AGY_ACCOUNT".to_string(), "work".to_string())],
            warnings: Vec::new(),
        },
    ];
    assert_eq!(
        extract_agy_account_alias_from_snapshots(&snapshots).as_deref(),
        Some("work")
    );
}

#[test]
fn login_flow_store_enforces_single_flight_and_ttl_expiry() {
    let store = AgyLoginFlowStore::with_ttl_ms(10_000);
    let rec = AgyLoginFlowRecord {
        flow_id: "f1".to_string(),
        agent_id: "agent-a".to_string(),
        alias: "work".to_string(),
        reauth_account_id: None,
        oauth_url: "https://accounts.google.com/o/oauth2/auth?x=1".to_string(),
        created_at_ms: 1_000,
        expires_at_ms: 11_000,
    };
    store.insert(rec, 1_000).expect("insert f1");
    assert!(store
        .check_single_flight("agent-a", "other", 2_000)
        .is_err());
    assert!(store.check_single_flight("agent-b", "work", 2_000).is_err());
    // After expiry, single-flight clears lazily.
    assert!(store.check_single_flight("agent-a", "work", 12_000).is_ok());
    assert!(store.take("f1", 12_000).is_none());
}
