// Integration-test target: `clippy.toml` allows `unwrap`/`expect` and slice
// indexing in tests, but clippy does not recognise a separate integration
// test binary as "tests" for the `*-in-tests` configuration. Restate the same
// policy for this file instead of contorting every helper to return Result.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! The published product Skills, end to end with the official SDK client
//! (`#4579`, SC-01/SC-03).
//!
//! Everything here runs against a real listener and the **official `rmcp` client**,
//! because the promise being proven is wire conformance to SEP-2640, not internal
//! agreement. The fixture owner contributes Tools *and* one Skill bundle so the
//! assertions cover: discovery, list/get shape equality, reading every manifest
//! file by URI and verifying its size, digest and frontmatter, cursor pagination
//! with a deliberately small page, the protocol-defined refusals for an unknown or
//! unsafe URI, authentication on every new handler, and that a `2025-03-26` peer is
//! neither shown nor served the extension.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_mcp::backend::{
    ClusterBackend, NodeBackend, UnavailableClusterBackend, UnavailableNodeBackend,
};
use nession_mcp::provider::{McpToolProvider, ToolProviderError};
use nession_mcp::service::ServiceConfig;
use nession_mcp::skills::McpSkillContribution;
use nession_mcp::tool::{ToolContext, ToolHandler};
use nession_mcp::McpService;
use rmcp::model::{
    CallToolRequestParams, ClientConfig, ErrorCode, GetSkillRequestParams, Implementation,
    ListResourcesResult, ListSkillsResult, PaginatedRequestParams, ProtocolVersion,
    ReadResourceDirectoryRequestParams, ReadResourceRequestParams, Skill,
};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ClientLifecycleMode, ClientServiceExt, RoleClient};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "skills-integration-token";
const PATH: &str = "/mcp";
const OWNER: &str = "fixture-capability";
const ROOT: &str = "fixture-capability";

/// The `SKILL.md` the fixture owner publishes, verbatim.
const ENTRY: &str = "---\nname: fixture-capability\ndescription: Operate the fixture capability through Nession MCP\nlicense: Apache-2.0\nallowed-tools:\n  - Read\n---\n\n# Fixture capability\n\nRead `references/guide.md` before calling `fixture_echo`.\n";
const GUIDE: &str =
    "# Fixture guide\n\nThe fixture capability echoes one message and names its Agent.\n";

fn contribution() -> McpSkillContribution {
    McpSkillContribution::from_static(
        OWNER,
        "9.9.9",
        ROOT,
        &[
            ("SKILL.md", ENTRY.as_bytes()),
            ("references/guide.md", GUIDE.as_bytes()),
        ],
    )
}

/// The fixture Tool: a real typed handler, because a Skill's owner is also the
/// owner of its Tools.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EchoInput {
    /// The Agent this call names.
    agent_id: String,
    /// The message to echo.
    message: String,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct EchoOutput {
    /// The message the fixture echoed.
    message: String,
}

struct EchoTool(&'static str);

#[async_trait]
impl ToolHandler for EchoTool {
    fn name(&self) -> &'static str {
        self.0
    }

    fn description(&self) -> &'static str {
        "echo one message on the named Agent"
    }

    fn input_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::schema_for::<EchoInput>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        nession_mcp::tool::schema_for::<EchoOutput>()
    }

    async fn call(
        &self,
        _context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, nession_mcp::ToolError> {
        let input = nession_mcp::tool::parse_arguments::<EchoInput>(arguments)?;
        nession_mcp::tool::non_empty(&input.agent_id, "agent_id")?;
        Ok(json!({ "message": input.message }))
    }
}

/// One owner contributing Tools **and** its one product Skill.
struct OwningProvider {
    skill: Option<McpSkillContribution>,
    tools: Vec<&'static str>,
    name: &'static str,
}

impl McpToolProvider for OwningProvider {
    fn provider_name(&self) -> &str {
        self.name
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
        Ok(self
            .tools
            .iter()
            .map(|name| Arc::new(EchoTool(name)) as Arc<dyn ToolHandler>)
            .collect())
    }

