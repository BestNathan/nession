//! `#5624` deterministic backend contract tests for the discovery-first AGY
//! Account Manager, identity resolution, idempotent v2 migration, security
//! boundaries, tombstone suppression, Managed ACP fail-closed binding, and v1
//! protocol compatibility (SC-01, SC-02, SC-03, SC-04, SC-06).
//!
//! Strictly uses synthetic disposable fixtures — zero real OAuth credentials,
//! zero production home access, zero secret logging.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nession_agy::account_manager::{
    AccountInventoryState, AccountProvenanceCategory, AcpIsolationQualification,
    AcpSelectionSupport, AgyAccountManager, AgyAccountReconciler, CredentialObservation,
    IdentityResolution, IdentityResolver, ManagedAcpBindRequest, ReconcilerConfig,
    RuntimeUsageSnapshot, UnavailableIdentityResolver, VerifiedAuthState, VerifiedProviderIdentity,
};
use nession_agy::accounts::{
    AccountStoreError, AgyAccountStore, NATIVE_OAUTH_TOKEN_FILENAME,
    NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
};
use nession_agy::agent::AgyAgentExtension;
use nession_agy::protocol::accounts::v1::{AgyAccountsResponseV1, AgyAccountsStateV1, WIRE};
use nession_agy::session_context::{AgySessionContext, AgySessionSnapshot};
use nession_common::extension::AgentExtension;
use nession_common::paths::ExtensionDataRootAllocator;
use serde_json::json;
use tempfile::tempdir;

struct MapIdentityResolver {
    by_root_and_file: Mutex<BTreeMap<(PathBuf, String), IdentityResolution>>,
}

impl MapIdentityResolver {
    fn new() -> Self {
        Self {
            by_root_and_file: Mutex::new(BTreeMap::new()),
        }
    }

    fn set(&self, root: &Path, filename: &str, resolution: IdentityResolution) {
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if let Ok(mut guard) = self.by_root_and_file.lock() {
            guard.insert((canonical, filename.to_string()), resolution);
        }
    }
}

impl IdentityResolver for MapIdentityResolver {
    fn resolve(
        &self,
        authorized_root: &Path,
        token_filename: &str,
    ) -> Result<IdentityResolution, AccountStoreError> {
        let canonical =
            fs::canonicalize(authorized_root).unwrap_or_else(|_| authorized_root.to_path_buf());
        let guard = self
            .by_root_and_file
            .lock()
            .map_err(|_| AccountStoreError::StorageError("resolver lock poisoned".to_string()))?;
        Ok(guard
            .get(&(canonical, token_filename.to_string()))
            .cloned()
            .unwrap_or(IdentityResolution::Unavailable))
    }
}

struct EmptySessionContext;

#[async_trait]
impl AgySessionContext for EmptySessionContext {
    async fn session_snapshot(&self, _session_id: &str) -> Option<AgySessionSnapshot> {
        None
    }

    async fn active_selected_agy_accounts(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }
}

