//! Versioned release installation: archive Current, install an older release,
//! or make a newer release Current.
//!
//! Every entry point (`nession install`, `nession update`, and the delegation
//! from `scripts/install.sh`) converges here. The rule is the one in #3173:
//!
//! - target == Current: idempotent, no side effects;
//! - target < Current: install only into `versions/<target>/`; Current and
//!   every other archive stay untouched;
//! - target > Current: archive Current's binaries, configuration and durable
//!   state into `versions/<current>/`, then make the target Current.
//!
//! Current replacement keeps the live-writer barrier until the installation
//! lifecycle owner can prove and maintain writer exclusion across releases.
//!
//! The filesystem half is a recoverable transaction owned by
//! [`crate::update::transaction`]: a complete archive is assembled in staging
//! and published by one rename, the old release's generated server paths move
//! with its home, and an interrupted transaction is rolled back (or proven
//! complete) by the next CLI invocation instead of leaving a half-installed
//! release (#3232 F1/F4).
//!
//! The filesystem half is separated from the network half so the archive
//! transaction, idempotence and rollback are testable against a temporary tree.

use crate::lifecycle::lock::LifecycleLock;
use crate::update::github::{self, GitHubReleaseClient};
use crate::update::policy::{self, PolicyOverrides, TransferPolicy};
use crate::update::progress::{CancelToken, Event, FailureReport, Phase, Reporter};
use crate::update::{download, transaction};
use crate::versions;
use anyhow::{bail, Context, Result};
use semver::Version;
use std::fs;
use std::path::{Path, PathBuf};

/// A verified local release artifact handed off by the installer bootstrap
/// (#4660 Fix Direction 6). The shell downloads and checksum-verifies the
/// archive once, then passes its owner-private staged path and expected digest
/// here so the canonical installer never re-downloads the same asset. The CLI
/// independently re-hashes the file and proves version/platform/identity before
/// any mutation; an unchecked local file is never installed.
#[derive(Debug, Clone)]
pub struct LocalArtifact {
    /// Owner-private staged tarball path.
    pub path: PathBuf,
    /// Expected SHA256 (hex) the bootstrap verified against checksums.txt.
    pub sha256: String,
}

/// One install/update request.
#[derive(Debug, Clone)]
pub struct InstallRequest {
    /// `None` means the latest release; `Some` is an explicit SemVer target.
    pub version: Option<String>,
    pub dry_run: bool,
    pub no_restart: bool,
    pub approved_services: Option<String>,
    pub dir: Option<PathBuf>,
    pub expected_current: Option<String>,
    pub bootstrap: bool,
    pub bins: Vec<String>,
    /// Ask before mutating (the `update` flow); explicit `install` does not.
    pub prompt: bool,
    /// `nession update --include-installer`.
    pub include_installer: bool,
    /// Explicit CLI timeout/retry overrides (#4592 §8.1).
    pub policy_overrides: PolicyOverrides,
    /// A bootstrap-verified local artifact to install without re-downloading.
    pub local_artifact: Option<LocalArtifact>,
}

/// What the plan will do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPlan {
    /// Target is already Current.
    NoOp,
    /// Install into an archived release home only.
    ArchiveOnly { target_dir: PathBuf },
    /// Move Current into an archive and make the target Current.
    ReplaceCurrent { archive_dir: PathBuf },
}

/// What actually happened.
#[derive(Debug)]
pub enum InstallOutcome {
    Delegated(std::process::ExitStatus),
    Fresh {
        version: Version,
        directory: PathBuf,
    },
    Preview {
        current: Option<Version>,
        target: Version,
    },
    Cancelled {
        current: Version,
        target: Version,
    },
    NoOp {
        current: Version,
        version: Version,
    },
    ArchivedOnly {
        current: Version,
        version: Version,
        path: PathBuf,
    },
    Replaced {
        from: Version,
        to: Version,
        archive: PathBuf,
        recovered: bool,
    },
}

/// Decide the operation without touching the filesystem.
pub fn plan(layout: &versions::Layout, target: &Version) -> Result<InstallPlan> {
    let versions_root = layout.home.join("versions");
    if target == &layout.current {
        return Ok(InstallPlan::NoOp);
    }
    if target < &layout.current {
        let target_dir = versions_root.join(target.to_string());
        if target_dir.exists() {
            if versions::is_complete_archive(&target_dir) {
                return Ok(InstallPlan::NoOp);
            }
            bail!(
                "archive {} exists but is incomplete; remove it before reinstalling {}",
                target_dir.display(),
                target
            );
        }
        return Ok(InstallPlan::ArchiveOnly { target_dir });
    }
    for name in versions::RELEASE_BINARIES {
        if !layout.install_dir.join(name).is_file() {
            bail!(
                "the Current installation is incomplete: {} is missing; refusing to replace it",
                layout.install_dir.join(name).display()
            );
        }
    }
    let archive_dir = versions_root.join(layout.current.to_string());
    if archive_dir.exists() {
        bail!(
            "archive {} already exists; refusing to overwrite archived release {}",
            archive_dir.display(),
            layout.current
        );
    }
    Ok(InstallPlan::ReplaceCurrent { archive_dir })
}

