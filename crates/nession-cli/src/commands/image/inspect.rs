//! `nession image inspect` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    image_ref: String,
    json_out: bool,
) -> Result<()> {
    super::inspect(server_url, auth_token, image_ref, json_out).await
}