#[test]
fn sc01_discovery_without_session_ignores_unauthorized_roots_and_converges_on_overflow_and_restart()
{
    let root = tempdir().expect("disposable root");
    let data_dir = root.path().join("plugins").join("agy");
    let default_native = root
        .path()
        .join("effective_home")
        .join(".gemini")
        .join("antigravity-cli");
    let unauthorized_dir = root
        .path()
        .join("other_user_home")
        .join(".gemini")
        .join("antigravity-cli");
    fs::create_dir_all(&data_dir).expect("create data_dir");
    fs::create_dir_all(&default_native).expect("create default_native");
    fs::create_dir_all(&unauthorized_dir).expect("create unauthorized_dir");

    let secret_v1 = "SYNTHETIC_DEFAULT_TOKEN_V1";
    fs::write(
        default_native.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        secret_v1,
    )
    .expect("write default token");
    fs::write(
        unauthorized_dir.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        "SYNTHETIC_OTHER_USER_SECRET",
    )
    .expect("write unauthorized token");

    let resolver = Arc::new(MapIdentityResolver::new());
    resolver.set(
        &default_native,
        NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
        IdentityResolution::Verified(VerifiedProviderIdentity {
            issuer: "https://accounts.example.test".to_string(),
            subject: "sub-001".to_string(),
            display_label: Some("alex@example.test".to_string()),
        }),
    );

    let manager = Arc::new(
        AgyAccountManager::new(
            data_dir.clone(),
            Some(default_native.clone()),
            resolver.clone(),
        )
        .expect("init manager"),
    );

    let usage = RuntimeUsageSnapshot::default();
    let reconciler = AgyAccountReconciler::new(
        Arc::clone(&manager),
        ReconcilerConfig {
            rescan_interval: Duration::from_secs(60),
            debounce: Duration::from_millis(10),
            max_retries: 2,
            base_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
        },
    );

    // 1. Startup scan discovers authorized default root without any Session or enrolled alias.
    let page1 = reconciler
        .reconcile_with_backoff(&usage, true)
        .expect("startup scan");
    assert_eq!(page1.total, 1, "unauthorized root must be ignored");
    assert_eq!(page1.discovered_count, 1);
    assert_eq!(page1.verified_count, 1);
    assert_eq!(
        page1.usable_count, 0,
        "un-imported default root must not be counted as usable ACP account yet"
    );
    let acct1 = &page1.accounts[0];
    assert_eq!(
        acct1.inventory_state,
        Some(AccountInventoryState::Discovered)
    );
    assert_eq!(
        acct1.provenance,
        Some(AccountProvenanceCategory::DefaultNativeRoot)
    );
    assert_eq!(
        acct1.acp_selection_support,
        Some(AcpSelectionSupport::RequiresImport)
    );
    assert_eq!(acct1.credential_generation, 1);
    let stable_id = acct1.account_id.clone().expect("account_id present");

    // 2. Atomic replacement (temp + rename) + watcher overflow recovery converges without duplicates.
    let tmp = default_native.join(".token.tmp");
    fs::write(&tmp, "SYNTHETIC_DEFAULT_TOKEN_V2_REFRESHED").expect("write tmp");
    fs::rename(
        &tmp,
        default_native.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
    )
    .expect("atomic rename");
    reconciler.notify_overflow();
    let page2 = reconciler
        .flush_if_due(&usage, true)
        .expect("overflow flush")
        .expect("overflow must trigger immediate reconcile");
    assert_eq!(page2.total, 1, "no duplicate records after atomic replace");
    assert_eq!(
        page2.accounts[0].account_id.as_deref(),
        Some(stable_id.as_str())
    );
    assert_eq!(page2.accounts[0].credential_generation, 2);
    assert_eq!(reconciler.overflow_count(), 1);

    // 3. Simulated Agent restart converges to the exact same inventory.
    let manager_restarted = AgyAccountManager::new(data_dir, Some(default_native), resolver)
        .expect("reopen manager after restart");
    let page3 = manager_restarted
        .reconcile_all(&usage, true)
        .expect("post-restart reconcile");
    assert_eq!(page3.total, 1);
    assert_eq!(
        page3.accounts[0].account_id.as_deref(),
        Some(stable_id.as_str())
    );
    assert_eq!(page3.accounts[0].credential_generation, 2);
}

