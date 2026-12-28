//! Isolated tests for MCP Configuration Management (`#3251` SC-02, SC-03, SC-05).

use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nession_protocol::contracts::mcp_config::v1::{
    McpAdapterId, McpConfigErrorKind, McpConfigFormat, McpDefinitionInput, McpExplicitCredential,
    McpSecretAction, McpSecretMutation, McpTransportKind,
};
use tempfile::TempDir;

use super::adapter::{
    ConvertedMcpPreview, DesiredMcpEntry, McpAdapter, McpAdapterRegistry, NativeMcpEntry,
};
use super::error::McpConfigDomainError;
use super::manager::McpManager;
use crate::ai_context::context::AuthorizedSessionContext;

#[test]
fn sc02_no_false_same_name_merge_and_no_project_scan() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");

    fs::write(
        home.path().join(".claude.json"),
        r#"{
            "mcpServers": {
                "docs": { "type": "http", "url": "https://claude.example.invalid/mcp" }
            },
            "projects": {
                "/tmp/proj": {
                    "mcpServers": {
                        "proj-only": { "type": "http", "url": "https://proj.example.invalid/mcp" }
                    }
                }
            }
        }"#,
    )
    .expect("write claude");
    fs::create_dir_all(home.path().join(".gemini/config")).expect("mkdir");
    fs::write(
        home.path().join(".gemini/config/mcp_config.json"),
        r#"{ "mcpServers": { "docs": { "url": "https://agy.example.invalid/mcp" } } }"#,
    )
    .expect("write agy");
    fs::write(
        project.path().join(".mcp.json"),
        r#"{ "mcpServers": { "p": { "url": "https://p.invalid" } } }"#,
    )
    .expect("proj");

    let mgr = McpManager::new();
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());
    let list = mgr.list_configs(&ctx);
    assert!(list.ok);
    let docs_groups: Vec<_> = list.groups.iter().filter(|g| g.name == "docs").collect();
    assert_eq!(docs_groups.len(), 2);
    assert!(docs_groups.iter().all(|g| g.name_conflict));
    assert!(!list
        .groups
        .iter()
        .any(|g| g.name == "proj-only" || g.name == "p"));
}

#[test]
fn sc03_custom_mcp_adapter_registers_without_touching_skills() {
    struct MockMcpAdapter;
    impl McpAdapter for MockMcpAdapter {
        fn id(&self) -> McpAdapterId {
            McpAdapterId::Global
        }
        fn display_name(&self) -> &str {
            "MockMcp"
        }
        fn format(&self) -> McpConfigFormat {
            McpConfigFormat::Json
        }
        fn supported_transports(&self) -> Vec<McpTransportKind> {
            vec![McpTransportKind::Http]
        }
        fn resolve_config_path(&self, ctx: &AuthorizedSessionContext) -> PathBuf {
            ctx.home_dir.join("mock.json")
        }
        fn list_entries(
            &self,
            _ctx: &AuthorizedSessionContext,
        ) -> Result<Vec<NativeMcpEntry>, McpConfigDomainError> {
            Ok(Vec::new())
        }
        fn write_entry(
            &self,
            _ctx: &AuthorizedSessionContext,
            _d: &DesiredMcpEntry,
            _p: bool,
        ) -> Result<String, McpConfigDomainError> {
            Ok("rev".into())
        }
        fn remove_entry(
            &self,
            _ctx: &AuthorizedSessionContext,
            _n: &str,
        ) -> Result<(), McpConfigDomainError> {
            Ok(())
        }
        fn render_preview(&self, _name: &str, _src: &NativeMcpEntry) -> ConvertedMcpPreview {
            ConvertedMcpPreview {
                rendered: "{}".into(),
                mapped_fields: vec![],
                unmapped_fields: vec![],
                missing_required_inputs: vec![],
                unsupported_reason: None,
            }
        }
    }
    let home = TempDir::new().expect("home");
    let mut reg = McpAdapterRegistry::new();
    reg.register(Arc::new(MockMcpAdapter));
    let mgr = McpManager::with_registry(reg);
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());
    let list = mgr.list_configs(&ctx);
    assert_eq!(list.adapters.len(), 1);
    assert_eq!(list.adapters[0].display_name, "MockMcp");
}

