//! `nession image pull-policy` (#5790).
use anyhow::Result;

pub async fn run(server_url: &str, auth_token: &str, json_out: bool) -> Result<()> {
    super::pull_policy(server_url, auth_token, json_out).await
}
