use super::{
    launchd_proof::{parse_enablement, parse_print, verify_domain_pair, LaunchdJob},
    ManagerKind, Registration, SystemdRole,
};
use crate::lifecycle::pid_file::Component;
use crate::service::{
    launchd_agents_dir, launchd_plist_content, LAUNCHD_LABEL, LAUNCHD_PLIST_NAME,
};
use crate::update::download::sha256_file;
use anyhow::{ensure, Context, Result};
use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Duration};
use tokio::time::{sleep, Instant};

const QUIESCE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

fn uid() -> u32 {
    // SAFETY: geteuid has no pointer arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn owned_mode(path: &Path, uid: u32) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).with_context(|| format!("inspect {path:?}"))?;
    ensure!(
        metadata.uid() == uid && metadata.mode() & 0o022 == 0 && !metadata.file_type().is_symlink(),
        "unproven launchd registration path {path:?}"
    );
    Ok(metadata)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .context("launchd maintenance requires UTF-8 paths")
}

fn unambiguous(path: &Path) -> Result<&str> {
    let value = text(path)?;
    ensure!(
        path.is_absolute()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte)),
        "launchd maintenance requires an unambiguous absolute launch path"
    );
    Ok(value)
}

async fn launchctl_raw(uid: u32, args: &[&str]) -> Result<std::process::Output> {
    ensure!(
        uid != 0 && uid == self::uid(),
        "launchd maintenance requires the owning unprivileged user"
    );
    let mut command = tokio::process::Command::new("/bin/launchctl");
    command
        .env_clear()
        .env("LANG", "C")
        .args(args)
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .context("launchd command timed out")?
        .context("failed to execute /bin/launchctl")
}

async fn launchctl(uid: u32, args: &[&str]) -> Result<String> {
    let operation = args.first().copied().unwrap_or("launchctl");
    let output = launchctl_raw(uid, args).await?;
    ensure!(
        output.status.success(),
        "launchd rejected {operation}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8(output.stdout).context("launchd reply is not UTF-8")
}

async fn inspect_domain_job(uid: u32, domain: &str) -> Result<(bool, Option<LaunchdJob>)> {
    let domain_probe = launchctl_raw(uid, &["print", domain]).await?;
    if !domain_probe.status.success() {
        return Ok((false, None));
    }
    let target = format!("{domain}/{LAUNCHD_LABEL}");
    let job_probe = launchctl_raw(uid, &["print", &target]).await?;
    if job_probe.status.success() {
        let stdout = String::from_utf8(job_probe.stdout).context("launchd print is not UTF-8")?;
        return Ok((true, Some(parse_print(&stdout)?)));
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&job_probe.stdout),
        String::from_utf8_lossy(&job_probe.stderr)
    );
    ensure!(
        combined.contains("Could not find service"),
        "ambiguous launchd print error for {target}: {}",
        combined.trim()
    );
    Ok((true, None))
}

fn sibling_domain(domain: &str, uid: u32) -> String {
    if domain.starts_with("gui/") {
        format!("user/{uid}")
    } else {
        format!("gui/{uid}")
    }
}