#[test]
fn sc02_identity_dedupe_unknown_separation_switch_isolation_and_idempotent_legacy_migration() {
    let root = tempdir().expect("disposable root");
    let data_dir = root.path().join("plugins").join("agy");
    let default_native = root.path().join("default_native");
    fs::create_dir_all(&data_dir).expect("create data_dir");
    fs::create_dir_all(&default_native).expect("create default_native");

    // Pre-populate legacy #5239 store with an alias and user-entered display_identity.
    let legacy = AgyAccountStore::new(data_dir.clone()).expect("legacy store");
    legacy
        .enroll_account(
            "legacy-work",
            Some("user-typed-label@example.test"),
            Some("1.5.28"),
        )
        .expect("legacy enroll");
    let legacy_native = legacy
        .account_native_dir("legacy-work")
        .expect("legacy native");
    fs::write(
        legacy_native.join(NATIVE_OAUTH_TOKEN_FILENAME),
        "SYNTHETIC_LEGACY_TOKEN_1",
    )
    .expect("write legacy token");
    legacy
        .reconcile_account_from_native_root("legacy-work", &legacy_native, None, Some("1.5.28"))
        .expect("legacy reconcile");

    // 1. Idempotent migration preserves alias & generation, and does NOT falsely mark verified OAuth.
    let manager_unverified = AgyAccountManager::new(
        data_dir.clone(),
        Some(default_native.clone()),
        Arc::new(UnavailableIdentityResolver),
    )
    .expect("init manager with unavailable resolver");
    assert_eq!(
        manager_unverified
            .migrate_legacy_if_needed()
            .expect("second migration"),
        0,
        "migration must be idempotent"
    );
    let usage = RuntimeUsageSnapshot::default();
    let migrated_page = manager_unverified
        .list_inventory(&usage, true, None, None)
        .expect("list migrated");
    assert_eq!(migrated_page.total, 1);
    assert_eq!(
        migrated_page.verified_count, 0,
        "token presence must not claim verified OAuth"
    );
    assert_eq!(migrated_page.accounts[0].identity_verified, Some(false));
    assert_eq!(
        migrated_page.accounts[0].verified_auth,
        Some(VerifiedAuthState::Unknown)
    );
    assert_eq!(
        migrated_page.accounts[0].aliases,
        vec!["legacy-work".to_string()]
    );
    assert!(
        data_dir
            .join("accounts")
            .join("legacy-work")
            .join("metadata.json")
            .exists(),
        "migration must be non-destructive"
    );

    // 2. Unknown identities across two roots are kept strictly separate (never silently merged).
    fs::write(
        default_native.join(NATIVE_OAUTH_TOKEN_FILENAME),
        "SYNTHETIC_UNKNOWN_DEFAULT_TOKEN",
    )
    .expect("write unknown default token");
    let unknown_page = manager_unverified
        .reconcile_all(&usage, true)
        .expect("reconcile unknown");
    assert_eq!(
        unknown_page.total, 2,
        "two unknown identities must remain separate provisional records"
    );
    assert!(unknown_page
        .accounts
        .iter()
        .all(|a| a.inventory_state == Some(AccountInventoryState::Provisional)));

    // 3. Verified identity dedupe + identity switch isolation.
    let resolver = Arc::new(MapIdentityResolver::new());
    let id_a = VerifiedProviderIdentity {
        issuer: "https://accounts.example.test".to_string(),
        subject: "sub-alpha".to_string(),
        display_label: Some("alpha@example.test".to_string()),
    };
    let id_b = VerifiedProviderIdentity {
        issuer: "https://accounts.example.test".to_string(),
        subject: "sub-beta".to_string(),
        display_label: Some("beta@example.test".to_string()),
    };
    resolver.set(
        &legacy_native,
        NATIVE_OAUTH_TOKEN_FILENAME,
        IdentityResolution::Verified(id_a.clone()),
    );
    resolver.set(
        &default_native,
        NATIVE_OAUTH_TOKEN_FILENAME,
        IdentityResolution::Verified(id_a),
    );

    let manager_verified =
        AgyAccountManager::new(data_dir, Some(default_native.clone()), resolver.clone())
            .expect("manager verified");
    let page_dedupe = manager_verified
        .reconcile_all(&usage, true)
        .expect("reconcile verified");
    // Identity A in default_native matches legacy_native's verified identity -> no new record for A.
    let verified_a_count = page_dedupe
        .accounts
        .iter()
        .filter(|a| a.display_identity.as_deref() == Some("alpha@example.test"))
        .count();
    assert_eq!(
        verified_a_count, 1,
        "same verified identity must deduplicate"
    );

    // Now switch default_native to verified identity B -> creates a distinct record, never overwrites A.
    fs::write(
        default_native.join(NATIVE_OAUTH_TOKEN_FILENAME),
        "SYNTHETIC_BETA_TOKEN",
    )
    .expect("write beta token");
    resolver.set(
        &default_native,
        NATIVE_OAUTH_TOKEN_FILENAME,
        IdentityResolution::Verified(id_b),
    );
    let page_switch = manager_verified
        .reconcile_all(&usage, true)
        .expect("reconcile after identity switch");
    let labels: BTreeSet<_> = page_switch
        .accounts
        .iter()
        .filter_map(|a| a.display_identity.clone())
        .collect();
    assert!(
        labels.contains("alpha@example.test"),
        "account A must remain intact"
    );
    assert!(
        labels.contains("beta@example.test"),
        "identity switch must create distinct account B"
    );
}