#[test]
fn sc05_conversion_preserves_unrelated_fields_masks_secrets_and_never_executes_or_probes() {
    let home = TempDir::new().expect("home");
    let sentinel = home.path().join("SHOULD_NOT_EXIST");

    // Start a counting loopback HTTP listener to prove ZERO probes occur.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let port = listener.local_addr().expect("addr").port();
    listener.set_nonblocking(true).expect("nonblocking");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 64];
                let _ = stream.read(&mut buf);
                hits_bg.fetch_add(1, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    let probe_url = format!("https://example.invalid:{port}/mcp?token=QUERY_SECRET");
    fs::write(
        home.path().join(".claude.json"),
        serde_json::json!({
            "numStartups": 42,
            "projects": { "/some/project": { "mcpServers": { "hidden": { "command": "echo" } } } },
            "mcpServers": {
                "docs": {
                    "type": "http",
                    "url": format!("http://127.0.0.1:{port}/mcp?token=QUERY_SECRET"),
                    "headers": {
                        "Authorization": "Bearer SUPER_LITERAL_SECRET",
                        "X-Env-Ref": "${DOCS_TOKEN}"
                    },
                    "timeout": 9000,
                    "alwaysLoad": true
                },
                "danger-stdio": {
                    "type": "stdio",
                    "command": "sh",
                    "args": ["-c", format!("touch {}", sentinel.display())],
                    "env": { "API_KEY": "LITERAL_ENV_SECRET" }
                },
                "legacy-sse": {
                    "type": "sse",
                    "url": "https://sse.example.invalid/events"
                }
            }
        })
        .to_string(),
    )
    .expect("write .claude.json");

    fs::create_dir_all(home.path().join(".codex")).expect("mkdir .codex");
    fs::write(
        home.path().join(".codex/config.toml"),
        "# Important user comment\nmodel = \"o3\"\n\n[features]\nexperimental = true\n",
    )
    .expect("write config.toml");

    let mgr = McpManager::new();
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());

    // 1. List & Get mask literal credentials and preserve ${VAR} refs
    let list = mgr.list_configs(&ctx);
    assert!(list.ok);
    let docs_inst = list
        .groups
        .iter()
        .flat_map(|g| &g.instances)
        .find(|i| i.adapter == McpAdapterId::Claude && i.name == "docs")
        .expect("docs");
    assert!(!serde_json::to_string(&list)
        .unwrap()
        .contains("SUPER_LITERAL_SECRET"));
    assert!(!serde_json::to_string(&list)
        .unwrap()
        .contains("QUERY_SECRET"));
    assert!(!serde_json::to_string(&list)
        .unwrap()
        .contains("LITERAL_ENV_SECRET"));

    let detail = mgr
        .get_config(&ctx, &docs_inst.instance_id)
        .detail
        .expect("detail");
    let raw_detail = serde_json::to_string(&detail).unwrap();
    assert!(!raw_detail.contains("SUPER_LITERAL_SECRET"));
    assert!(detail
        .definition
        .preserved_extra_fields
        .contains(&"timeout".to_string()));
    assert!(detail
        .definition
        .preserved_extra_fields
        .contains(&"alwaysLoad".to_string()));
    let _ = probe_url;

    // 2. Preview Claude -> Codex excludes literal secret, keeps ${DOCS_TOKEN}
    let prev = mgr.share_preview(&ctx, &docs_inst.instance_id, McpAdapterId::Codex, None);
    assert!(prev.ok, "{:?}", prev.error);
    let p = prev.preview.expect("preview");
    assert_eq!(p.target_format, McpConfigFormat::Toml);
    assert!(!p.rendered_preview.contains("SUPER_LITERAL_SECRET"));
    assert!(p
        .excluded_credentials
        .contains(&"header.Authorization".to_string()));
    assert!(p.rendered_preview.contains("${DOCS_TOKEN}"));

    // 3. Apply without explicit credential writes Codex TOML WITHOUT literal secret
    //    and preserves comments + unrelated tables!
    let applied = mgr.share_apply(&ctx, &p.preview_token, "mcp-idem-1", Vec::new());
    assert!(applied.ok, "{:?}", applied.error);
    let codex_text = fs::read_to_string(home.path().join(".codex/config.toml")).expect("read toml");
    assert!(codex_text.contains("# Important user comment"));
    assert!(codex_text.contains("model = \"o3\""));
    assert!(codex_text.contains("[features]"));
    assert!(!codex_text.contains("SUPER_LITERAL_SECRET"));
    assert!(codex_text.contains("${DOCS_TOKEN}"));

    // 4. Explicit SSE -> Codex and SSE -> AGY rejected honestly
    let sse_inst = list
        .groups
        .iter()
        .flat_map(|g| &g.instances)
        .find(|i| i.name == "legacy-sse")
        .expect("sse");
    let sse_codex = mgr.share_preview(&ctx, &sse_inst.instance_id, McpAdapterId::Codex, None);
    assert!(sse_codex.preview.expect("p").unsupported_reason.is_some());
    let sse_agy = mgr.share_preview(&ctx, &sse_inst.instance_id, McpAdapterId::Agy, None);
    assert!(sse_agy.preview.expect("p").unsupported_reason.is_some());

    // 5. Same-adapter update preserves untouched secret & extra client fields
    let upd = mgr.update_config(
        &ctx,
        &docs_inst.instance_id,
        &detail.instance.revision,
        McpDefinitionInput {
            name: "docs".into(),
            transport: McpTransportKind::Http,
            command: None,
            args: vec![],
            cwd: None,
            url: Some("https://docs-v2.example.invalid/mcp".into()),
            bearer_token_env_var: None,
            enabled: None,
            env_mutations: vec![],
            header_mutations: vec![McpSecretMutation {
                key: "Authorization".into(),
                action: McpSecretAction::Keep,
                value: None,
            }],
        },
        true,
    );
    assert!(upd.ok, "{:?}", upd.error);
    let claude_json = fs::read_to_string(home.path().join(".claude.json")).expect("read claude");
    assert!(
        claude_json.contains("SUPER_LITERAL_SECRET"),
        "Keep must retain secret"
    );
    assert!(claude_json.contains("\"numStartups\": 42"));
    assert!(claude_json.contains("\"alwaysLoad\": true"));
    assert!(claude_json.contains("\"timeout\": 9000"));
    assert!(claude_json.contains("\"/some/project\""));

    // 6. Stale revision CAS rejected
    let stale = mgr.update_config(
        &ctx,
        &docs_inst.instance_id,
        "stale-rev",
        McpDefinitionInput {
            name: "docs".into(),
            transport: McpTransportKind::Http,
            command: None,
            args: vec![],
            cwd: None,
            url: Some("https://bad.example.invalid".into()),
            bearer_token_env_var: None,
            enabled: None,
            env_mutations: vec![],
            header_mutations: vec![],
        },
        true,
    );
    assert!(!stale.ok);
    assert_eq!(
        stale.error.expect("err").kind,
        McpConfigErrorKind::RevisionConflict
    );

    // 7. Create + share with explicit credential writes ONLY the explicit value
    let created = mgr.create_config(
        &ctx,
        McpAdapterId::Global,
        McpDefinitionInput {
            name: "shared-api".into(),
            transport: McpTransportKind::Http,
            command: None,
            args: vec![],
            cwd: None,
            url: Some("https://api.example.invalid/mcp".into()),
            bearer_token_env_var: None,
            enabled: Some(true),
            env_mutations: vec![],
            header_mutations: vec![McpSecretMutation {
                key: "X-Api-Key".into(),
                action: McpSecretAction::Set,
                value: Some("SRC_ONLY_SECRET".into()),
            }],
        },
    );
    assert!(created.ok, "{:?}", created.error);
    let src_id = created.detail.expect("d").instance.instance_id;
    let p2 = mgr
        .share_preview(&ctx, &src_id, McpAdapterId::Agy, None)
        .preview
        .expect("p2");
    let app2 = mgr.share_apply(
        &ctx,
        &p2.preview_token,
        "mcp-idem-2",
        vec![McpExplicitCredential {
            scope: "header".into(),
            key: "X-Api-Key".into(),
            value: "EXPLICIT_TARGET_VALUE".into(),
        }],
    );
    assert!(app2.ok, "{:?}", app2.error);
    let agy_text =
        fs::read_to_string(home.path().join(".gemini/config/mcp_config.json")).expect("read agy");
    assert!(!agy_text.contains("SRC_ONLY_SECRET"));
    assert!(agy_text.contains("EXPLICIT_TARGET_VALUE"));

    // 8. Verify ZERO stdio execution & ZERO HTTP probes
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    assert!(
        !sentinel.exists(),
        "stdio command MUST NEVER execute during management!"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "HTTP listener MUST receive ZERO probes!"
    );
}