    fn skill(&self) -> Result<Option<McpSkillContribution>, nession_mcp::SkillPackageError> {
        Ok(self.skill.clone())
    }
}

async fn serve(providers: Vec<Arc<dyn McpToolProvider>>, page_size: usize) -> SocketAddr {
    let cluster: Arc<dyn ClusterBackend> =
        Arc::new(UnavailableClusterBackend::new("no server in this harness"));
    let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
    let service = Arc::new(
        McpService::with_providers(
            ServiceConfig {
                page_size,
                tool_timeout: Duration::from_secs(5),
                ..ServiceConfig::new(TOKEN)
            },
            cluster,
            node,
            providers,
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let served = Arc::clone(&service);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let service = Arc::clone(&served);
            tokio::spawn(async move {
                if let Ok(nession_mcp::http::Sniffed::Http { stream, .. }) =
                    nession_mcp::http::sniff(stream, nession_mcp::http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });
    addr
}

fn uri(addr: SocketAddr) -> String {
    format!("http://{addr}{PATH}")
}

struct Peer;

/// The legacy peer, named so the helper below can return a concrete type.
struct LegacyPeer;

impl ClientHandler for Peer {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.client_info = Implementation::new("nession-skills-test", "1.0.0");
        info
    }
}

/// A modern client on the revision that defines the Skills extension.
async fn modern(addr: SocketAddr) -> RunningService<RoleClient, Peer> {
    Peer.serve_with_lifecycle(
        StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(uri(addr)).auth_header(TOKEN),
        ),
        ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    )
    .await
    .expect("modern client")
}

impl ClientHandler for LegacyPeer {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.client_info = Implementation::new("nession-legacy-test", "1.0.0");
        info.protocol_version = ProtocolVersion::V_2025_03_26;
        info
    }
}

/// A legacy client that performs the `initialize` handshake at 2025-03-26.
async fn legacy(addr: SocketAddr) -> RunningService<RoleClient, LegacyPeer> {
    LegacyPeer
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(uri(addr)).auth_header(TOKEN),
            ),
            ClientLifecycleMode::Initialize,
        )
        .await
        .expect("legacy client")
}

fn providers() -> Vec<Arc<dyn McpToolProvider>> {
    vec![
        Arc::new(OwningProvider {
            name: OWNER,
            tools: vec!["fixture_echo"],
            skill: Some(contribution()),
        }),
        Arc::new(OwningProvider {
            name: "tools-only",
            tools: vec!["fixture_other"],
            skill: None,
        }),
    ]
}

/// The raw HTTP POST the SDK client never makes: an unauthenticated caller.
async fn anonymous_post(method: &str, params: Value) -> (u16, Value) {
    let harness = serve(providers(), 32).await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
    .to_string();
    let raw = post_raw(harness, &body).await;
    (raw.0, raw.1)
}

/// POST without any credential and without the modern per-request metadata.
async fn post_raw(addr: SocketAddr, body: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let text = String::from_utf8_lossy(&response).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let json = text
        .split_once("\r\n\r\n")
        .and_then(|(_, tail)| serde_json::from_str::<Value>(tail).ok())
        .unwrap_or(Value::Null);
    (status, json)
}

