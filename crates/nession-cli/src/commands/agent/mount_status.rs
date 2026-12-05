//! `nession agent mount-status` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    operation_id: String,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::agent_mount_status(
        server_url,
        auth_token,
        agent_id,
        operation_id,
        json_out,
    )
    .await
}
