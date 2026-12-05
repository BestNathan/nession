//! `nession agent mount` (#4930).
use anyhow::Result;

#[allow(clippy::too_many_arguments)]
pub async fn run(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    image: String,
    name: String,
    replace: bool,
    expected_revision: Option<u64>,
    temporary: bool,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    crate::commands::image::agent_mount(
        server_url,
        auth_token,
        agent_id,
        image,
        name,
        replace,
        expected_revision,
        temporary,
        request_id,
        json_out,
    )
    .await
}