/// The baseline shape of a published entry, checked once and reused.
fn assert_entry_matches(skill: &Skill, expected_uri: &str) {
    assert_eq!(skill.uri, expected_uri);
    assert_eq!(skill.frontmatter.name, ROOT);
    assert_eq!(
        skill.frontmatter.description,
        "Operate the fixture capability through Nession MCP"
    );
    assert_eq!(
        skill.frontmatter.extra.get("license"),
        Some(&json!("Apache-2.0")),
        "the verbatim frontmatter keeps the fields Nession did not name"
    );
    let rmcp::model::SkillResources::Files(files) = &skill.resources else {
        panic!("a first-party bundle publishes a static manifest, never a dynamic one");
    };
    assert_eq!(files.len(), 2);
    for file in files {
        assert!(
            file.digest.starts_with("sha256:")
                && file.digest.len() == 7 + 64
                && file.digest[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "digest {:?} is not the canonical lowercase sha256 form",
            file.digest
        );
        assert!(file.size > 0);
    }
}

#[tokio::test]
async fn a_modern_client_discovers_and_reads_the_published_skill() {
    let harness = serve(providers(), 32).await;
    let client = modern(harness).await;

    let capabilities = client.peer_info().expect("peer info").capabilities.clone();
    assert!(
        capabilities.tools.is_some(),
        "Tools stay advertised: {capabilities:?}"
    );
    assert!(
        capabilities.resources.is_some(),
        "SEP-2640 requires the base Resources capability: {capabilities:?}"
    );
    assert!(
        capabilities.supports_skills(),
        "the skills extension is declared: {capabilities:?}"
    );
    assert!(
        !capabilities.supports_directory_read(),
        "resources/directory/read is deliberately not advertised"
    );

    let page: ListSkillsResult = client.list_skills(None).await.expect("skills/list");
    assert_eq!(
        page.skills
            .iter()
            .map(|skill| skill.name().to_string())
            .collect::<Vec<_>>(),
        ["fixture-capability", "nession"],
        "the core bundle plus exactly one Skill for the one owning provider"
    );
    assert_entry_matches(&page.skills[0], &format!("skill://{ROOT}/SKILL.md"));
    assert_eq!(page.next_cursor, None, "one page holds the whole listing");
    assert_eq!(
        (page.ttl_ms, page.cache_scope),
        (
            Some(nession_mcp::protocol::KNOWLEDGE_TTL_MS),
            Some(rmcp::model::CacheScope::Private)
        ),
        "an authenticated catalog is never marked publicly cacheable"
    );
    assert_eq!(
        page.meta
            .as_ref()
            .and_then(|meta| meta.0.get("nession/catalogRevision"))
            .and_then(Value::as_u64),
        Some(1),
        "the generation is observable on the listing too"
    );

    // `skills/get` answers with the identical shape, not a second projection.
    let got = client
        .get_skill(GetSkillRequestParams::new(format!(
            "skill://{ROOT}/SKILL.md"
        )))
        .await
        .expect("skills/get");
    assert_eq!(got.skill, page.skills[0]);

    // Every manifest file is readable by its advertised URI, and every byte
    // matches the digest and size the manifest promised.
    let rmcp::model::SkillResources::Files(files) = &got.skill.resources else {
        panic!("static manifest")
    };
    let expected: BTreeMap<&str, &str> =
        BTreeMap::from([("SKILL.md", ENTRY), ("references/guide.md", GUIDE)]);
    for file in files {
        let read = client
            .read_resource(ReadResourceRequestParams::new(file.uri.clone()))
            .await
            .expect("resources/read");
        assert_eq!(read.contents.len(), 1);
        let rmcp::model::ResourceContents::TextResourceContents {
            uri,
            text,
            mime_type,
            ..
        } = &read.contents[0]
        else {
            panic!("markdown is text content");
        };
        assert_eq!(uri, &file.uri);
        assert_eq!(
            mime_type.as_deref(),
            Some(nession_mcp::skills::SKILL_MIME_TYPE)
        );
        assert_eq!(
            usize::try_from(file.size).expect("fits the test platform"),
            text.len(),
            "{}: the advertised size is the byte size",
            file.uri
        );
        assert_eq!(
            file.digest,
            digest(text.as_bytes()),
            "{}: the advertised digest is the byte digest",
            file.uri
        );
        let path = file
            .uri
            .strip_prefix(&format!("skill://{ROOT}/"))
            .expect("under the root");
        assert_eq!(text.as_str(), expected[path]);
    }

    // `resources/list` enumerates exactly the URIs every published manifest
    // promises — the fixture bundle and the core bundle together — and no URI that
    // belongs to no package.
    let resources: ListResourcesResult = client.list_resources(None).await.expect("resources/list");
    let listed: BTreeSet<String> = resources
        .resources
        .iter()
        .map(|item| item.uri.clone())
        .collect();
    let mut promised: BTreeSet<String> = BTreeSet::new();
    for skill in client.list_all_skills().await.expect("all skills") {
        let rmcp::model::SkillResources::Files(manifest) = &skill.resources else {
            panic!("a first-party bundle publishes a static manifest")
        };
        promised.extend(manifest.iter().map(|file| file.uri.clone()));
    }
    assert_eq!(listed, promised, "resources/list mirrors the manifests");
    for path in ["SKILL.md", "references/guide.md"] {
        assert!(
            listed.contains(&format!("skill://{ROOT}/{path}")),
            "the fixture bundle's own file is listed: {path}"
        );
    }
    client.cancel().await.expect("cancel");
}

/// A tiny stand-in for the digest the endpoint promises, so the test does not
/// depend on a hashing crate: it recomputes SHA-256 through the same primitive the
/// packaging site uses.
/// The `sha256:` digest of `bytes`, from the SDK's own helper.
fn digest(bytes: &[u8]) -> String {
    rmcp::model::sha256_digest(bytes)
}

#[tokio::test]
async fn a_small_page_size_enumerates_everything_exactly_once() {
    // Two owners, one page at a time: the promise is that pagination is complete,
    // not that the default page is convenient.
    let mut second = contribution();
    second.root_name = "second-capability".to_string();
    second.owner_id = "second-capability".to_string();
    second.approved_files[0].bytes =
        b"---\nname: second-capability\ndescription: The second fixture capability\n---\n\n# Second\n"
            .to_vec()
            .into();
    let harness = serve(
        vec![
            Arc::new(OwningProvider {
                name: OWNER,
                tools: vec!["fixture_echo"],
                skill: Some(contribution()),
            }),
            Arc::new(OwningProvider {
                name: "second-capability",
                tools: Vec::new(),
                skill: Some(second),
            }),
        ],
        1,
    )
    .await;
    let client = modern(harness).await;

    let mut uris: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        let params: Option<PaginatedRequestParams> = cursor.map(|value| {
            let mut params = PaginatedRequestParams::default();
            params.cursor = Some(value);
            params
        });
        let page = client.list_skills(params).await.expect("skills/list page");
        uris.extend(page.skills.iter().map(|skill| skill.uri.clone()));
        pages += 1;
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
        assert!(pages < 10, "pagination must terminate");
    }
    // The core bundle is always published, so the fixture owners add two more.
    assert_eq!(pages, 3, "one Skill per page");
    assert_eq!(uris.len(), 3, "no duplicate and no omission");
    let mut unique = uris.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique, uris.clone().sorted(), "each Skill appeared once");

    // The SDK's own aggregator reaches the same set.
    let all = client.list_all_skills().await.expect("list_all_skills");
    assert_eq!(all.len(), 3);
    client.cancel().await.expect("cancel");
}