/// Run a full install/update, including the download and checksum.
///
/// Emits one authoritative versioned result line (`nession-install-result-v1`)
/// on both success and failure (#4660 Fix Direction 1). The shell bootstrap
/// consumes that line instead of inferring completeness from directories or
/// asserting rollback from a nonzero exit. The transaction owner — not the
/// caller — decides whether Current is committed/unchanged/rolled-back/
/// recovery-blocked.
pub async fn run(request: InstallRequest) -> Result<()> {
    let cancel = CancelToken::new();
    install_signal_handlers(cancel.clone());
    let reporter = Reporter::new();
    let result = async {
        let resolved = policy::resolve(&request.policy_overrides).context(Phase::Preflight)?;
        run_inner(request, &resolved, &cancel, &reporter).await
    }
    .await;
    match result {
        Ok(InstallOutcome::Delegated(status)) => {
            use std::os::unix::process::ExitStatusExt;
            if status.success() {
                return Ok(());
            }
            std::process::exit(
                status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
            );
        }
        Ok(outcome) => {
            report(&outcome);
            emit_success_result(&outcome);
            Ok(())
        }
        Err(error) => {
            // The failure contract: phase, category, retryability, Current
            // state and the safe next action. The transaction owner reports its
            // proven Current state inside the error chain; pre-lock failures
            // never mutated Current.
            let phase = phase_from_error_chain(&error);
            let report = classify_failure(phase, &error);
            eprintln!("{}", report.render());
            emit_failure_result(&report);
            Err(error)
        }
    }
}

/// The canonical versioned result line consumed by `scripts/install.sh`.
///
/// `outcome` is the transaction's proven effect on Current; `result` is whether
/// the requested operation succeeded. Coverage is reported separately so a
/// committed upgrade with non-fatal archive gaps is never mistaken for a
/// rollback. No credential/config text appears here.
fn emit_result_line(
    outcome: crate::update::progress::CurrentState,
    ok: bool,
    from: Option<&Version>,
    to: Option<&Version>,
    archive: Option<&Path>,
    coverage_complete: Option<bool>,
) {
    println!(
        "{}",
        result_line(outcome, ok, from, to, archive, coverage_complete)
    );
}

/// The canonical versioned result line as a string (testable contract).
pub fn result_line(
    outcome: crate::update::progress::CurrentState,
    ok: bool,
    from: Option<&Version>,
    to: Option<&Version>,
    archive: Option<&Path>,
    coverage_complete: Option<bool>,
) -> String {
    let mut line = format!(
        "nession-install-result-v1 outcome={} result={}",
        outcome.label(),
        if ok { "ok" } else { "failed" }
    );
    if let Some(from) = from {
        line.push_str(&format!(" from={from}"));
    }
    if let Some(to) = to {
        line.push_str(&format!(" to={to}"));
    }
    if let Some(archive) = archive {
        line.push_str(&format!(" archive={}", archive.display()));
    }
    if let Some(complete) = coverage_complete {
        line.push_str(&format!(
            " coverage={}",
            if complete { "complete" } else { "gaps" }
        ));
    }
    line
}

fn emit_success_result(outcome: &InstallOutcome) {
    use crate::update::progress::CurrentState;
    match outcome {
        InstallOutcome::Delegated(_) => unreachable!(),
        InstallOutcome::Fresh { version, .. } => emit_result_line(
            CurrentState::Committed,
            true,
            None,
            Some(version),
            None,
            None,
        ),
        InstallOutcome::Preview { current, target } => println!(
            "{} operation=dry-run",
            result_line(
                CurrentState::Unchanged,
                true,
                current.as_ref(),
                Some(target),
                None,
                None
            )
        ),
        InstallOutcome::Cancelled { current, target } => println!(
            "{} operation=cancelled",
            result_line(
                CurrentState::Unchanged,
                true,
                Some(current),
                Some(target),
                None,
                None
            )
        ),
        InstallOutcome::NoOp { current, version } => emit_result_line(
            crate::update::progress::CurrentState::Unchanged,
            true,
            Some(current),
            Some(version),
            None,
            None,
        ),
        InstallOutcome::ArchivedOnly {
            current,
            version,
            path,
        } => emit_result_line(
            crate::update::progress::CurrentState::Unchanged,
            true,
            Some(current),
            Some(version),
            Some(path),
            None,
        ),
        InstallOutcome::Replaced {
            from,
            to,
            archive,
            recovered,
        } => {
            let coverage_complete = crate::update::snapshot::read_manifest(archive)
                .map(|manifest| manifest.state_complete);
            let line = result_line(
                CurrentState::Committed,
                true,
                Some(from),
                Some(to),
                Some(archive),
                coverage_complete,
            );
            let operation = if *recovered {
                " operation=recovery"
            } else {
                ""
            };
            println!("{line}{operation}");
        }
    }
}

fn emit_failure_result(report: &FailureReport) {
    println!(
        "{} phase={} retryable={} category={}",
        result_line(report.current_state, false, None, None, None, None),
        report.phase.label(),
        report.retryable,
        report.category
    );
}

/// Register SIGINT/SIGTERM on the one cooperative cancellation path.
///
/// Cancellation stops the work at the next safe boundary; it never interrupts
/// a rename/fsync/SQLite write in flight. SIGKILL/power loss is recovered from
/// the journal on the next invocation, not here (#4592 §8.3).
fn install_signal_handlers(cancel: CancelToken) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        for kind in [SignalKind::interrupt(), SignalKind::terminate()] {
            if let Ok(mut stream) = signal(kind) {
                let cancel = cancel.clone();
                tokio::spawn(async move {
                    if stream.recv().await.is_some() {
                        cancel.cancel();
                    }
                });
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = cancel;
    }
}

fn phase_from_error_chain(error: &anyhow::Error) -> Phase {
    use transaction::TransactionFailure;
    error.downcast_ref::<Phase>().copied().unwrap_or_else(|| {
        match error.downcast_ref::<super::UpdateError>() {
            Some(super::UpdateError::LockTimeout { .. }) => Phase::WaitLock,
            Some(super::UpdateError::ChecksumMismatch { .. }) => Phase::Verify,
            _ if matches!(
                error.downcast_ref::<TransactionFailure>(),
                Some(TransactionFailure::RecoveryBlocked)
            ) =>
            {
                Phase::Recovery
            }
            _ if matches!(
                error.downcast_ref::<TransactionFailure>(),
                Some(TransactionFailure::RolledBack)
            ) =>
            {
                Phase::Rollback
            }
            _ => Phase::ResolveRelease,
        }
    })
}

