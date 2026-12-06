//! `nession image pull` (#4930).
use anyhow::Result;

pub async fn run(
    server_url: &str,
    auth_token: &str,
    oci_ref: String,
    platform: Option<String>,
    tag: Option<String>,
    json_out: bool,
) -> Result<()> {
    super::pull(server_url, auth_token, oci_ref, platform, tag, json_out).await
}
