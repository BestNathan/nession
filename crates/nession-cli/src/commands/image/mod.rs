//! CLI handlers for Image catalog, OCI pull, Agent mount pool, and Session
//! virtual mount commands (#4930).
//!
//! CLI is strictly an operational entry point: all state mutations flow through
//! the canonical Server/Agent Protocol Units (`server.image.*`,
//! `server.agent.image.*`, `server.session.image.*`). Never writes Agent mount
//! state or executes mounts locally.

pub mod inspect;
pub mod list;
pub mod pull;
pub mod pull_status;

use anyhow::{bail, Context, Result};
use nession_protocol::contracts::image::v1::{
    ClientAgentImageMountPayload, ClientAgentImageUnmountPayload, ImageGetPayload,
    ImageListPayload, ImagePullResolvePayload, ImagePullSubmitPayload,
};
use nession_protocol::contracts::session::v1::{
    ClientSessionImageMountPayload, ClientSessionImageMountsPayload,
    ClientSessionImageUnmountPayload, MountLifecycle,
};

use crate::connection::connect;

pub async fn list(server_url: &str, auth_token: &str, json_out: bool) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .list_images(ImageListPayload {
            query: String::new(),
            limit: 100,
            offset: 0,
        })
        .await
        .context("server.image.list failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    if resp.images.is_empty() {
        println!("No images in Server catalog.");
        return Ok(());
    }
    for img in &resp.images {
        println!(
            "{}  {}  {} bytes",
            img.digest.as_deref().unwrap_or("-"),
            img.alias.as_deref().unwrap_or("-"),
            img.size_bytes
        );
    }
    Ok(())
}

pub async fn inspect(
    server_url: &str,
    auth_token: &str,
    image_ref: String,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let (digest, alias) = if image_ref.starts_with("sha256:") {
        (Some(image_ref.clone()), None)
    } else {
        (None, Some(image_ref.clone()))
    };
    let resp = client
        .get_image(ImageGetPayload { digest, alias })
        .await
        .context("server.image.get failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    match resp.image {
        Some(img) => {
            println!("Digest:   {}", img.digest.as_deref().unwrap_or("-"));
            if let Some(alias) = img.alias {
                println!("Alias:    {alias}");
            }
            println!("Size:     {} bytes", img.size_bytes);
            println!("Created:  {}", img.created_at);
        }
        None => {
            bail!(
                "image '{}' not found{}",
                image_ref,
                resp.error.map(|e| format!(": {e}")).unwrap_or_default()
            );
        }
    }
    Ok(())
}

pub async fn pull(
    server_url: &str,
    auth_token: &str,
    oci_ref: String,
    platform: Option<String>,
    tag: Option<String>,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let target_platform = platform.unwrap_or_else(|| "linux/amd64".to_string());
    let resolved = client
        .resolve_image_pull(ImagePullResolvePayload {
            reference: oci_ref,
            platform: target_platform,
            credential_ref: None,
            local_repository: None,
            local_tag: tag.clone(),
        })
        .await
        .context("server.image.pull.resolve failed")?;
    if !resolved.success {
        client.close().await.ok();
        if json_out {
            println!("{}", serde_json::to_string_pretty(&resolved)?);
        }
        bail!(
            "{}",
            resolved
                .error
                .unwrap_or_else(|| "image pull resolve failed".to_string())
        );
    }
    let Some(res) = resolved.resolution else {
        client.close().await.ok();
        bail!("server.image.pull.resolve returned no resolution");
    };
    let resp = client
        .submit_image_pull(ImagePullSubmitPayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            resolution_id: res.resolution_id,
            local_repository: res.suggested_repository,
            local_tag: tag.unwrap_or(res.suggested_tag),
            expected_tag_digest: res.existing_tag_digest,
        })
        .await
        .context("server.image.pull.submit failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        if !resp.success {
            bail!(
                "{}",
                resp.error
                    .unwrap_or_else(|| "image pull failed".to_string())
            );
        }
        return Ok(());
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "image pull failed".to_string())
        );
    }
    if let Some(op_id) = resp.operation_id {
        println!("Pull submitted: operation_id={op_id}");
    }
    if let Some(op) = resp.operation {
        println!("Phase: {:?}", op.phase);
    }
    Ok(())
}

