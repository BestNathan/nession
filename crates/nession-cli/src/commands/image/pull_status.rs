//! `nession image pull-status` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    operation_id: String,
    json_out: bool,
) -> Result<()> {
    super::pull_status(server_url, auth_token, operation_id, json_out).await
}