#[test]
fn sc03_security_rejections_tombstone_non_resurrection_and_redaction() {
    let root = tempdir().expect("disposable root");
    let data_dir = root.path().join("plugins").join("agy");
    let default_native = root.path().join("default_native");
    fs::create_dir_all(&data_dir).expect("create data_dir");
    fs::create_dir_all(&default_native).expect("create default_native");

    let secret = "ya29.SYNTHETIC_TOP_SECRET_MUST_NEVER_APPEAR_ANYWHERE";
    let default_token = default_native.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME);
    fs::write(&default_token, secret).expect("write token");

    let resolver = Arc::new(MapIdentityResolver::new());
    resolver.set(
        &default_native,
        NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
        IdentityResolution::Verified(VerifiedProviderIdentity {
            issuer: "https://accounts.example.test".to_string(),
            subject: "sub-sec".to_string(),
            display_label: Some("sec@example.test".to_string()),
        }),
    );

    let manager = AgyAccountManager::new(data_dir.clone(), Some(default_native), resolver.clone())
        .expect("init manager");
    let usage = RuntimeUsageSnapshot::default();
    let page = manager.reconcile_all(&usage, true).expect("discover");
    let account_id = page.accounts[0].account_id.clone().expect("account_id");

    // 1. Unauthorized import (explicit_consent = false) must fail closed.
    let err_consent = manager
        .import_discovered_account(&account_id, "sec-alias", false, &usage, true)
        .expect_err("import without consent must fail");
    assert_eq!(err_consent, AccountStoreError::ImportConsentRequired);

    // 2. Authorized import succeeds and leaves default native file untouched.
    let imported = manager
        .import_discovered_account(&account_id, "sec-alias", true, &usage, true)
        .expect("import with explicit consent");
    assert_eq!(
        imported.inventory_state,
        Some(AccountInventoryState::Enrolled)
    );
    assert!(
        default_token.exists(),
        "default native token must remain untouched"
    );

    // 3. Redaction check: serialized summaries and errors contain no secrets or raw paths.
    let serialized_summary = serde_json::to_string(&imported).expect("serialize summary");
    assert!(!serialized_summary.contains(secret));
    assert!(!serialized_summary.contains(&root.path().to_string_lossy().to_string()));

    // 4. In-use removal and ambiguous-usage removal both fail closed.
    let in_use_usage = RuntimeUsageSnapshot {
        active_aliases: BTreeSet::from(["sec-alias".to_string()]),
        active_account_ids: BTreeSet::new(),
        usage_ambiguous: false,
    };
    assert_eq!(
        manager.remove_account("sec-alias", &in_use_usage),
        Err(AccountStoreError::AccountInUse)
    );
    let ambiguous_usage = RuntimeUsageSnapshot {
        active_aliases: BTreeSet::new(),
        active_account_ids: BTreeSet::new(),
        usage_ambiguous: true,
    };
    assert_eq!(
        manager.remove_account("sec-alias", &ambiguous_usage),
        Err(AccountStoreError::AccountInUse)
    );

    // 5. Removing idle account writes tombstone; watcher/reconcile must NOT resurrect it,
    //    and default native file must NOT be deleted.
    manager
        .remove_account(&account_id, &usage)
        .expect("remove idle account");
    assert!(
        default_token.exists(),
        "removing managed account must not delete default native file"
    );
    let after_reconcile = manager
        .reconcile_all(&usage, true)
        .expect("reconcile after remove");
    assert_eq!(
        after_reconcile.total, 0,
        "tombstoned account must not be resurrected by watcher/reconcile"
    );

    // 6. Conflicting dual token files in the same root must fail closed (never guess).
    let conflict_root = root.path().join("conflict_native");
    fs::create_dir_all(&conflict_root).expect("create conflict_root");
    fs::write(
        conflict_root.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        "SYNTHETIC_UNIFIED",
    )
    .expect("write unified");
    fs::write(
        conflict_root.join(NATIVE_OAUTH_TOKEN_FILENAME),
        "SYNTHETIC_LEGACY",
    )
    .expect("write legacy");
    resolver.set(
        &conflict_root,
        NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
        IdentityResolution::Verified(VerifiedProviderIdentity {
            issuer: "https://accounts.example.test".to_string(),
            subject: "sub-1".to_string(),
            display_label: None,
        }),
    );
    resolver.set(
        &conflict_root,
        NATIVE_OAUTH_TOKEN_FILENAME,
        IdentityResolution::Verified(VerifiedProviderIdentity {
            issuer: "https://accounts.example.test".to_string(),
            subject: "sub-2".to_string(),
            display_label: None,
        }),
    );
    let conflict_manager = AgyAccountManager::new(
        root.path().join("plugins_conflict"),
        Some(conflict_root),
        resolver,
    )
    .expect("init conflict manager");
    assert_eq!(
        conflict_manager.reconcile_all(&usage, true),
        Err(AccountStoreError::ConflictingIdentity)
    );

    // 7. Wrong owner UID and symlink rejection.
    let bad_uid_err = AgyAccountManager::with_expected_uid(
        data_dir,
        u32::MAX - 1,
        None,
        Arc::new(UnavailableIdentityResolver),
    );
    #[cfg(unix)]
    assert_eq!(bad_uid_err.err(), Some(AccountStoreError::OwnerMismatch));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_root = root.path().join("sym_native");
        fs::create_dir_all(&sym_root).expect("create sym_root");
        let outside = root.path().join("outside_secret");
        fs::write(&outside, "SYNTHETIC_OUTSIDE").expect("write outside");
        symlink(&outside, sym_root.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME)).expect("symlink");
        let sym_mgr = AgyAccountManager::new(
            root.path().join("plugins_sym"),
            Some(sym_root),
            Arc::new(UnavailableIdentityResolver),
        )
        .expect("init sym manager");
        assert_eq!(
            sym_mgr.reconcile_all(&usage, true),
            Err(AccountStoreError::SymlinkDenied)
        );
    }
}

