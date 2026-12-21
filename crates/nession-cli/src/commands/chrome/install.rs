use std::path::Path;

use anyhow::{Context, Result};
use nession_chrome_bridge::{endpoint, installation};

pub fn run(directory: &Path, extension: &Path, identity: &installation::Identity) -> Result<()> {
    let extension = extension
        .canonicalize()
        .context("could not resolve Chrome load path")?;
    let installed = installation::install(
        directory,
        &endpoint::socket_path()?,
        &std::env::current_exe()?,
        &extension,
        identity,
    )
    .context("could not install the selected Chrome native host")?;
    println!(
        "Installed {} ({})",
        installed.extension_id, installed.version
    );
    println!("{}", installed.manifest.display());
    println!("Load unpacked: {}", extension.display());
    println!("Reload the extension in Chrome. To pair a new profile, run nession chrome pair and enter the code in the popup.");
    Ok(())
}