pub async fn pull_status(
    server_url: &str,
    auth_token: &str,
    operation_id: String,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .get_image_pull(&operation_id)
        .await
        .context("server.image.pull.get failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        if !resp.success {
            bail!(
                "{}",
                resp.error
                    .unwrap_or_else(|| "pull status query failed".to_string())
            );
        }
        return Ok(());
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "pull status query failed".to_string())
        );
    }
    if let Some(op) = resp.operation {
        println!("Operation: {}", op.operation_id);
        println!("Phase:     {:?}", op.phase);
        if let Some(digest) = op.manifest_digest {
            println!("Digest:    {digest}");
        }
        if let Some(err) = op.error {
            println!("Error:     {err}");
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_mount(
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
    let mut client = connect(server_url, auth_token).await?;
    let req_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let resp = client
        .agent_image_mount(ClientAgentImageMountPayload {
            agent_id,
            request_id: req_id,
            image_digest: image.clone(),
            alias: name,
            replace,
            expected_revision,
            lifecycle: Some(if temporary {
                MountLifecycle::Temporary
            } else {
                MountLifecycle::Durable
            }),
            created_via: Some("cli".to_string()),
            image_ref: Some(image),
        })
        .await
        .context("server.agent.image.mount failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if let Some(ref m) = resp.mount {
        println!(
            "Mounted binding={} alias={} path={} digest={} revision={}",
            m.binding_id, m.alias, m.access_path, m.mount_digest, m.revision
        );
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "agent image mount failed".to_string())
        );
    }
    Ok(())
}

pub async fn agent_mounts(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .agent_image_mounts(&agent_id)
        .await
        .context("server.agent.image.mounts failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if resp.success {
        println!(
            "Agent {} ({:?}): {} bindings, {} physical mounts",
            resp.agent_id,
            resp.completeness,
            resp.bindings.len(),
            resp.physical_mounts.len()
        );
        match resp.mount_runtime_ready {
            Some(true) => println!("Mount runtime: ready"),
            Some(false) => {
                println!(
                    "Mount runtime: unavailable ({})",
                    resp.mount_runtime_reason.as_deref().unwrap_or("unknown")
                );
                if let Some(ref missing) = resp.mount_runtime_missing {
                    if !missing.is_empty() {
                        println!("Missing prerequisites: {}", missing.join(", "));
                    }
                }
            }
            None => {}
        }
        for b in &resp.bindings {
            println!(
                "  binding={} owner={:?} alias={} path={} digest={} rev={} state={:?}",
                b.binding_id,
                b.owner_type,
                b.alias.as_deref().unwrap_or("-"),
                b.access_path,
                b.mount_digest,
                b.revision,
                b.observed_state
            );
        }
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "agent image mounts query failed".to_string())
        );
    }
    Ok(())
}

pub async fn agent_unmount(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    binding_id: String,
    expected_revision: Option<u64>,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .agent_image_unmount(ClientAgentImageUnmountPayload {
            agent_id,
            binding_id,
            request_id,
            expected_revision,
        })
        .await
        .context("server.agent.image.unmount failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if resp.success {
        println!(
            "Unmounted binding={} released={} physical_unmounted={:?} remaining={:?}",
            resp.binding_id, resp.released, resp.physical_unmounted, resp.remaining_consumers
        );
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "agent image unmount failed".to_string())
        );
    }
    Ok(())
}

