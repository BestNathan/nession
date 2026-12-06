//! `nession sessions mount` (#4930).
use anyhow::Result;

#[allow(clippy::too_many_arguments)]
pub async fn run(
    server_url: &str,
    auth_token: &str,
    session_id: String,
    expected_instance_id: Option<String>,
    image: String,
    name: String,
    replace: bool,
    expected_revision: Option<u64>,
    activate_env: bool,
    temporary: bool,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::session_mount(
        server_url,
        auth_token,
        session_id,
        expected_instance_id,
        image,
        name,
        replace,
        expected_revision,
        activate_env,
        temporary,
        request_id,
        json_out,
    )
    .await
}
