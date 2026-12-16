use std::path::Path;

use anyhow::{Context, Result};
use nession_chrome_bridge::installation;

pub fn run(directory: &Path, identity: &installation::Identity) -> Result<()> {
    if installation::uninstall(directory, identity)
        .context("could not remove the Chrome registration")?
    {
        println!("Removed the Nession Chrome native host");
    } else {
        println!("Chrome native host is not installed");
    }
    Ok(())
}
