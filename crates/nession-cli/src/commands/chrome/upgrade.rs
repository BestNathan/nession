use std::path::Path;

use anyhow::{ensure, Result};
use nession_chrome_bridge::installation::Identity;

use super::managed;
use crate::args::ChromeReleaseArgs;

pub async fn run(
    directory: &Path,
    identity: &Identity,
    release: ChromeReleaseArgs,
    development: bool,
    no_reload: bool,
) -> Result<()> {
    ensure!(
        !development,
        "development installations require --extension-dir"
    );
    managed::activate(directory, identity, release, true, no_reload).await
}