pub async fn agent_mount_status(
    server_url: &str,
    auth_token: &str,
    agent_id: String,
    operation_id: String,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .agent_image_operation(&agent_id, &operation_id)
        .await
        .context("server.agent.image.operation failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if let Some(ref op) = resp.operation {
        println!(
            "Operation {} action={} state={:?} binding={}",
            op.operation_id,
            op.action,
            op.observed_state,
            op.binding_id.as_deref().unwrap_or("-")
        );
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "agent image operation query failed".to_string())
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn session_mount(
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
    let mut client = connect(server_url, auth_token).await?;
    let instance_id =
        resolve_session_instance_id(&mut client, &session_id, expected_instance_id).await?;
    let req_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let resp = client
        .session_image_mount(ClientSessionImageMountPayload {
            session_id,
            expected_instance_id: instance_id,
            request_id: req_id,
            image_digest: image.clone(),
            alias: Some(name),
            replace,
            expected_revision,
            lifecycle: Some(if temporary {
                MountLifecycle::Temporary
            } else {
                MountLifecycle::Durable
            }),
            activate_env,
            created_via: Some("cli".to_string()),
            image_ref: Some(image),
        })
        .await
        .context("server.session.image.mount failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if let Some(ref m) = resp.mount {
        println!(
            "Mounted binding={} alias={} path={} digest={} rev={}",
            m.binding_id.as_deref().unwrap_or(&m.mount_id),
            m.alias.as_deref().unwrap_or("-"),
            m.access_path,
            m.mount_digest,
            m.revision.unwrap_or(1)
        );
        if let Some(ref env) = m.env_activation {
            println!(
                "ENV: future_pane_applied={} current_shell={:?} bins={}",
                env.future_pane_applied,
                env.current_shell_state,
                env.bin_paths.join(":")
            );
            if let Some(ref g) = env.guidance {
                println!("Guidance: {g}");
            }
        }
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "session image mount failed".to_string())
        );
    }
    Ok(())
}

pub async fn session_mounts(
    server_url: &str,
    auth_token: &str,
    session_id: String,
    expected_instance_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let resp = client
        .session_image_mounts(ClientSessionImageMountsPayload {
            session_id,
            expected_instance_id,
        })
        .await
        .context("server.session.image.mounts failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if resp.success {
        println!(
            "Session instance={} ({:?}): {} mounts",
            resp.session_instance_id.as_deref().unwrap_or("-"),
            resp.completeness,
            resp.uses.len()
        );
        for u in &resp.uses {
            println!(
                "  binding={} source={:?} alias={} path={} digest={} state={}",
                u.binding_id.as_deref().unwrap_or(&u.mount_id),
                u.source,
                u.alias.as_deref().unwrap_or("-"),
                u.access_path.as_deref().unwrap_or(&u.physical_path),
                u.mount_digest,
                u.state
            );
        }
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "session image mounts query failed".to_string())
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn session_unmount(
    server_url: &str,
    auth_token: &str,
    session_id: String,
    expected_instance_id: Option<String>,
    binding_id: String,
    expected_revision: Option<u64>,
    request_id: Option<String>,
    json_out: bool,
) -> Result<()> {
    let mut client = connect(server_url, auth_token).await?;
    let instance_id =
        resolve_session_instance_id(&mut client, &session_id, expected_instance_id).await?;
    let resp = client
        .session_image_unmount(ClientSessionImageUnmountPayload {
            session_id,
            expected_instance_id: instance_id,
            mount_id: binding_id,
            request_id,
            expected_revision,
        })
        .await
        .context("server.session.image.unmount failed")?;
    client.close().await.ok();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else if resp.success {
        println!(
            "Unmounted binding={} released={} physical_unmounted={:?} remaining={:?}",
            resp.mount_id, resp.released, resp.physical_unmounted, resp.remaining_consumers
        );
    }
    if !resp.success {
        bail!(
            "{}",
            resp.error
                .unwrap_or_else(|| "session image unmount failed".to_string())
        );
    }
    Ok(())
}

/// Resolve the exact `session_instance_id` for a Session when not explicitly
/// supplied on the command line by querying read-only `server.session.image.mounts`.
async fn resolve_session_instance_id(
    client: &mut nession_client::ClientConnection,
    session_id: &str,
    explicit: Option<String>,
) -> Result<String> {
    if let Some(id) = explicit.filter(|s| !s.trim().is_empty()) {
        return Ok(id);
    }
    let resp = client
        .session_image_mounts(ClientSessionImageMountsPayload {
            session_id: session_id.to_string(),
            expected_instance_id: None,
        })
        .await
        .context("querying session instance id")?;
    if !resp.success {
        bail!(
            "cannot resolve session '{}' instance_id: {}",
            session_id,
            resp.error
                .unwrap_or_else(|| "session unavailable".to_string())
        );
    }
    resp.session_instance_id.ok_or_else(|| {
        anyhow::anyhow!(
            "session '{session_id}' did not report an instance_id; pass --expected-instance-id explicitly"
        )
    })
}
