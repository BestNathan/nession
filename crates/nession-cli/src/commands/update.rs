//! `nession update` command -- check for a release, or install one through the
//! same versioned archive rule as `nession install` (#3173).

use crate::update::github::GitHubReleaseClient;
use crate::update::install::{self, InstallRequest};
use crate::update::policy::PolicyOverrides;
use crate::update::version::{compare_versions, VersionStatus};

#[allow(clippy::too_many_arguments)]
pub async fn run(
    check_only: bool,
    target_version: Option<String>,
    dry_run: bool,
    skip_prompt: bool,
    no_restart: bool,
    dir: Option<std::path::PathBuf>,
    include_installer: bool,
    policy_overrides: PolicyOverrides,
) -> Result<(), anyhow::Error> {
    if check_only {
        return check(target_version.as_deref(), dir.as_deref()).await;
    }

    install::run(InstallRequest {
        version: target_version,
        dry_run,
        no_restart,
        approved_services: None,
        dir,
        expected_current: None,
        bootstrap: false,
        bins: Vec::new(),
        // `update` keeps its confirmation prompt; `install` does not.
        prompt: !skip_prompt,
        include_installer,
        policy_overrides,
        local_artifact: None,
    })
    .await?;
    if !dry_run {
        eprintln!(
            "Tip: run `nession skills sync` to refresh local AI client product Skills for this version."
        );
    }
    Ok(())
}

async fn check(
    target_version: Option<&str>,
    dir: Option<&std::path::Path>,
) -> Result<(), anyhow::Error> {
    let home = nession_common::paths::nession_home()?;
    if crate::update::transaction::journal_path(&home).try_exists()? {
        anyhow::bail!("an install journal is pending; recover it before checking for updates");
    }
    let directory = crate::update::handoff::resolve_directory(dir, false)?;
    let current_version = crate::versions::current_version(&directory)?.to_string();
    let client = GitHubReleaseClient::from_env()?;
    let release = match target_version {
        Some(version) => client.fetch_version(version).await?,
        None => client.fetch_latest().await?,
    };
    let latest_version = crate::update::github::parse_release_version(&release)
        .ok_or_else(|| anyhow::anyhow!("Invalid version tag in release: {}", release.tag_name))?;

    println!("Current version: {current_version}");
    println!("Latest version:  {latest_version}");
    match compare_versions(&current_version, &latest_version) {
        VersionStatus::UpToDate => println!("Status: Up to date"),
        VersionStatus::UpdateAvailable { .. } => {
            println!("Status: Update available");
            println!("Run `nession update` to upgrade.");
        }
        VersionStatus::DevelopmentVersion { .. } => {
            println!("Status: Running a development version, latest release is {latest_version}");
        }
    }
    Ok(())
}