fn classify_failure(phase: Phase, error: &anyhow::Error) -> FailureReport {
    use crate::update::progress::CurrentState;
    use transaction::TransactionFailure;
    if let Some(verdict) = error.downcast_ref::<TransactionFailure>() {
        let (category, current_state, retryable, next_action) = match verdict {
            TransactionFailure::RolledBack => (
                "install-rolled-back",
                CurrentState::RolledBack,
                true,
                "inspect the cause before retrying",
            ),
            TransactionFailure::RecoveryBlocked => (
                "install-recovery-blocked",
                CurrentState::RecoveryBlocked,
                false,
                "resolve the reported conflict with the journal retained before retrying",
            ),
        };
        return FailureReport {
            phase,
            category,
            retryable,
            current_state,
            cause: format!("{error:#}"),
            next_action: next_action.to_owned(),
        };
    }

    // An underlying transport or lock error supplies its own guidance.
    if let Some(update_error) = error.downcast_ref::<super::UpdateError>() {
        return FailureReport::from_update_error(phase, update_error);
    }
    FailureReport {
        phase,
        category: "install-error",
        retryable: true,
        current_state: CurrentState::Unchanged,
        cause: format!("{error:#}"),
        next_action: "inspect the cause; a retained journal is recovered on the next command"
            .to_string(),
    }
}

async fn recover_locked(
    lock: &LifecycleLock,
    home: &Path,
    install_dir: &Path,
    no_restart: bool,
) -> Result<Option<InstallOutcome>> {
    let result = async {
        if !transaction::journal_path(home).try_exists()? {
            return Ok::<_, anyhow::Error>(None);
        }
        match transaction::services::recover_pending(lock, home, install_dir, no_restart).await? {
            Some(transaction::Recovery::Completed { from, to }) => {
                let from = Version::parse(&from)?;
                Ok(Some(InstallOutcome::Replaced {
                    archive: home.join("versions").join(from.to_string()),
                    from,
                    to: Version::parse(&to)?,
                    recovered: true,
                }))
            }
            Some(recovered) => {
                report_recovery(recovered);
                Ok(None)
            }
            None => {
                crate::lifecycle::discovery::require_stopped(lock)?;
                report_recovery(transaction::recover_for_installation_locked(
                    home,
                    install_dir,
                )?);
                Ok(None)
            }
        }
    }
    .await;
    result
        .context(transaction::TransactionFailure::RecoveryBlocked)
        .context(Phase::Recovery)
}