trait Sorted {
    fn sorted(self) -> Vec<String>;
}

impl Sorted for Vec<String> {
    fn sorted(mut self) -> Self {
        self.sort();
        self
    }
}

#[tokio::test]
async fn unknown_unlisted_and_traversal_uris_are_refused() {
    let harness = serve(providers(), 32).await;
    let client = modern(harness).await;

    let error = client
        .get_skill(GetSkillRequestParams::new("skill://not-published/SKILL.md"))
        .await
        .expect_err("no such Skill");
    assert_eq!(mcp_code(error), ErrorCode::INVALID_PARAMS);

    // A URI inside a published root that the manifest does not list is not served:
    // the manifest is complete, so an unlisted path has no owner to fall back to.
    let error = client
        .read_resource(ReadResourceRequestParams::new(format!(
            "skill://{ROOT}/references/missing.md"
        )))
        .await
        .expect_err("unlisted file");
    // The SDK maps a resource-not-found to invalid-params for a `2026-07-28` peer
    // (`rmcp` handler/server.rs) and keeps -32002 for older ones, so the message is
    // what identifies *this* endpoint as the one that refused it.
    let message = mcp_message(error);
    assert!(
        message.contains("is not a published Nession knowledge file"),
        "{message}"
    );

    for hostile in [
        format!("skill://{ROOT}/../secret.md"),
        format!("skill://{ROOT}/%2e%2e/secret.md"),
        "skill:///SKILL.md".to_string(),
        format!("skill://{ROOT}//SKILL.md"),
        "file:///etc/passwd".to_string(),
        format!("skill://{ROOT}/SKILL.md?raw=1"),
    ] {
        let error = client
            .read_resource(ReadResourceRequestParams::new(hostile.clone()))
            .await
            .expect_err("{hostile} must not resolve");
        // Either protocol-defined refusal is a correct outcome: this endpoint
        // answers -32002 for a URI it does not serve, and an unsafe spelling is
        // rejected as -32602 before it can be resolved. What must never happen is
        // a successful read, and `expect_err` above is that assertion.
        let code = mcp_code(error);
        assert!(
            matches!(
                code,
                ErrorCode::RESOURCE_NOT_FOUND | ErrorCode::INVALID_PARAMS
            ),
            "{hostile}: {code:?}"
        );
        let error = client
            .get_skill(GetSkillRequestParams::new(hostile.clone()))
            .await
            .expect_err("{hostile} is not a published Skill");
        assert_eq!(mcp_code(error), ErrorCode::INVALID_PARAMS, "{hostile}");
    }

    // The optional directory capability is not advertised, so it is not served.
    let error = client
        .read_resource_directory(ReadResourceDirectoryRequestParams::new(format!(
            "skill://{ROOT}"
        )))
        .await
        .expect_err("no directory reads claimed");
    assert_eq!(mcp_code(error), ErrorCode::METHOD_NOT_FOUND);
    client.cancel().await.expect("cancel");
}

