//! `nession sessions mounts` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    session_id: String,
    expected_instance_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::session_mounts(
        server_url,
        auth_token,
        session_id,
        expected_instance_id,
        json_out,
    )
    .await
}