#[test]
fn sc04_managed_acp_binding_fail_closed_isolation_writer_fence_and_no_live_swap() {
    let root = tempdir().expect("disposable root");
    let data_dir = root.path().join("plugins").join("agy");
    let default_native = root.path().join("default_native");
    fs::create_dir_all(&data_dir).expect("create data_dir");
    fs::create_dir_all(&default_native).expect("create default_native");
    fs::write(
        default_native.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        "SYNTHETIC_ACP_TOKEN",
    )
    .expect("write token");

    let resolver = Arc::new(MapIdentityResolver::new());
    resolver.set(
        &default_native,
        NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME,
        IdentityResolution::Verified(VerifiedProviderIdentity {
            issuer: "https://accounts.example.test".to_string(),
            subject: "sub-acp".to_string(),
            display_label: Some("acp@example.test".to_string()),
        }),
    );

    let manager =
        AgyAccountManager::new(data_dir, Some(default_native), resolver).expect("init manager");
    let usage = RuntimeUsageSnapshot::default();
    let page = manager.reconcile_all(&usage, true).expect("discover");
    let account_id = page.accounts[0].account_id.clone().expect("account_id");

    let env = BTreeMap::from([(
        "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
        "1".to_string(),
    )]);
    let qualified = AcpIsolationQualification::Supported {
        version: "1.6.1".to_string(),
        app_data_flag: "--app-data-dir",
        gemini_dir_flag: Some("--gemini-dir"),
    };
    let unqualified = AcpIsolationQualification::Unsupported {
        version: Some("1.5.21".to_string()),
        reason: "unqualified version".to_string(),
    };

    // 1. Un-imported default-root account cannot fall back to shared home.
    assert_eq!(
        manager
            .bind_managed_acp_account(&ManagedAcpBindRequest {
                selector: &account_id,
                effective_env: &env,
                user_overlay_keys: &[],
                is_sandbox: false,
                sandbox_mount_authorized: false,
                acp_qualification: &qualified,
                usage: &usage,
            })
            .expect_err("unimported default root must fail closed"),
        AccountStoreError::ImportConsentRequired
    );

    // Import explicitly with alias "acp-work".
    manager
        .import_discovered_account(&account_id, "acp-work", true, &usage, true)
        .expect("import");

    // 2. Unqualified isolation fails closed (no shared-home fallback).
    assert!(matches!(
        manager.bind_managed_acp_account(&ManagedAcpBindRequest {
            selector: "acp-work",
            effective_env: &env,
            user_overlay_keys: &[],
            is_sandbox: false,
            sandbox_mount_authorized: false,
            acp_qualification: &unqualified,
            usage: &usage,
        }),
        Err(AccountStoreError::IsolationUnsupported(_))
    ));

    // 3. Sandbox without authorized mount fails closed.
    assert_eq!(
        manager
            .bind_managed_acp_account(&ManagedAcpBindRequest {
                selector: "acp-work",
                effective_env: &env,
                user_overlay_keys: &[],
                is_sandbox: true,
                sandbox_mount_authorized: false,
                acp_qualification: &qualified,
                usage: &usage,
            })
            .expect_err("sandbox without mount must fail"),
        AccountStoreError::SandboxUnavailable
    );

    // 4. Ambiguous runtime usage fails closed.
    let ambiguous = RuntimeUsageSnapshot {
        usage_ambiguous: true,
        ..Default::default()
    };
    assert_eq!(
        manager
            .bind_managed_acp_account(&ManagedAcpBindRequest {
                selector: "acp-work",
                effective_env: &env,
                user_overlay_keys: &[],
                is_sandbox: false,
                sandbox_mount_authorized: false,
                acp_qualification: &qualified,
                usage: &ambiguous,
            })
            .expect_err("ambiguous usage must fail"),
        AccountStoreError::AccountInUse
    );

    // 5. Qualified binding succeeds, holds exclusive writer lease, and rejects live swap.
    let (binding, lease) = manager
        .bind_managed_acp_account(&ManagedAcpBindRequest {
            selector: "acp-work",
            effective_env: &env,
            user_overlay_keys: &[],
            is_sandbox: false,
            sandbox_mount_authorized: false,
            acp_qualification: &qualified,
            usage: &usage,
        })
        .expect("qualified ACP binding");
    assert_eq!(binding.account_id, account_id);
    assert_eq!(binding.alias.as_deref(), Some("acp-work"));
    assert!(binding
        .acp_extra_args
        .contains(&"--app-data-dir".to_string()));
    assert!(binding.acp_extra_args.contains(&"--gemini-dir".to_string()));

    // Second concurrent writer for the same root fails closed.
    assert_eq!(
        manager
            .bind_managed_acp_account(&ManagedAcpBindRequest {
                selector: "acp-work",
                effective_env: &env,
                user_overlay_keys: &[],
                is_sandbox: false,
                sandbox_mount_authorized: false,
                acp_qualification: &qualified,
                usage: &usage,
            })
            .expect_err("concurrent writer must be serialized/denied"),
        AccountStoreError::AccountInUse
    );

    // Live credential swap is forbidden.
    assert_eq!(
        AgyAccountManager::validate_no_live_swap(
            &lease,
            &binding.account_id,
            binding.generation + 1
        ),
        Err(AccountStoreError::LiveSwitchDenied)
    );
    drop(lease);

    // After lease release, re-entering succeeds cleanly.
    let (_binding2, _lease2) = manager
        .bind_managed_acp_account(&ManagedAcpBindRequest {
            selector: "acp-work",
            effective_env: &env,
            user_overlay_keys: &[],
            is_sandbox: false,
            sandbox_mount_authorized: false,
            acp_qualification: &qualified,
            usage: &usage,
        })
        .expect("re-enter after lease release");
}