async fn run_inner(
    mut request: InstallRequest,
    resolved: &TransferPolicy,
    cancel: &CancelToken,
    reporter: &Reporter,
) -> Result<InstallOutcome> {
    let home = nession_common::paths::installation_home().context(Phase::Preflight)?;
    if request.dry_run
        && transaction::journal_path(&home)
            .try_exists()
            .context(Phase::Recovery)?
    {
        return Err(anyhow::anyhow!(
            "an install journal is pending; recover it before requesting a dry run"
        ))
        .context(transaction::TransactionFailure::RecoveryBlocked)
        .context(Phase::Recovery);
    }
    if home.exists() {
        super::handoff::owned_directory(&home).context(Phase::Preflight)?;
    }
    let install_dir = super::handoff::resolve_directory(request.dir.as_deref(), request.bootstrap)
        .context(Phase::Preflight)?;
    println!("Installation: {}", install_dir.display());
    if !request.dry_run && transaction::journal_path(&home).try_exists()? {
        let guard =
            LifecycleLock::acquire_bounded(resolved.lock_wait, |_| {}).context(Phase::WaitLock)?;
        if let Some(outcome) =
            recover_locked(&guard, &home, &install_dir, request.no_restart).await?
        {
            return Ok(outcome);
        }
    }
    if request.bootstrap && !install_dir.join("nession").exists() {
        return bootstrap_fresh(&request, &home, &install_dir, resolved, cancel, reporter);
    }
    if !request.bins.is_empty() {
        bail!(
            "--bins requires a fresh installation at {}",
            install_dir.display()
        );
    }
    super::handoff::validate_installed_cli(&install_dir).context(Phase::Preflight)?;
    let layout = versions::Layout {
        current: versions::current_version(&install_dir)?,
        home,
        install_dir,
    };
    super::handoff::require_current_floor(&layout.install_dir.join("nession"), &layout.current)
        .context(Phase::Preflight)?;

    if let Some(raw) = request.version.as_deref() {
        let hinted = versions::normalize_version(raw)?;
        if request.expected_current.is_none() && plan(&layout, &hinted)? == InstallPlan::NoOp {
            return Ok(InstallOutcome::NoOp {
                current: layout.current,
                version: hinted,
            });
        }
    }

    if let Some(local) = request.local_artifact.as_ref() {
        let raw = request
            .version
            .as_deref()
            .context("a local artifact requires an explicit target version")
            .context(Phase::Preflight)?;
        let target = versions::normalize_version(raw)?;
        let plan = plan(&layout, &target).context(Phase::Preflight)?;
        println!("Current release: {}", layout.current);
        println!("Target release:  {target}");
        if request.dry_run {
            println!("[dry-run] Would verify and install the local artifact.");
            return Ok(InstallOutcome::Preview {
                current: Some(layout.current),
                target,
            });
        }
        let expected = super::handoff::CurrentPin::capture(&layout).context(Phase::Preflight)?;
        if let Some(pin) = &request.expected_current {
            expected.check(pin).context(Phase::Preflight)?;
        }
        let tmp = tempfile::Builder::new()
            .prefix("nession-apply-")
            .tempdir()?;
        let artifact = LocalArtifact {
            path: tmp.path().join("artifact.tar.gz"),
            sha256: local.sha256.clone(),
        };
        fs::copy(&local.path, &artifact.path)?;
        verify_and_extract_local_artifact(&artifact, tmp.path(), reporter)?;
        let prepared = PreparedInstall {
            staged: tmp.path(),
            layout: &layout,
            target: &target,
            plan: &plan,
            expected: &expected,
        };
        return prepared
            .apply(&artifact, &request, resolved.lock_wait, cancel, reporter)
            .await;
    }

    let client = GitHubReleaseClient::from_env_with_policy(resolved)?;
    if !request.dry_run {
        download::prune_stale_partials(&layout.home, std::time::Duration::from_secs(7 * 24 * 3600));
    }
    let requested = request
        .version
        .as_deref()
        .map(versions::normalize_version)
        .transpose()?;
    let release = match &requested {
        Some(version) => client.fetch_version(&version.to_string()).await?,
        None => client.fetch_latest().await?,
    };
    let target = github::parse_release_version(&release)
        .context("release metadata did not report a valid SemVer tag")?;
    if let Some(requested) = requested {
        if requested != target {
            bail!("the requested release {requested} differs from the resolved release {target}");
        }
    }
    let plan = plan(&layout, &target).context(Phase::Preflight)?;

    println!("Current release: {}", layout.current);
    println!("Target release:  {target}");
    match &plan {
        InstallPlan::NoOp => {
            println!("Already at release {target}; nothing to do.");
            return Ok(InstallOutcome::NoOp {
                current: layout.current,
                version: target,
            });
        }
        InstallPlan::ArchiveOnly { target_dir } => {
            println!("Plan: install {target} into {}", target_dir.display());
        }
        InstallPlan::ReplaceCurrent { archive_dir } => {
            println!(
                "Plan: archive Current ({}) into {} and install {target} as Current",
                layout.current,
                archive_dir.display()
            );
        }
    }

    let asset = client.find_platform_asset(&release)?;
    if request.dry_run {
        println!("[dry-run] Would verify SHA256 and apply the plan above.");
        return Ok(InstallOutcome::Preview {
            current: Some(layout.current),
            target,
        });
    }
    if request.prompt && matches!(plan, InstallPlan::ReplaceCurrent { .. }) {
        let guard =
            LifecycleLock::acquire_bounded(resolved.lock_wait, |_| {}).context(Phase::WaitLock)?;
        if request.no_restart {
            crate::lifecycle::discovery::require_stopped(&guard)
                .context("--no-restart forbids interrupting a running service")
                .context(Phase::Preflight)?;
        }
        let (consent, affected) = transaction::services::preview(&guard, &layout)
            .await
            .context(Phase::Preflight)?;
        request.approved_services = Some(consent);
        if !affected.is_empty() {
            println!(
                "Services that will briefly stop and restart: {}",
                affected.join(", ")
            );
        }
    }
    if request.prompt {
        use std::io::Write;
        print!("Continue? [y/N] ");
        std::io::stdout().flush()?;
        let (sender, mut answer) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut input = String::new();
            let _ = sender.send(std::io::stdin().read_line(&mut input).map(|_| input));
        });
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(50));
        let input = loop {
            tokio::select! {
                result = &mut answer => break result??,
                _ = interval.tick() => {
                    if cancel.is_cancelled() { break String::new(); }
                }
            }
        };
        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            return Ok(InstallOutcome::Cancelled {
                current: layout.current,
                target,
            });
        }
    }

    let expected = super::handoff::CurrentPin::capture(&layout).context(Phase::Preflight)?;
    let tmp_dir = download::temp_extract_dir()?;
    let result = download_and_apply(
        &client,
        &release,
        &asset.name,
        &asset.browser_download_url,
        &tmp_dir,
        &layout,
        &target,
        &plan,
        &expected,
        &request,
        cancel,
        reporter,
    )
    .await;
    let _ = fs::remove_dir_all(&tmp_dir);
    let outcome = result?;

    if request.include_installer
        && !matches!(outcome, InstallOutcome::Delegated(status) if !status.success())
    {
        println!("Downloading install.sh...");
        match download::download_installer(client.asset_client(), &release, &layout.install_dir)
            .await
        {
            Ok(path) => println!("  ✓ install.sh -> {}", path.display()),
            Err(error) => eprintln!("   install.sh ({error})"),
        }
    }

    Ok(outcome)
}

fn bootstrap_fresh(
    request: &InstallRequest,
    home: &Path,
    install_dir: &Path,
    policy: &TransferPolicy,
    cancel: &CancelToken,
    reporter: &Reporter,
) -> Result<InstallOutcome> {
    if request.expected_current.is_some() {
        bail!("the expected Current disappeared before target apply");
    }
    let local = request
        .local_artifact
        .as_ref()
        .context("fresh bootstrap requires a verified artifact")?;
    let target = versions::normalize_version(
        request
            .version
            .as_deref()
            .context("missing bootstrap target")?,
    )?;
    let names = if request.bins.is_empty() {
        versions::RELEASE_BINARIES.to_vec()
    } else {
        let names: std::collections::BTreeSet<_> =
            request.bins.iter().map(String::as_str).collect();
        if !names
            .iter()
            .all(|name| versions::RELEASE_BINARIES.contains(name))
        {
            bail!("--bins accepts only nession,nession-agent,nession-server");
        }
        names.into_iter().collect()
    };

    println!("Current release: none");
    println!("Target release:  {target}");
    println!(
        "Plan: install {} at {}",
        names.join(", "),
        install_dir.display()
    );
    if request.dry_run {
        return Ok(InstallOutcome::Preview {
            current: None,
            target,
        });
    }
    let tmp = tempfile::Builder::new()
        .prefix("nession-bootstrap-")
        .tempdir()?;
    let artifact = LocalArtifact {
        path: tmp.path().join("artifact.tar.gz"),
        sha256: local.sha256.clone(),
    };
    fs::copy(&local.path, &artifact.path).context(Phase::Verify)?;
    verify_and_extract_local_artifact(&artifact, tmp.path(), reporter)?;
    super::handoff::require_capability(&tmp.path().join("nession"), &target)
        .context(Phase::Verify)?;
    if !super::handoff::running_verified_target(&tmp.path().join("nession"))? {
        bail!("fresh bootstrap must run from the verified target");
    }
    let lock = LifecycleLock::acquire_bounded(policy.lock_wait, |elapsed| {
        reporter.emit(Event::LockWait { elapsed });
    })
    .context(Phase::WaitLock)?;
    cancel.check(Phase::WaitLock).context(Phase::WaitLock)?;
    if home.exists() {
        crate::lifecycle::discovery::require_stopped(&lock).context(Phase::Preflight)?;
    }
    report_recovery(
        transaction::recover_for_installation_locked(home, install_dir).context(Phase::Recovery)?,
    );
    let mut private = fs::DirBuilder::new();
    use std::os::unix::fs::DirBuilderExt;
    private.mode(0o700).recursive(true).create(home)?;
    fs::create_dir_all(install_dir)?;
    let install_dir = super::handoff::owned_directory(install_dir)?;
    super::handoff::owned_directory(home)?;
    reporter.emit(Event::PhaseStarted {
        phase: Phase::Publish,
    });
    transaction::publish_fresh(home, &install_dir, tmp.path(), &target, &names)
        .context(Phase::Publish)?;
    Ok(InstallOutcome::Fresh {
        version: target,
        directory: install_dir,
    })
}

