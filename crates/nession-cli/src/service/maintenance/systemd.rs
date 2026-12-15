use super::{proof::Unit, ManagerKind, Registration, SystemdRole};
use crate::lifecycle::pid_file::Component;
use crate::service::{
    render_systemd_unit, systemd_unit_path, SYSTEMD_SERVER_UNIT_NAME, SYSTEMD_UNIT_NAME,
};
use crate::update::download::sha256_file;
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};

const QUERY: &str = "--property=Id,LoadState,FragmentPath,NeedDaemonReload,DropInPaths,EnvironmentFiles,TriggeredBy,ControlPID,Type,Restart,KillMode,SendSIGKILL,ExecStart,ActiveState,SubState,MainPID,InvocationID,Job,UnitFileState";

fn uid() -> u32 {
    // SAFETY: geteuid has no pointer arguments or preconditions.
    unsafe { libc::geteuid() }
}

fn bus_path(uid: u32) -> PathBuf {
    PathBuf::from(format!("/run/user/{uid}/bus"))
}

fn owned_mode(path: &Path, uid: u32) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).with_context(|| format!("inspect {path:?}"))?;
    ensure!(
        metadata.uid() == uid && metadata.mode() & 0o022 == 0 && !metadata.file_type().is_symlink(),
        "unproven systemd registration path {path:?}"
    );
    Ok(metadata)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .context("systemd maintenance requires UTF-8 paths")
}

fn unambiguous(path: &Path) -> Result<&str> {
    let value = text(path)?;
    ensure!(
        path.is_absolute()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte)),
        "systemd maintenance requires an unambiguous absolute launch path"
    );
    Ok(value)
}

async fn systemctl(uid: u32, args: &[&str]) -> Result<String> {
    let operation = args.first().context("missing systemd user operation")?;
    ensure!(
        uid != 0 && uid == self::uid(),
        "systemd maintenance requires the owning unprivileged user"
    );
    let bus = bus_path(uid);
    let parent = bus.parent().context("missing systemd user runtime")?;
    ensure!(
        parent.canonicalize()? == parent && owned_mode(parent, uid)?.is_dir(),
        "unproven systemd user runtime"
    );
    // D-Bus sockets can have a permissive socket mode inside this private directory.
    let socket = fs::symlink_metadata(&bus)?;
    ensure!(
        socket.uid() == uid && socket.file_type().is_socket(),
        "unproven systemd user bus"
    );
    let mut command = tokio::process::Command::new("/usr/bin/systemctl");
    command
        .env_clear()
        .env("LANG", "C")
        .env("XDG_RUNTIME_DIR", parent)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", bus.display()),
        )
        .args(["--user", "--no-pager", "--no-ask-password"])
        .args(args)
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .context("systemd user command timed out")??;
    ensure!(
        output.status.success(),
        "systemd rejected {operation} for the registered service"
    );
    String::from_utf8(output.stdout).context("systemd reply is not UTF-8")
}

impl SystemdRole {
    fn unit_name(self) -> &'static str {
        match self {
            Self::Agent => SYSTEMD_UNIT_NAME,
            Self::Server => SYSTEMD_SERVER_UNIT_NAME,
        }
    }
}

