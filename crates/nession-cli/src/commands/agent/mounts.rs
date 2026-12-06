//! `nession agent mounts` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::agent_mounts(server_url, auth_token, agent_id, json_out).await
}