fn report_recovery(recovery: transaction::Recovery) {
    if let Some(message) = recovery.describe() {
        println!("{message}");
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_and_apply(
    client: &GitHubReleaseClient,
    release: &github::ReleaseInfo,
    asset_name: &str,
    asset_url: &str,
    tmp_dir: &std::path::Path,
    layout: &versions::Layout,
    target: &Version,
    plan: &InstallPlan,
    expected_current: &super::handoff::CurrentPin,
    request: &InstallRequest,
    cancel: &CancelToken,
    reporter: &Reporter,
) -> Result<InstallOutcome> {
    let policy = client.policy();
    let tarball = tmp_dir.join(asset_name);

    // Verified release identity and expected SHA256 come first; the asset is
    // then streamed into a private partial, never a whole-response buffer.
    // Download/checksum/extract all happen BEFORE the lifecycle lock: no
    // network transfer or retry runs under the lock (#4592 §8.2).
    reporter.emit(Event::PhaseStarted {
        phase: Phase::DownloadChecksums,
    });
    let checksums = client
        .download_checksums(release)
        .await
        .context(Phase::DownloadChecksums)?;
    let expected =
        download::expected_checksum(&checksums, asset_name).context(Phase::DownloadChecksums)?;

    cancel
        .check(Phase::DownloadAsset)
        .context(Phase::DownloadAsset)?;
    reporter.emit(Event::PhaseStarted {
        phase: Phase::DownloadAsset,
    });
    let part = download::partial_cache_dir(&layout.home).join(asset_name);
    let started = std::time::Instant::now();
    let bytes = download::download_asset(
        client.asset_client(),
        asset_url,
        &tarball,
        &part,
        policy,
        cancel,
        reporter,
    )
    .await
    .context(Phase::DownloadAsset)?;
    reporter.emit(Event::PhaseDone {
        phase: Phase::DownloadAsset,
        elapsed: started.elapsed(),
    });

    reporter.emit(Event::PhaseStarted {
        phase: Phase::Verify,
    });
    let artifact = LocalArtifact {
        path: tarball,
        sha256: expected,
    };
    if let Err(error) = verify_and_extract_local_artifact(&artifact, tmp_dir, reporter) {
        let _ = fs::remove_file(&part);
        return Err(error);
    }
    let _ = bytes;
    let prepared = PreparedInstall {
        staged: tmp_dir,
        layout,
        target,
        plan,
        expected: expected_current,
    };
    prepared
        .apply(&artifact, request, policy.lock_wait, cancel, reporter)
        .await
}

/// Independently verify and safely extract a bootstrap-handed local artifact
/// (#4660 Fix Direction 6). Re-hashes the file against the expected digest,
/// extracts only the three named binaries (no path escape) and refuses a
/// partial release. Pure filesystem verification — no network, no Current
/// mutation — so the tamper/partial negatives are deterministically testable.
pub fn verify_and_extract_local_artifact(
    local: &LocalArtifact,
    tmp_dir: &Path,
    reporter: &Reporter,
) -> Result<()> {
    reporter.emit(Event::PhaseStarted {
        phase: Phase::Verify,
    });
    if !local.path.is_file() {
        return Err(anyhow::anyhow!(
            "the staged local artifact {} does not exist; refusing an unchecked install",
            local.path.display()
        ))
        .context(Phase::Verify);
    }
    let actual = download::sha256_file(&local.path).context(Phase::Verify)?;
    if !actual.eq_ignore_ascii_case(local.sha256.trim()) {
        return Err(super::UpdateError::ChecksumMismatch {
            expected: local.sha256.trim().to_owned(),
            actual,
        })
        .context(Phase::Verify);
    }
    reporter.emit(Event::Note("Local artifact checksum verified.".to_string()));
    reporter.emit(Event::PhaseStarted {
        phase: Phase::Extract,
    });
    download::extract_binaries(&local.path, tmp_dir).context(Phase::Extract)?;
    for name in versions::RELEASE_BINARIES {
        if !tmp_dir.join(name).is_file() {
            return Err(anyhow::anyhow!(
                "release archive is missing the {name} binary; refusing a partial release"
            ))
            .context(Phase::Extract);
        }
    }
    Ok(())
}

struct PreparedInstall<'a> {
    staged: &'a Path,
    layout: &'a versions::Layout,
    target: &'a Version,
    plan: &'a InstallPlan,
    expected: &'a super::handoff::CurrentPin,
}

impl PreparedInstall<'_> {
    async fn apply(
        &self,
        artifact: &LocalArtifact,
        request: &InstallRequest,
        lock_wait: std::time::Duration,
        cancel: &CancelToken,
        reporter: &Reporter,
    ) -> Result<InstallOutcome> {
        cancel.check(Phase::WaitLock).context(Phase::WaitLock)?;
        if matches!(self.plan, InstallPlan::ReplaceCurrent { .. }) {
            let cli = self.staged.join("nession");
            super::handoff::require_capability(&cli, self.target).context(Phase::Verify)?;
            if request.local_artifact.is_none() || !super::handoff::running_verified_target(&cli)? {
                if request.expected_current.is_some() || request.bootstrap {
                    bail!("the handoff process is not the verified target");
                }
                return super::handoff::delegate(
                    &cli,
                    artifact,
                    self.layout,
                    self.target,
                    self.expected,
                    lock_wait,
                    request.no_restart,
                    request.approved_services.as_deref(),
                    cancel,
                )
                .await
                .map(InstallOutcome::Delegated);
            }
        } else if matches!(self.plan, InstallPlan::ArchiveOnly { .. }) {
            let cli = self.layout.install_dir.join("nession");
            if request.bootstrap && !super::handoff::running_verified_target(&cli)? {
                super::handoff::require_capability(&cli, &self.layout.current)
                    .context(Phase::Preflight)?;
                return super::handoff::delegate(
                    &cli,
                    artifact,
                    self.layout,
                    self.target,
                    self.expected,
                    lock_wait,
                    request.no_restart,
                    None,
                    cancel,
                )
                .await
                .map(InstallOutcome::Delegated);
            }
            if request.expected_current.is_some() && !super::handoff::running_verified_target(&cli)?
            {
                bail!("only Current may apply an archive-only installation");
            }
        } else if request.expected_current.is_some() {
            bail!("Current changed before target apply; re-run install");
        }
        self.apply_under_lock(lock_wait, request, cancel, reporter)
            .await
    }

    async fn apply_under_lock(
        &self,
        lock_wait: std::time::Duration,
        request: &InstallRequest,
        cancel: &CancelToken,
        reporter: &Reporter,
    ) -> Result<InstallOutcome> {
        let Self {
            staged,
            layout,
            target,
            expected,
            ..
        } = *self;
        // One lifecycle command at a time across every installed release. The
        // bounded wait covers the live-process re-check and the whole archive
        // transaction; any journal left by an earlier crash is recovered before
        // this plan runs. A busy lock is a retryable diagnostic, never a break.
        reporter.emit(Event::PhaseStarted {
            phase: Phase::WaitLock,
        });
        let lock_started = std::time::Instant::now();
        let lock = LifecycleLock::acquire_bounded(lock_wait, |elapsed| {
            reporter.emit(Event::LockWait { elapsed });
        })
        .context(Phase::WaitLock)?;
        reporter.emit(Event::PhaseDone {
            phase: Phase::WaitLock,
            elapsed: lock_started.elapsed(),
        });
        if let Some(outcome) =
            recover_locked(&lock, &layout.home, &layout.install_dir, request.no_restart).await?
        {
            return Ok(outcome);
        }

        cancel.check(Phase::WaitLock).context(Phase::WaitLock)?;
        let current_now = versions::Layout {
            current: versions::current_version(&layout.install_dir).context(Phase::Preflight)?,
            ..layout.clone()
        };
        expected
            .check_current(&current_now)
            .context(Phase::Preflight)?;
        match plan(&current_now, target).context(Phase::Preflight)? {
            InstallPlan::NoOp => Ok(InstallOutcome::NoOp {
                current: layout.current.clone(),
                version: target.clone(),
            }),
            InstallPlan::ArchiveOnly { target_dir } => {
                transaction::archive_only(&target_dir, staged)
                    .context(Phase::Publish)
                    .map(|path| InstallOutcome::ArchivedOnly {
                        current: layout.current.clone(),
                        version: target.clone(),
                        path,
                    })
            }
            InstallPlan::ReplaceCurrent { archive_dir } => {
                let approved = if request.expected_current.is_some() {
                    std::env::var(super::handoff::SERVICE_CONSENT_ENV).ok()
                } else {
                    request.approved_services.clone()
                };
                transaction::services::replace(
                    &lock,
                    layout,
                    target,
                    &archive_dir,
                    staged,
                    request.no_restart,
                    approved.as_deref(),
                    cancel,
                    reporter,
                )
                .await
                .map(|archive| InstallOutcome::Replaced {
                    from: layout.current.clone(),
                    to: target.clone(),
                    archive,
                    recovered: false,
                })
            }
        }
    }
}

