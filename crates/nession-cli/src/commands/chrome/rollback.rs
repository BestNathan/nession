use super::managed::{activate_path, compatible, finish_hot_reload, lock, owned, store};
use anyhow::{Context, Result};
use nession_chrome_bridge::installation::Identity;
use std::path::Path;

pub async fn run(host: &Path, id: &Identity, no_reload: bool) -> Result<()> {
    let target = {
        let root = store(host)?;
        let _guard = lock(&root)?;
        let root = root.join("installed");
        let previous = root.join("previous");
        let active = root.join("current");
        owned(&active)?.context("no managed Chrome installation")?;
        let target = owned(&previous)?.context("no previous Chrome bundle")?;
        compatible(&target.compatible_nession).await?;
        nession_chrome_bridge::installation::bundle_version(&previous, id)?;
        activate_path(host, id, &previous, &active, true, &active, false)?;
        target
    };
    finish_hot_reload(
        id,
        &target.extension_version,
        Some(&target.commit),
        no_reload,
    )
    .await;
    Ok(())
}
