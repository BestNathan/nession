//! `nession_server_image_pull_policy_get` — read-only inspection of the
//! Server's redacted effective OCI pull policy (#5790).
//!
//! Strictly read-only and secret-free: never exposes credentials, proxy URLs,
//! or auth headers, and never mutates policy state.

use async_trait::async_trait;
use nession_protocol::contracts::image::v1::ImagePullPolicySummary;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::ToolError;
use crate::tool::{parse_arguments, reply_value, schema_for, ToolContext, ToolHandler};

pub struct NessionServerImagePullPolicyGet;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Arguments {}

/// Stabilized secret-free MCP output for `nession_server_image_pull_policy_get` (#5790).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ImagePullPolicyOutput {
    /// Whether at least one authorized OCI pull origin is configured on the Server.
    pub enabled: bool,
    /// Configured authorized OCI origin authorities and optional repository prefixes, redacted of any credentials or userinfo.
    pub origins: Vec<String>,
    /// Configured cross-authority blob CDN redirect hosts allowed for GET/HEAD redirects.
    pub redirect_hosts: Vec<String>,
    /// Whether any HTTP(S)/ALL proxy environment variable is configured (value never exposed).
    pub proxy_configured: bool,
    /// Whether `HTTPS_PROXY` or `https_proxy` is configured (value never exposed).
    pub https_proxy_configured: bool,
    /// Whether `NO_PROXY` or `no_proxy` is configured (value never exposed).
    pub no_proxy_configured: bool,
}

impl From<ImagePullPolicySummary> for ImagePullPolicyOutput {
    fn from(summary: ImagePullPolicySummary) -> Self {
        Self {
            enabled: summary.enabled,
            origins: summary.origins,
            redirect_hosts: summary.redirect_hosts,
            proxy_configured: summary.proxy_configured,
            https_proxy_configured: summary.https_proxy_configured,
            no_proxy_configured: summary.no_proxy_configured,
        }
    }
}

#[async_trait]
impl ToolHandler for NessionServerImagePullPolicyGet {
    fn name(&self) -> &'static str {
        "nession_server_image_pull_policy_get"
    }

    fn description(&self) -> &'static str {
        "Read-only inspection of the Nession Server's redacted effective OCI pull policy: \
         enabled flag, authorized origin authorities/prefixes (without credentials), allowed \
         blob CDN redirect hosts, and boolean proxy environment presence. Never exposes \
         secrets or mutates policy state."
    }

    fn input_schema(&self) -> Map<String, Value> {
        schema_for::<Arguments>()
    }

    fn output_schema(&self) -> Map<String, Value> {
        schema_for::<ImagePullPolicyOutput>()
    }

    async fn call(
        &self,
        context: &ToolContext,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let _args: Arguments = parse_arguments(arguments)?;
        let reply = context.cluster.image_pull_policy_get().await?;
        if !reply.success {
            return Err(ToolError::backend(reply.error.unwrap_or_else(|| {
                "failed to query Server OCI pull policy".to_string()
            })));
        }
        let Some(policy) = reply.policy else {
            return Err(ToolError::backend(
                "server.image.pull.policy.get returned no policy",
            ));
        };
        reply_value(&ImagePullPolicyOutput::from(policy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recorded, Recording};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn returns_redacted_policy_and_rejects_unknown_arguments() {
        let recorder = Arc::new(Recording::default());
        let handler = NessionServerImagePullPolicyGet;
        let out = handler
            .call(&context(&recorder), arguments(json!({})))
            .await
            .expect("call succeeds");
        assert_eq!(out["enabled"], true);
        assert_eq!(out["origins"], json!(["ghcr.io/bestnathan/"]));
        assert_eq!(
            out["redirect_hosts"],
            json!(["pkg-containers.githubusercontent.com"])
        );
        assert_eq!(out["proxy_configured"], true);
        assert_eq!(out["https_proxy_configured"], true);
        assert_eq!(out["no_proxy_configured"], false);
        assert!(recorder.calls().contains(&Recorded::ImagePullPolicyGet));

        assert!(handler
            .call(&context(&recorder), arguments(json!({ "mutate": true })))
            .await
            .is_err());
    }
}