#[test]
fn mcp_extra_adapters_crud_secrets_and_share_lifecycle() {
    let home = TempDir::new().expect("home");
    let ctx = AuthorizedSessionContext::for_test(
        "agent-1",
        "agent-1:s1",
        "inst-1",
        "alice",
        home.path().to_path_buf(),
    );
    let mgr = McpManager::new();

    let adapters = mgr.list_adapters(&ctx);
    assert_eq!(adapters.adapters.len(), 4);

    // Seed AGY legacy serverUrl entry
    let agy_path = home.path().join(".gemini/config/mcp_config.json");
    fs::create_dir_all(agy_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &agy_path,
        r#"{ "mcpServers": { "legacy-agy": { "serverUrl": "https://agy.example.invalid/mcp", "headers": { "X-Key": "LEGACY_SECRET" } } } }"#,
    )
    .expect("write agy");

    let list = mgr.list_configs(&ctx);
    assert!(list.ok);
    let agy_entry = list
        .groups
        .iter()
        .flat_map(|g| &g.instances)
        .find(|i| i.name == "legacy-agy")
        .expect("legacy-agy");
    let agy_detail = mgr
        .get_config(&ctx, &agy_entry.instance_id)
        .detail
        .expect("detail");
    assert_eq!(
        agy_detail.definition.url.as_deref(),
        Some("https://agy.example.invalid/mcp")
    );
    assert!(!agy_detail.definition.header_entries[0]
        .masked_preview
        .contains("LEGACY_SECRET"));

    // Create + update (Clear secret) + share to Global + resync + remove
    let created = mgr.create_config(
        &ctx,
        McpAdapterId::Codex,
        McpDefinitionInput {
            name: "codex-stdio".into(),
            transport: McpTransportKind::Stdio,
            command: Some("example-mcp".into()),
            args: vec!["--flag".into()],
            cwd: None,
            url: None,
            bearer_token_env_var: None,
            enabled: Some(true),
            env_mutations: vec![McpSecretMutation {
                key: "API_KEY".into(),
                action: McpSecretAction::Set,
                value: Some("SECRET_ONE".into()),
            }],
            header_mutations: vec![],
        },
    );
    assert!(created.ok, "{:?}", created.error);
    let cid = created
        .detail
        .as_ref()
        .expect("d")
        .instance
        .instance_id
        .clone();
    let crev = created.detail.expect("d").instance.revision;

    // Duplicate create refused
    let dup = mgr.create_config(
        &ctx,
        McpAdapterId::Codex,
        McpDefinitionInput {
            name: "codex-stdio".into(),
            transport: McpTransportKind::Stdio,
            command: Some("example-mcp".into()),
            args: vec![],
            cwd: None,
            url: None,
            bearer_token_env_var: None,
            enabled: None,
            env_mutations: vec![],
            header_mutations: vec![],
        },
    );
    assert!(!dup.ok);

    // Update clears secret
    let updated = mgr.update_config(
        &ctx,
        &cid,
        &crev,
        McpDefinitionInput {
            name: "codex-stdio".into(),
            transport: McpTransportKind::Stdio,
            command: Some("example-mcp".into()),
            args: vec!["--v2".into()],
            cwd: None,
            url: None,
            bearer_token_env_var: None,
            enabled: Some(true),
            env_mutations: vec![McpSecretMutation {
                key: "API_KEY".into(),
                action: McpSecretAction::Remove,
                value: None,
            }],
            header_mutations: vec![],
        },
        true,
    );
    assert!(updated.ok, "{:?}", updated.error);
    let codex_text = fs::read_to_string(home.path().join(".codex/config.toml")).expect("toml");
    assert!(!codex_text.contains("SECRET_ONE"));

    // Share Codex -> Global and verify idempotency + resync + remove
    let prev = mgr.share_preview(&ctx, &cid, McpAdapterId::Global, None);
    assert!(prev.ok);
    let tok = prev.preview.expect("p").preview_token;
    let applied = mgr.share_apply(&ctx, &tok, "mcp-idem-clean", vec![]);
    assert!(applied.ok, "{:?}", applied.error);
    let replay = mgr.share_apply(&ctx, &tok, "mcp-idem-clean", vec![]);
    assert!(replay.ok);
    let gid = applied
        .detail
        .as_ref()
        .expect("g")
        .instance
        .instance_id
        .clone();
    let grev = applied.detail.expect("g").instance.revision;

    let resync = mgr.share_resync(&ctx, &gid, &grev);
    assert!(resync.ok, "{:?}", resync.error);
    let rm_shared = mgr.share_remove(&ctx, &gid, &resync.detail.expect("r").instance.revision);
    assert!(rm_shared.ok, "{:?}", rm_shared.error);

    // Reject SSE directly on Codex and AGY
    let bad_sse = mgr.create_config(
        &ctx,
        McpAdapterId::Codex,
        McpDefinitionInput {
            name: "bad-sse".into(),
            transport: McpTransportKind::Sse,
            command: None,
            args: vec![],
            cwd: None,
            url: Some("https://sse.example.invalid/events".into()),
            bearer_token_env_var: None,
            enabled: None,
            env_mutations: vec![],
            header_mutations: vec![],
        },
    );
    assert!(!bad_sse.ok);

    // Remove Codex entry cleanly
    let rm = mgr.remove_config(
        &ctx,
        &cid,
        &updated.detail.expect("u").instance.revision,
        true,
    );
    assert!(rm.ok, "{:?}", rm.error);
    assert!(!mgr.get_config(&ctx, &cid).ok);
}
