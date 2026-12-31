mod install;
pub(crate) mod managed;
mod pair;
pub mod remote;
mod rollback;
mod status;
mod uninstall;
mod upgrade;

use std::ffi::OsString;
use std::path::Path;

use anyhow::{anyhow, Result};
use nession_chrome_bridge::installation::{host_directory, identity};

use crate::args::ChromeAction;

pub fn native_host(args: &[OsString]) -> Option<Result<()>> {
    if args.get(1).is_none_or(|value| value != "__chrome-native") {
        return None;
    }
    let forwarded = args.iter().skip(2).cloned().collect();
    Some(
        nession_chrome_bridge::local::bridge(forwarded)
            .map_err(|_| anyhow!("Nession Chrome bridge unavailable or connection rejected")),
    )
}

pub async fn dispatch(
    action: ChromeAction,
    development: bool,
    profile: Option<&Path>,
) -> Result<()> {
    if matches!(action, ChromeAction::Pair) {
        return pair::run().await;
    }
    let identity = identity(development)?;
    let directory = host_directory(profile)?;
    match action {
        ChromeAction::Install {
            extension_dir: Some(extension_dir),
            ..
        } => install::run(&directory, &extension_dir, &identity),
        ChromeAction::Install { .. } if development => {
            Err(anyhow!("development installations require --extension-dir"))
        }
        ChromeAction::Install { release, .. } => {
            managed::activate(&directory, &identity, release, false).await
        }
        ChromeAction::Upgrade { release } => {
            upgrade::run(&directory, &identity, release, development).await
        }
        ChromeAction::Rollback if !development => rollback::run(&directory, &identity).await,
        ChromeAction::Rollback => Err(anyhow!("rollback requires a release installation")),
        ChromeAction::Status => {
            if !development {
                managed::status(&directory).await?;
            }
            status::run(&directory, &identity).await
        }

        ChromeAction::Uninstall if !development => managed::uninstall(&directory, &identity),
        ChromeAction::Uninstall => uninstall::run(&directory, &identity),
        ChromeAction::Pair => Ok(()),
        _ => Err(anyhow!(
            "remote Chrome action must be dispatched via server"
        )),
    }
}