fn report(outcome: &InstallOutcome) {
    match outcome {
        InstallOutcome::Delegated(_) => unreachable!(),
        InstallOutcome::Fresh { version, directory } => {
            println!("Installed release {version} at {}.", directory.display());
        }
        InstallOutcome::Preview { .. } => {}
        InstallOutcome::Cancelled { .. } => println!("Aborted."),
        InstallOutcome::NoOp { version, .. } => {
            println!("Release {version} is already installed; nothing changed.");
        }
        InstallOutcome::ArchivedOnly { version, path, .. } => {
            println!("Installed release {version} into {}.", path.display());
            println!("Current was not changed.");
        }
        InstallOutcome::Replaced {
            from, to, archive, ..
        } => {
            println!("Release {from} archived at {}.", archive.display());
            println!("Current is now release {to}.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    #[test]
    fn failure_phase_comes_from_the_operation_even_after_recovery() {
        use transaction::TransactionFailure;
        let error = anyhow::anyhow!("checksum download journal")
            .context(Phase::StopServices)
            .context(TransactionFailure::RolledBack);
        let report = classify_failure(phase_from_error_chain(&error), &error);
        assert_eq!(report.phase, Phase::StopServices);
        assert_eq!(
            report.current_state,
            crate::update::progress::CurrentState::RolledBack
        );

        let error = super::super::UpdateError::ChecksumMismatch {
            expected: "expected".into(),
            actual: "actual".into(),
        };
        let error = anyhow::Error::new(error).context(Phase::Verify);
        let report = classify_failure(phase_from_error_chain(&error), &error);
        assert_eq!(report.category, "artifact-integrity");
        assert!(!report.retryable);
    }

    fn write_binary(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn current_tree(root: &TempDir, version: &str) -> versions::Layout {
        let install_dir = root.path().join("install");
        for name in versions::RELEASE_BINARIES {
            write_binary(&install_dir.join(name), version);
        }
        versions::Layout {
            home: root.path().join("home"),
            install_dir,
            current: Version::parse(version).unwrap(),
        }
    }

    fn staged(root: &TempDir, version: &str) -> PathBuf {
        let dir = root.path().join("staged");
        for name in versions::RELEASE_BINARIES {
            write_binary(&dir.join(name), version);
        }
        dir
    }

    #[test]
    fn same_version_is_a_no_op() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        assert_eq!(
            plan(&layout, &Version::new(1, 1, 0)).unwrap(),
            InstallPlan::NoOp
        );
    }

    #[test]
    fn an_older_version_archives_only() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        let plan = plan(&layout, &Version::new(0, 35, 0)).unwrap();
        assert!(matches!(plan, InstallPlan::ArchiveOnly { .. }));

        let outcome = transaction::archive_only(
            &root.path().join("home/versions/0.35.0"),
            &staged(&root, "0.35.0"),
        )
        .unwrap();

        assert!(outcome.join("bin/nession").is_file());
        assert_eq!(
            fs::read_to_string(layout.install_dir.join("nession")).unwrap(),
            "1.1.0",
            "Current must not change"
        );
    }

    /// A staged target CLI that advertises the upgrade contract and validates
    /// configs (the real handshake is proven by the runtime Cases).
    fn write_target_cli(staged: &Path, version: &str) {
        let script = format!(
            "#!/bin/sh\n\
             case \"$1\" in\n\
             --upgrade-contract) echo \"{} {version}\"; exit 0 ;;\n\
             --upgrade-config-check) echo ok; exit 0 ;;\n\
             --version) echo \"nession {version}\"; exit 0 ;;\n\
             esac\n\
             exit 2\n",
            crate::update::UPGRADE_CONTRACT_TOKEN,
        );
        write_binary(&staged.join("nession"), &script);
    }

    #[test]
    fn a_newer_version_retains_current_and_archives_independent_copies() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        fs::create_dir_all(&layout.home).unwrap();
        fs::write(layout.home.join("agent-config.toml"), "old-config").unwrap();
        fs::write(
            layout.home.join("server-config.toml"),
            "listen_address = \"127.0.0.1:19090\"\n",
        )
        .unwrap();
        fs::create_dir_all(layout.home.join("agent")).unwrap();
        fs::write(layout.home.join("agent/identity"), "old-id").unwrap();
        fs::create_dir_all(layout.home.join("server")).unwrap();
        {
            let conn = rusqlite::Connection::open(layout.home.join("server/server.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE marker(v TEXT); INSERT INTO marker VALUES ('old-db');",
            )
            .unwrap();
        }
        let staged = staged(&root, "1.2.0");
        write_target_cli(&staged, "1.2.0");

        let archive = transaction::replace_current(
            &layout.home,
            &layout.install_dir,
            &layout.current,
            &Version::new(1, 2, 0),
            &layout.home.join("versions/1.1.0"),
            &staged,
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(layout.install_dir.join("nession")).unwrap(),
            fs::read_to_string(staged.join("nession")).unwrap(),
            "Current must be the target release's CLI"
        );
        assert_eq!(
            fs::read_to_string(archive.join("bin/nession")).unwrap(),
            "1.1.0"
        );
        // SC-01 retention: both configs, the identity and the durable state
        // stay at their Current paths, byte-for-byte.
        assert_eq!(
            fs::read_to_string(layout.home.join("agent-config.toml")).unwrap(),
            "old-config"
        );
        assert_eq!(
            fs::read_to_string(layout.home.join("server-config.toml")).unwrap(),
            "listen_address = \"127.0.0.1:19090\"\n"
        );
        assert_eq!(
            fs::read_to_string(layout.home.join("agent/identity")).unwrap(),
            "old-id"
        );
        assert!(layout.home.join("server/server.db").is_file());
        // The archive holds independent copies, never a rename of Current.
        assert_eq!(
            fs::read_to_string(archive.join("agent-config.toml")).unwrap(),
            "old-config"
        );
        assert_eq!(
            fs::read_to_string(archive.join("agent/identity")).unwrap(),
            "old-id"
        );
        assert!(archive.join("server/server.db").is_file());
        assert!(archive.join("manifest.json").is_file());
    }

    #[test]
    fn an_existing_archive_is_never_overwritten() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        let archive = layout.home.join("versions/1.1.0");
        fs::create_dir_all(&archive).unwrap();
        fs::write(archive.join("keep"), "user-data").unwrap();

        let error = plan(&layout, &Version::new(1, 2, 0)).unwrap_err();
        assert!(error.to_string().contains("already exists"));
        assert_eq!(
            fs::read_to_string(archive.join("keep")).unwrap(),
            "user-data"
        );
    }

    #[test]
    fn an_incomplete_archive_is_not_an_installed_release() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        let archive = layout.home.join("versions/0.35.0/bin");
        fs::create_dir_all(&archive).unwrap();
        write_binary(&archive.join("nession"), "0.35.0");

        let error = plan(&layout, &Version::new(0, 35, 0)).unwrap_err();
        assert!(error.to_string().contains("incomplete"));
    }

    #[test]
    fn a_missing_binary_refuses_a_replace() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        fs::remove_file(layout.install_dir.join("nession-agent")).unwrap();

        let error = transaction::replace_current(
            &layout.home,
            &layout.install_dir,
            &layout.current,
            &Version::new(1, 2, 0),
            &layout.home.join("versions/1.1.0"),
            &staged(&root, "1.2.0"),
        )
        .unwrap_err();

        assert!(format!("{error:#}").contains("nession-agent"));
        assert_eq!(phase_from_error_chain(&error), Phase::Preflight);
        assert!(!layout.home.join("versions/1.1.0").exists());
        assert_eq!(
            fs::read_to_string(layout.install_dir.join("nession")).unwrap(),
            "1.1.0"
        );
    }

    #[test]
    fn an_incomplete_staged_release_is_refused_before_archiving() {
        let root = TempDir::new().unwrap();
        let layout = current_tree(&root, "1.1.0");
        fs::create_dir_all(&layout.home).unwrap();
        fs::write(layout.home.join("agent-config.toml"), "old-config").unwrap();
        let archive = layout.home.join("versions/1.1.0");

        let incomplete = root.path().join("incomplete-staged");
        write_binary(&incomplete.join("nession"), "1.2.0");
        write_binary(&incomplete.join("nession-server"), "1.2.0");

        let result = transaction::replace_current(
            &layout.home,
            &layout.install_dir,
            &layout.current,
            &Version::new(1, 2, 0),
            &archive,
            &incomplete,
        );

        assert!(result.is_err(), "an incomplete release must fail");
        assert_eq!(
            fs::read_to_string(layout.home.join("agent-config.toml")).unwrap(),
            "old-config",
            "configuration must be untouched"
        );
        assert_eq!(
            fs::read_to_string(layout.install_dir.join("nession")).unwrap(),
            "1.1.0",
            "Current binaries must be untouched"
        );
        assert!(
            !archive.exists(),
            "a refused archive must not appear as an installed release"
        );
    }

    #[test]
    fn the_result_line_reports_the_proven_outcome() {
        use crate::update::progress::CurrentState;
        let from = Version::new(1, 0, 1);
        let to = Version::new(1, 1, 0);
        let archive = Path::new("/home/.nession/versions/1.0.1");
        let committed = result_line(
            CurrentState::Committed,
            true,
            Some(&from),
            Some(&to),
            Some(archive),
            Some(true),
        );
        assert!(committed.starts_with("nession-install-result-v1 "));
        assert!(committed.contains("outcome=committed"));
        assert!(committed.contains("result=ok"));
        assert!(committed.contains("from=1.0.1"));
        assert!(committed.contains("to=1.1.0"));
        assert!(committed.contains("coverage=complete"));
        // A committed upgrade with non-fatal gaps is still committed/ok.
        let gaps = result_line(
            CurrentState::Committed,
            true,
            Some(&from),
            Some(&to),
            Some(archive),
            Some(false),
        );
        assert!(gaps.contains("outcome=committed"));
        assert!(gaps.contains("result=ok"));
        assert!(gaps.contains("coverage=gaps"));
        // Failure outcomes are reported truthfully, never as a false rollback.
        for (state, label) in [
            (CurrentState::Unchanged, "unchanged"),
            (CurrentState::RolledBack, "rolled-back"),
            (CurrentState::RecoveryBlocked, "recovery-blocked"),
        ] {
            let line = result_line(state, false, None, None, None, None);
            assert!(line.contains(&format!("outcome={label}")));
            assert!(line.contains("result=failed"));
        }
    }

    /// A real three-binary tarball for the local-artifact handoff tests.
    fn local_tarball(dir: &Path) -> (PathBuf, String) {
        use flate2::write::GzEncoder;
        use sha2::{Digest, Sha256};
        let path = dir.join("nession-1.2.0-test.tar.gz");
        let file = fs::File::create(&path).unwrap();
        let encoder = GzEncoder::new(file, flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        for name in versions::RELEASE_BINARIES {
            let content = format!("binary-{name}");
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(&mut header, name, content.as_bytes())
                .unwrap();
        }
        let encoder = archive.into_inner().unwrap();
        encoder.finish().unwrap();
        let digest = format!("{:x}", Sha256::digest(fs::read(&path).unwrap()));
        (path, digest)
    }

    #[test]
    fn a_verified_local_artifact_extracts_without_network() {
        let root = TempDir::new().unwrap();
        let (path, digest) = local_tarball(root.path());
        let extract = root.path().join("extract");
        fs::create_dir_all(&extract).unwrap();
        let local = LocalArtifact {
            path: path.clone(),
            sha256: digest,
        };
        verify_and_extract_local_artifact(&local, &extract, &Reporter::silent()).unwrap();
        for name in versions::RELEASE_BINARIES {
            assert!(extract.join(name).is_file());
        }
        // The staged artifact is untouched (independent verification).
        assert!(path.is_file());
    }

    #[test]
    fn a_tampered_local_artifact_is_refused() {
        let root = TempDir::new().unwrap();
        let (path, _digest) = local_tarball(root.path());
        let extract = root.path().join("extract");
        fs::create_dir_all(&extract).unwrap();
        let local = LocalArtifact {
            path,
            sha256: "0".repeat(64),
        };
        let error =
            verify_and_extract_local_artifact(&local, &extract, &Reporter::silent()).unwrap_err();
        assert!(format!("{error:#}")
            .to_ascii_lowercase()
            .contains("checksum mismatch"));
        assert!(!extract.join("nession").exists());
    }

    #[test]
    fn a_missing_local_artifact_is_refused() {
        let root = TempDir::new().unwrap();
        let extract = root.path().join("extract");
        fs::create_dir_all(&extract).unwrap();
        let local = LocalArtifact {
            path: root.path().join("absent.tar.gz"),
            sha256: "0".repeat(64),
        };
        let error =
            verify_and_extract_local_artifact(&local, &extract, &Reporter::silent()).unwrap_err();
        assert!(format!("{error:#}").contains("does not exist"));
    }
}