impl Registration {
    pub(crate) async fn prove_systemd(
        component: Component,
        executable: &Path,
        config: &Path,
        state: &Path,
        home: &Path,
        runtime: &Path,
        pid: u32,
    ) -> Result<Self> {
        let uid = uid();
        ensure!(
            uid != 0,
            "systemd maintenance requires an unprivileged user"
        );
        let role = SystemdRole::from(component);
        let unit_file = systemd_unit_path(component)?;
        ensure!(
            unit_file.canonicalize()? == unit_file,
            "systemd unit file is aliased"
        );
        ensure!(
            owned_mode(&unit_file, uid)?.is_file(),
            "systemd unit is not a regular file"
        );
        let exe = unambiguous(executable)?;
        let config = unambiguous(config)?;
        let state = unambiguous(state)?;
        let home = unambiguous(home)?;
        let runtime = unambiguous(runtime)?;
        let expected =
            render_systemd_unit(component, exe, config, state, Some(home), Some(runtime));
        ensure!(fs::read_to_string(&unit_file)? == expected, "systemd maintenance requires the original generated unit with explicit installation home and runtime");
        let bus = fs::symlink_metadata(bus_path(uid))?;
        let output = systemctl(uid, &["show", QUERY, role.unit_name()]).await?;
        let unit = Unit::parse(&output)?;
        let registration = Self {
            kind: ManagerKind::Systemd,
            role,
            unit_digest: sha256_file(&unit_file)?,
            unit_file,
            executable: executable.to_path_buf(),
            argv: format!(
                "{exe} {} start --config {config} --foreground --pid-file {state}",
                component.as_str()
            ),
            uid,
            bus_dev: bus.dev(),
            bus_ino: bus.ino(),
            domain: String::new(),
            enablement: unit.get("UnitFileState").to_owned(),
            invocation: unit.get("InvocationID").to_owned(),
        };
        ensure!(
            matches!(registration.enablement.as_str(), "enabled" | "disabled"),
            "systemd service enablement is not proven"
        );
        registration.verify_unit(&unit)?;
        ensure!(
            unit.active_pid()? == Some(pid),
            "systemd MainPID differs from the recorded process instance"
        );
        // Recheck the registration and invocation after constructing the proof.
        let (observed, invocation) = registration.observe_systemd().await?;
        ensure!(
            observed == Some(pid) && invocation == registration.invocation,
            "systemd service changed during preflight"
        );
        Ok(registration)
    }

    fn verify_unit(&self, unit: &Unit<'_>) -> Result<()> {
        unit.verify_definition(
            self.role.unit_name(),
            text(&self.unit_file)?,
            text(&self.executable)?,
            &self.argv,
        )?;
        ensure!(
            unit.get("UnitFileState") == self.enablement,
            "systemd service enablement changed"
        );
        Ok(())
    }

    pub(crate) async fn observe_systemd(&self) -> Result<(Option<u32>, String)> {
        let metadata = fs::symlink_metadata(bus_path(self.uid))?;
        ensure!(
            (metadata.dev(), metadata.ino()) == (self.bus_dev, self.bus_ino),
            "systemd user bus changed during maintenance"
        );
        ensure!(
            self.unit_file.canonicalize()? == self.unit_file
                && owned_mode(&self.unit_file, self.uid)?.is_file()
                && sha256_file(&self.unit_file)? == self.unit_digest,
            "systemd service registration changed during maintenance"
        );
        let output = systemctl(self.uid, &["show", QUERY, self.role.unit_name()]).await?;
        let unit = Unit::parse(&output)?;
        self.verify_unit(&unit)?;
        Ok((unit.active_pid()?, unit.get("InvocationID").to_owned()))
    }

    pub(crate) async fn systemd_stop(&self, pid: u32) -> Result<()> {
        let (observed, invocation) = self.observe_systemd().await?;
        ensure!(
            observed == Some(pid) && invocation == self.invocation,
            "systemd service changed before stop"
        );
        // A timed-out request is ambiguous. The installer must reconcile the
        // manager and native process before attempting rollback.
        systemctl(
            self.uid,
            &["stop", "--job-mode=fail", self.role.unit_name()],
        )
        .await?;
        self.require_systemd_stopped().await
    }

    pub(crate) async fn require_systemd_stopped(&self) -> Result<()> {
        ensure!(
            self.observe_systemd().await?.0.is_none(),
            "systemd service is not quiesced"
        );
        Ok(())
    }

    pub(crate) async fn systemd_start(&self) -> Result<()> {
        self.require_systemd_stopped().await?;
        systemctl(
            self.uid,
            &[
                "start",
                "--no-block",
                "--job-mode=fail",
                self.role.unit_name(),
            ],
        )
        .await?;
        Ok(())
    }
}
