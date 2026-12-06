//! `nession sessions unmount` (#4930).
use anyhow::Result;

#[allow(clippy::too_many_arguments)]
pub async fn run(
    server_url: &str,
    auth_token: &str,
    session_id: String,
    expected_instance_id: Option<String>,
    binding_id: String,
    expected_revision: Option<u64>,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::session_unmount(
        server_url,
        auth_token,
        session_id,
        expected_instance_id,
        binding_id,
        expected_revision,
        request_id,
        json_out,
    )
    .await
}