impl Registration {
    pub(crate) async fn prove_launchd(
        component: Component,
        executable: &Path,
        config: &Path,
        state: &Path,
        home: &Path,
        runtime: &Path,
        pid: u32,
    ) -> Result<Self> {
        ensure!(
            component == Component::Agent,
            "server supervisor has no verified maintenance contract on this platform"
        );
        let uid = uid();
        ensure!(
            uid != 0,
            "launchd maintenance requires an unprivileged user"
        );
        let plist_file = launchd_agents_dir()?.join(LAUNCHD_PLIST_NAME);
        ensure!(
            plist_file.canonicalize()? == plist_file,
            "launchd plist file is aliased"
        );
        ensure!(
            owned_mode(&plist_file, uid)?.is_file(),
            "launchd plist is not a regular file"
        );
        let exe = unambiguous(executable)?;
        let config = unambiguous(config)?;
        let state = unambiguous(state)?;
        let home = unambiguous(home)?;
        let runtime = unambiguous(runtime)?;
        let capture_dir = nession_common::paths::agent_service_logs_dir()?;
        let expected =
            launchd_plist_content(exe, config, state, Some(home), Some(runtime), &capture_dir);
        ensure!(
            fs::read_to_string(&plist_file)? == expected,
            "launchd maintenance requires the original generated plist with explicit installation home and runtime"
        );

        let gui = format!("gui/{uid}");
        let user = format!("user/{uid}");
        let (gui_ok, gui_job) = inspect_domain_job(uid, &gui).await?;
        let (user_ok, user_job) = inspect_domain_job(uid, &user).await?;
        ensure!(gui_ok || user_ok, "no inspectable launchd domain");
        let (domain, primary, sibling) = if gui_ok && gui_job.is_some() {
            (gui, gui_job, user_job)
        } else if !gui_ok && user_ok && user_job.is_some() {
            (user, user_job, None)
        } else {
            anyhow::bail!(
                "launchd does not report an active registered Agent in the expected domain"
            );
        };
        let plist_text = text(&plist_file)?;
        let active_pid = verify_domain_pair(primary.as_ref(), sibling.as_ref(), plist_text)?;
        ensure!(
            active_pid == Some(pid),
            "launchd PID differs from the recorded process instance"
        );

        let disabled_out = launchctl(uid, &["print-disabled", &domain]).await?;
        let enablement = parse_enablement(&disabled_out, LAUNCHD_LABEL);
        ensure!(
            matches!(enablement.as_str(), "default" | "enabled"),
            "launchd service enablement is disabled or unproven"
        );

        let registration = Self {
            kind: ManagerKind::Launchd,
            role: SystemdRole::Agent,
            unit_digest: sha256_file(&plist_file)?,
            unit_file: plist_file,
            executable: executable.to_path_buf(),
            argv: format!("{exe} agent start --config {config} --foreground --pid-file {state}"),
            uid,
            bus_dev: 0,
            bus_ino: 0,
            domain,
            enablement,
            invocation: format!("pid:{pid}"),
        };
        let (observed, invocation) = registration.observe_launchd().await?;
        ensure!(
            observed == Some(pid) && invocation == registration.invocation,
            "launchd service changed during preflight"
        );
        Ok(registration)
    }

    pub(crate) async fn observe_launchd(&self) -> Result<(Option<u32>, String)> {
        ensure!(
            self.kind == ManagerKind::Launchd && !self.domain.is_empty(),
            "missing launchd registration context"
        );
        ensure!(
            self.unit_file.canonicalize()? == self.unit_file
                && owned_mode(&self.unit_file, self.uid)?.is_file()
                && sha256_file(&self.unit_file)? == self.unit_digest,
            "launchd service registration changed during maintenance"
        );
        let disabled_out = launchctl(self.uid, &["print-disabled", &self.domain]).await?;
        ensure!(
            parse_enablement(&disabled_out, LAUNCHD_LABEL) == self.enablement,
            "launchd service enablement changed during maintenance"
        );
        let sibling = sibling_domain(&self.domain, self.uid);
        let (primary_ok, primary_job) = inspect_domain_job(self.uid, &self.domain).await?;
        ensure!(primary_ok, "launchd domain became uninspectable");
        let (_, sibling_job) = inspect_domain_job(self.uid, &sibling).await?;
        let pid = verify_domain_pair(
            primary_job.as_ref(),
            sibling_job.as_ref(),
            text(&self.unit_file)?,
        )?;
        Ok((pid, pid.map(|p| format!("pid:{p}")).unwrap_or_default()))
    }

    pub(crate) async fn launchd_stop(&self, pid: u32) -> Result<()> {
        let (observed, invocation) = self.observe_launchd().await?;
        ensure!(
            observed == Some(pid) && invocation == self.invocation,
            "launchd service changed before stop"
        );
        let target = format!("{}/{LAUNCHD_LABEL}", self.domain);
        launchctl(self.uid, &["bootout", &target]).await?;
        let deadline = Instant::now() + QUIESCE_TIMEOUT;
        loop {
            if self.observe_launchd().await?.0.is_none() {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "launchd service did not quiesce after bootout"
            );
            sleep(POLL).await;
        }
    }

    pub(crate) async fn launchd_start(&self) -> Result<()> {
        ensure!(
            self.observe_launchd().await?.0.is_none(),
            "launchd service is not quiesced before bootstrap"
        );
        let plist = text(&self.unit_file)?;
        launchctl(self.uid, &["bootstrap", &self.domain, plist]).await?;
        Ok(())
    }
}