#[tokio::test]
async fn sc06_protocol_v1_backward_compatibility_and_additive_discovery_fields() {
    let root = tempdir().expect("disposable root");
    let mut allocator = ExtensionDataRootAllocator::with_plugins_root(root.path().join("plugins"));
    let ext_ctx = allocator.allocate("agy").expect("allocate agy data root");
    let default_native = root.path().join("default_native");
    fs::create_dir_all(&default_native).expect("create default_native");
    fs::write(
        default_native.join(NATIVE_OAUTH_UNIFIED_TOKEN_FILENAME),
        "SYNTHETIC_V1_COMPAT_TOKEN",
    )
    .expect("write token");

    let ext = AgyAgentExtension::with_extension_context(Arc::new(EmptySessionContext), ext_ctx)
        .with_account_discovery(Some(default_native), Arc::new(UnavailableIdentityResolver));

    // Legacy v1 client request (no v2 fields at all): reconcile.
    let raw_reconcile = ext
        .handle_command(WIRE, json!({ "action": "reconcile" }))
        .await
        .expect("v1 reconcile");
    let resp: AgyAccountsResponseV1 =
        serde_json::from_value(raw_reconcile).expect("decode response");
    assert_eq!(resp.state, AgyAccountsStateV1::Ready);
    assert_eq!(resp.accounts.len(), 1);
    assert_eq!(resp.discovered_count, Some(1));
    assert_eq!(resp.verified_count, Some(0));
    assert_eq!(resp.usable_count, Some(0));
    assert_eq!(
        resp.accounts[0].credential_observation,
        Some(CredentialObservation::Present)
    );

    // Legacy v1 client enroll + list + remove continue to work.
    let raw_enroll = ext
        .handle_command(WIRE, json!({ "action": "enroll", "alias": "v1-client" }))
        .await
        .expect("v1 enroll");
    let enroll_resp: AgyAccountsResponseV1 =
        serde_json::from_value(raw_enroll).expect("decode enroll");
    assert_eq!(enroll_resp.state, AgyAccountsStateV1::Ready);
    assert_eq!(
        enroll_resp.account.as_ref().map(|a| a.alias.as_str()),
        Some("v1-client")
    );

    let raw_remove = ext
        .handle_command(WIRE, json!({ "action": "remove", "alias": "v1-client" }))
        .await
        .expect("v1 remove");
    let remove_resp: AgyAccountsResponseV1 =
        serde_json::from_value(raw_remove).expect("decode remove");
    assert_eq!(remove_resp.state, AgyAccountsStateV1::Ready);
}
