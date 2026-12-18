use std::path::Path;

use anyhow::{Context, Result};
use nession_chrome_bridge::{endpoint, installation, local};

pub async fn run(directory: &Path, identity: &installation::Identity) -> Result<()> {
    match installation::status(directory, identity)
        .context("could not read the Chrome registration")?
    {
        Some(installed) => {
            println!(
                "Installed {} ({})",
                installed.extension_id, installed.version
            );
            println!("{}", installed.manifest.display());
        }
        None => println!("Chrome native host is not installed"),
    }
    match endpoint::socket_path() {
        Ok(path) => match local::agent_status(&path).await {
            Ok((id, name)) => println!("Local Agent {name} ({id})"),
            Err(_) => println!("Local Agent offline"),
        },
        Err(_) => println!("Local Agent offline"),
    }
    Ok(())
}
