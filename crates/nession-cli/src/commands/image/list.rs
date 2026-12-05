//! `nession image list` (#4930).
use anyhow::Result;

pub async fn run(server_url: &str, auth_token: &str, json_out: bool) -> Result<()> {
    super::list(server_url, auth_token, json_out).await
}