fn mcp_code(error: rmcp::service::ServiceError) -> ErrorCode {
    match error {
        rmcp::service::ServiceError::McpError(inner) => inner.code,
        other => panic!("expected an MCP protocol error, got {other:?}"),
    }
}

fn mcp_message(error: rmcp::service::ServiceError) -> String {
    match error {
        rmcp::service::ServiceError::McpError(inner) => inner.message.into_owned(),
        other => panic!("expected an MCP protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn every_new_handler_stays_behind_the_endpoint_credential() {
    // The bearer gate is transport-level and covers the whole method set, which is
    // what makes a direct `skills/get` or `resources/read` as protected as a listing.
    for (method, params) in [
        ("skills/list", json!({})),
        (
            "skills/get",
            json!({ "uri": format!("skill://{ROOT}/SKILL.md") }),
        ),
        ("resources/list", json!({})),
        (
            "resources/read",
            json!({ "uri": format!("skill://{ROOT}/SKILL.md") }),
        ),
        ("tools/list", json!({})),
    ] {
        let (status, body) = anonymous_post(method, params).await;
        assert_eq!(status, 401, "{method}: {body}");
    }
}

#[tokio::test]
async fn a_legacy_peer_keeps_the_baseline_and_is_not_told_about_skills() {
    let harness = serve(providers(), 32).await;
    let client = legacy(harness).await;

    let info = client.peer_info().expect("peer info");
    assert_eq!(info.protocol_version, ProtocolVersion::V_2025_03_26);
    assert!(info.capabilities.tools.is_some());
    assert!(
        info.capabilities.resources.is_none(),
        "a 2025-03-26 peer sees the capability set it has always seen: {:?}",
        info.capabilities
    );
    assert!(
        !info.capabilities.supports_skills(),
        "the extension is not claimed for an incompatible revision"
    );

    // Baseline discovery and calls are unchanged.
    let tools = client.list_tools(None).await.expect("legacy tools/list");
    assert!(
        tools
            .tools
            .iter()
            .any(|tool| tool.name == "nession_server_list_agents"),
        "the baseline Tools are intact"
    );
    assert!(
        tools.tools.iter().any(|tool| tool.name == "fixture_echo"),
        "the contributed Tool is intact"
    );
    let reply = client
        .call_tool(
            CallToolRequestParams::new("fixture_echo").with_arguments(Map::from_iter([
                ("agent_id".to_string(), json!("agent-1")),
                ("message".to_string(), json!("hello")),
            ])),
        )
        .await
        .expect("legacy tools/call");
    assert_eq!(
        reply.structured_content,
        Some(json!({ "message": "hello" }))
    );

    // And the extension surface is not served to it either, not merely unadvertised.
    assert_eq!(
        mcp_code(
            client
                .list_skills(None)
                .await
                .expect_err("legacy skills/list")
        ),
        ErrorCode::METHOD_NOT_FOUND
    );
    assert_eq!(
        mcp_code(
            client
                .get_skill(GetSkillRequestParams::new(format!(
                    "skill://{ROOT}/SKILL.md"
                )))
                .await
                .expect_err("legacy skills/get")
        ),
        ErrorCode::METHOD_NOT_FOUND
    );
    assert_eq!(
        mcp_code(
            client
                .list_resources(None)
                .await
                .expect_err("legacy resources/list")
        ),
        ErrorCode::METHOD_NOT_FOUND
    );
    assert_eq!(
        mcp_code(
            client
                .read_resource(ReadResourceRequestParams::new(format!(
                    "skill://{ROOT}/SKILL.md"
                )))
                .await
                .expect_err("legacy resources/read")
        ),
        ErrorCode::METHOD_NOT_FOUND
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn a_provider_with_many_tools_and_no_skill_publishes_the_tools_only() {
    let harness = serve(
        vec![Arc::new(OwningProvider {
            name: "tools-only",
            tools: vec!["fixture_one", "fixture_two", "fixture_three"],
            skill: None,
        })],
        32,
    )
    .await;
    let client = modern(harness).await;
    let skills = client.list_all_skills().await.expect("skills/list");
    assert_eq!(
        skills.iter().map(Skill::name).collect::<Vec<_>>(),
        vec!["nession".to_string()],
        "the core bundle is always published; three Tools add no Skill"
    );
    client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn a_reconfigured_generation_invalidates_a_cursor_and_a_restart_recovers() {
    // Cursors are bound to the generation that issued them, so a page can never mix
    // two revisions. A refused cursor is restartable, which is the documented
    // recovery for a client that paged across an explicit change.
    let cluster: Arc<dyn ClusterBackend> =
        Arc::new(UnavailableClusterBackend::new("no server in this harness"));
    let node: Arc<dyn NodeBackend> = Arc::new(UnavailableNodeBackend::new("no agent"));
    let service = Arc::new(
        McpService::with_providers(
            ServiceConfig {
                page_size: 1,
                ..ServiceConfig::new(TOKEN)
            },
            cluster,
            node,
            vec![Arc::new(OwningProvider {
                name: OWNER,
                tools: vec!["fixture_echo"],
                skill: Some(contribution()),
            })],
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    let served = Arc::clone(&service);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let service = Arc::clone(&served);
            tokio::spawn(async move {
                if let Ok(nession_mcp::http::Sniffed::Http { stream, .. }) =
                    nession_mcp::http::sniff(stream, nession_mcp::http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });

    let second_provider = Arc::new(OwningProvider {
        name: "second-capability",
        tools: Vec::new(),
        skill: Some({
            let mut second = contribution();
            second.root_name = "second-capability".to_string();
            second.owner_id = "second-capability".to_string();
            second.approved_files[0].bytes =
                b"---\nname: second-capability\ndescription: The second fixture capability\n---\n\n# Second\n"
                    .to_vec()
                    .into();
            second
        }),
    });
    let mut second = contribution();
    second.root_name = "second-capability".to_string();
    second.owner_id = "second-capability".to_string();
    second.approved_files[0].bytes =
        b"---\nname: second-capability\ndescription: The second fixture capability\n---\n\n# Second\n"
            .to_vec()
            .into();

    let client = modern(addr).await;
    let first = client.list_skills(None).await.expect("first page");
    let cursor = first.next_cursor.clone().expect("a second page follows");

    service
        .catalog()
        .reconfigure(&[second_provider])
        .expect("explicit reconfiguration");

    let error = client
        .list_skills(Some(
            PaginatedRequestParams::default().with_cursor(Some(cursor)),
        ))
        .await
        .expect_err("a cursor from a retired generation is refused");
    assert_eq!(mcp_code(error), ErrorCode::INVALID_PARAMS);

    // Restarting the enumeration from the top works and sees the new generation.
    let restarted = client.list_skills(None).await.expect("restarted listing");
    assert_eq!(restarted.skills.len(), 1);
    assert_eq!(
        restarted
            .meta
            .as_ref()
            .and_then(|meta| meta.0.get("nession/catalogRevision"))
            .and_then(Value::as_u64),
        Some(2)
    );
    client.cancel().await.expect("cancel");
}

/// A published `SKILL.md` is exactly the bytes the manifest digests, so a client
/// that activates the Skill can prove it read what was advertised.
#[tokio::test]
async fn the_entry_point_bytes_are_served_verbatim_including_the_frontmatter() {
    let harness = serve(providers(), 32).await;
    let client = modern(harness).await;
    let skill = client
        .get_skill(GetSkillRequestParams::new(format!(
            "skill://{ROOT}/SKILL.md"
        )))
        .await
        .expect("skills/get")
        .skill;
    let read = client
        .read_resource(ReadResourceRequestParams::new(skill.uri.clone()))
        .await
        .expect("resources/read");
    let rmcp::model::ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
        panic!("text");
    };
    assert_eq!(text, ENTRY, "the frontmatter is served verbatim");
    // The advertised name and description came from those same bytes.
    assert_eq!(skill.frontmatter.name, ROOT);
    client.cancel().await.expect("cancel");
}

fn extract_skill_uris(text: &str) -> Vec<String> {
    let mut uris = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("skill://") {
        let after = &rest[start..];
        let end = after
            .find(|ch: char| {
                !(ch.is_ascii_alphanumeric() || matches!(ch, ':' | '/' | '-' | '_' | '.'))
            })
            .unwrap_or(after.len());
        let candidate = after[..end].trim_end_matches('.');
        if candidate.len() > "skill://".len() && !candidate.ends_with('/') {
            uris.push(candidate.to_string());
        }
        rest = &after[end..];
    }
    uris
}

fn assert_no_skill_docs_or_help_tool(name: &str) {
    let lower = name.to_ascii_lowercase();
    for exact in ["nession_skill_read", "nession_docs", "nession_help"] {
        assert_ne!(lower, exact, "forbidden MCP tool exposed: {name}");
    }
    for needle in [
        "_skill",
        "_docs",
        "_help",
        "skill_read",
        "read_skill",
        "list_skill",
        "get_skill",
    ] {
        assert!(
            !lower.contains(needle),
            "forbidden skill/docs/help MCP tool exposed: {name} (matched {needle:?})"
        );
    }
}

#[tokio::test]
async fn initialize_instructions_follow_protocol_era_and_published_catalog() {
    // 1. Modern 2026-07-28 discovery with core + fixture Skill.
    let harness = serve(providers(), 32).await;
    let client = modern(harness).await;
    let info = client.peer_info().expect("peer info");
    assert_eq!(info.protocol_version, ProtocolVersion::V_2026_07_28);
    let instructions = info.instructions.as_deref().expect("instructions");
    assert!(
        instructions.contains("resources/list") && instructions.contains("resources/read"),
        "must direct clients to standard MCP Resources: {instructions}"
    );
    assert!(
        !instructions.contains("call `skills/list`"),
        "must not direct clients to call skills/list as a tool: {instructions}"
    );
    assert!(
        instructions.contains("skill://nession/SKILL.md")
            && instructions.contains(&format!("skill://{ROOT}/SKILL.md")),
        "must enumerate active published Skill entry URIs: {instructions}"
    );
    assert!(
        !instructions.contains("skill://unpublished/SKILL.md"),
        "must never list an unpublished root: {instructions}"
    );
    client.cancel().await.expect("cancel");

    // 2. Modern 2026-07-28 discovery with core only (no fixture).
    let core_harness = serve(Vec::new(), 32).await;
    let core_client = modern(core_harness).await;
    let core_instructions = core_client
        .peer_info()
        .expect("peer info")
        .instructions
        .clone()
        .expect("instructions");
    assert!(
        core_instructions.contains("skill://nession/SKILL.md"),
        "core Skill URI must be listed: {core_instructions}"
    );
    assert!(
        !core_instructions.contains(&format!("skill://{ROOT}/SKILL.md")),
        "removed/unpublished fixture Skill must not be listed: {core_instructions}"
    );
    core_client.cancel().await.expect("cancel");

    // 3. Legacy 2025-03-26 initialize stays strictly Tools-only.
    let legacy_client = legacy(harness).await;
    let legacy_info = legacy_client.peer_info().expect("peer info");
    assert_eq!(legacy_info.protocol_version, ProtocolVersion::V_2025_03_26);
    assert!(legacy_info.capabilities.resources.is_none());
    assert!(!legacy_info.capabilities.supports_skills());
    let legacy_instructions = legacy_info.instructions.as_deref().expect("instructions");
    for forbidden in [
        "resources/list",
        "resources/read",
        "skills/list",
        "skill://",
    ] {
        assert!(
            !legacy_instructions.contains(forbidden),
            "2025-03-26 instructions must remain Tools-only (found {forbidden:?}): {legacy_instructions}"
        );
    }
    legacy_client.cancel().await.expect("cancel");
}

#[tokio::test]
async fn baseline_tool_pointers_resolve_and_zero_skill_tools_exist() {
    let harness = serve(providers(), 32).await;
    let client = modern(harness).await;
    let tools = client.list_tools(None).await.expect("tools/list");
    for tool in &tools.tools {
        assert_no_skill_docs_or_help_tool(&tool.name);
    }

    let baseline = nession_mcp::McpCatalog::baseline().expect("baseline catalog");
    let snapshot = baseline.snapshot();
    let skills = snapshot.skills();

    for required in ["nession_session_create", "nession_agent_session_input"] {
        let tool = snapshot
            .tools()
            .into_iter()
            .find(|t| t.name == required)
            .unwrap_or_else(|| panic!("missing baseline tool {required}"));
        let desc = tool.description.as_deref().unwrap_or("");
        let uris = extract_skill_uris(desc);
        assert!(
            !uris.is_empty(),
            "entry tool {required} must cite a canonical skill:// URI: {desc}"
        );
        for uri in uris {
            let pkg = skills
                .package_for_uri(&uri)
                .unwrap_or_else(|| panic!("{required} cites unresolvable URI {uri}"));
            assert!(
                pkg.entry(&uri).is_some() && pkg.read_result(&uri).is_some(),
                "{required} cites unreadable URI {uri}"
            );
        }
    }

    for tool in snapshot.tools() {
        let desc = tool.description.as_deref().unwrap_or("");
        for uri in extract_skill_uris(desc) {
            let pkg = skills
                .package_for_uri(&uri)
                .unwrap_or_else(|| panic!("{} cites unresolvable URI {uri}", tool.name));
            assert!(
                pkg.entry(&uri).is_some() && pkg.read_result(&uri).is_some(),
                "{} cites unreadable URI {uri}",
                tool.name
            );
        }
    }

    let owners: nession_mcp::OwnerContractsDocument =
        serde_json::from_str(nession_mcp::canonical::OWNER_CONTRACTS_JSON)
            .expect("owner contracts JSON");
    for owner in &owners.owners {
        for tool in &owner.tools {
            assert_no_skill_docs_or_help_tool(&tool.name);
        }
    }

    client.cancel().await.expect("cancel");
}
