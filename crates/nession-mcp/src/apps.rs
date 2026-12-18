//! Compile-time verified MCP App resources. The source build without a web
//! artifact deliberately publishes no App resources or descriptor links.

use rmcp::model::{ClientCapabilities, MetaObject, Resource, ResourceContents, Tool};
use serde_json::{json, Map, Value};

pub(crate) const EXTENSION: &str = "io.modelcontextprotocol/ui";
const MIME: &str = "text/html;profile=mcp-app";

struct AppResource {
    tool: &'static str,
    uri: &'static str,
    html: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/mcp_apps.rs"));

pub(crate) fn supports(capabilities: Option<ClientCapabilities>) -> bool {
    !APPS.is_empty()
        && capabilities
            .and_then(|capabilities| capabilities.extensions)
            .and_then(|extensions| extensions.get(EXTENSION).cloned())
            .and_then(|extension| extension.get("mimeTypes").cloned())
            .and_then(|types| types.as_array().cloned())
            .is_some_and(|types| types.iter().any(|mime| mime == MIME))
}

pub(crate) fn available() -> bool {
    !APPS.is_empty()
}

fn resource_meta() -> MetaObject {
    MetaObject(serde_json::Map::from_iter([(
        "ui".into(),
        Value::Object(Map::from_iter([(
            "csp".into(),
            Value::Object(Map::from_iter([
                ("connectDomains".into(), json!([])),
                ("resourceDomains".into(), json!([])),
            ])),
        )])),
    )]))
}

pub(crate) fn attach(tools: &mut [Tool]) {
    for tool in tools {
        if let Some(app) = APPS.iter().find(|app| app.tool == tool.name) {
            tool.meta.get_or_insert_with(MetaObject::new).0.insert(
                "ui".into(),
                Value::Object(Map::from_iter([
                    ("resourceUri".into(), json!(app.uri)),
                    ("visibility".into(), json!(["model", "app"])),
                ])),
            );
        }
    }
}

pub(crate) fn resources() -> Vec<Resource> {
    APPS.iter()
        .map(|app| {
            Resource::new(app.uri, app.tool)
                .with_mime_type(MIME)
                .with_meta(resource_meta())
                .with_size(app.html.len() as u64)
        })
        .collect()
}

pub(crate) fn read(uri: &str) -> Option<ResourceContents> {
    APPS.iter().find(|app| app.uri == uri).map(|app| {
        ResourceContents::text(app.html, app.uri)
            .with_mime_type(MIME)
            .with_meta(resource_meta())
    })
}
