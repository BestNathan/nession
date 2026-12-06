//! `nession agent unmount` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    binding_id: String,
    expected_revision: Option<u64>,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::agent_unmount(
        server_url,
        auth_token,
        agent_id,
        binding_id,
        expected_revision,
        request_id,
        json_out,
    )
    .await
}
