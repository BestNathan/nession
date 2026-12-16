//! Installer maintenance for an exact, stock user-service registration.
//! No enablement operation or service definition rewrite belongs here.

use crate::lifecycle::pid_file::Component;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Registration {
    #[serde(default)]
    kind: ManagerKind,
    #[serde(default)]
    role: SystemdRole,
    unit_file: PathBuf,
    unit_digest: String,
    executable: PathBuf,
    argv: String,
    uid: u32,
    bus_dev: u64,
    bus_ino: u64,
    #[serde(default)]
    domain: String,
    enablement: String,
    pub(crate) invocation: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ManagerKind {
    #[default]
    Systemd,
    Launchd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SystemdRole {
    #[default]
    Agent,
    Server,
}

impl From<Component> for SystemdRole {
    fn from(component: Component) -> Self {
        match component {
            Component::Agent => Self::Agent,
            Component::Server => Self::Server,
        }
    }
}

impl Registration {
    pub(crate) fn supports(&self, component: Component) -> bool {
        if cfg!(target_os = "linux") {
            self.kind == ManagerKind::Systemd && self.role == SystemdRole::from(component)
        } else if cfg!(target_os = "macos") {
            self.kind == ManagerKind::Launchd
                && component == Component::Agent
                && self.role == SystemdRole::Agent
        } else {
            false
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn prove_manager(
        component: Component,
        executable: &std::path::Path,
        config: &std::path::Path,
        state: &std::path::Path,
        home: &std::path::Path,
        runtime: &std::path::Path,
        pid: u32,
    ) -> anyhow::Result<Self> {
        Self::prove_systemd(component, executable, config, state, home, runtime, pid).await
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn prove_manager(
        component: Component,
        executable: &std::path::Path,
        config: &std::path::Path,
        state: &std::path::Path,
        home: &std::path::Path,
        runtime: &std::path::Path,
        pid: u32,
    ) -> anyhow::Result<Self> {
        Self::prove_launchd(component, executable, config, state, home, runtime, pid).await
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn observe_manager(&self) -> anyhow::Result<(Option<u32>, String)> {
        self.observe_systemd().await
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn observe_manager(&self) -> anyhow::Result<(Option<u32>, String)> {
        self.observe_launchd().await
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn manager_stop(&self, pid: u32) -> anyhow::Result<()> {
        self.systemd_stop(pid).await
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn manager_stop(&self, pid: u32) -> anyhow::Result<()> {
        self.launchd_stop(pid).await
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn manager_start(&self) -> anyhow::Result<()> {
        self.systemd_start().await
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn manager_start(&self) -> anyhow::Result<()> {
        self.launchd_start().await
    }
}

pub(crate) fn require_supported_platform(component: Component) -> anyhow::Result<()> {
    require_platform_supervisor(
        cfg!(target_os = "linux"),
        cfg!(target_os = "macos"),
        component,
    )
}

fn require_platform_supervisor(
    linux: bool,
    macos: bool,
    component: Component,
) -> anyhow::Result<()> {
    let supported = linux || (macos && component == Component::Agent);
    anyhow::ensure!(
        supported,
        "{} supervisor has no verified maintenance contract on this platform",
        component.as_str()
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn manager_invoked_for(component: Component) -> bool {
    match component {
        Component::Agent => super::manager_invoked_process(),
        #[cfg(target_os = "linux")]
        Component::Server => super::manager_invoked_with(super::MANAGED_SERVER_ENV),
        #[cfg(not(target_os = "linux"))]
        Component::Server => false,
    }
}

#[cfg(any(target_os = "linux", test))]
mod proof {
    use anyhow::{ensure, Context, Result};
    use std::collections::BTreeMap;

    #[derive(Debug, PartialEq, Eq)]
    pub(super) struct Unit<'a>(BTreeMap<&'a str, &'a str>);

    impl<'a> Unit<'a> {
        pub(super) fn parse(output: &'a str) -> Result<Self> {
            let mut properties = BTreeMap::new();
            for line in output.lines().filter(|line| !line.is_empty()) {
                let (key, value) = line.split_once('=').context("invalid systemd property")?;
                ensure!(
                    properties.insert(key, value).is_none(),
                    "duplicate systemd property"
                );
            }
            Ok(Self(properties))
        }

        pub(super) fn get(&self, key: &str) -> &'a str {
            self.0.get(key).copied().unwrap_or_default()
        }

        pub(super) fn verify_definition(
            &self,
            name: &str,
            file: &str,
            executable: &str,
            argv: &str,
        ) -> Result<()> {
            let command = self.get("ExecStart");
            let fields: Vec<_> = command
                .strip_prefix("{ ")
                .and_then(|s| s.strip_suffix(" }"))
                .unwrap_or_default()
                .split(" ; ")
                .collect();
            ensure!(
                self.get("Id") == name
                    && self.get("LoadState") == "loaded"
                    && self.get("FragmentPath") == file
                    && self.get("NeedDaemonReload") == "no"
                    && self.get("DropInPaths").is_empty()
                    && self.get("EnvironmentFiles").is_empty()
                    && self.get("TriggeredBy").is_empty()
                    && self.get("ControlPID") == "0"
                    && self.get("Type") == "simple"
                    && self.get("Restart") == "on-failure"
                    && self.get("KillMode") == "process"
                    && self.get("SendSIGKILL") == "no"
                    && fields.first().and_then(|f| f.strip_prefix("path=")) == Some(executable)
                    && fields.get(1).and_then(|f| f.strip_prefix("argv[]=")) == Some(argv)
                    && fields.get(2) == Some(&"ignore_errors=no")
                    && command.matches("argv[]=").count() == 1,
                "systemd does not prove the expected registration and effective command"
            );
            Ok(())
        }

        pub(super) fn active_pid(&self) -> Result<Option<u32>> {
            let pid: u32 = self
                .get("MainPID")
                .parse()
                .context("invalid systemd MainPID")?;
            match (self.get("ActiveState"), self.get("SubState"), pid) {
                ("active", "running", 1..) => {
                    let invocation = self.get("InvocationID");
                    ensure!(
                        invocation.len() == 32
                            && invocation.bytes().all(|b| b.is_ascii_hexdigit())
                            && invocation.bytes().any(|b| b != b'0'),
                        "missing systemd invocation identity"
                    );
                    Ok(Some(pid))
                }
                ("inactive", "dead", 0) => {
                    ensure!(
                        matches!(self.get("Job"), "" | "0"),
                        "systemd still has a pending job"
                    );
                    Ok(None)
                }
                _ => anyhow::bail!("systemd service is neither conclusively stopped nor running"),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const ACTIVE: &str = "Id=nession-agent.service\nLoadState=loaded\nFragmentPath=/private/unit\nNeedDaemonReload=no\nDropInPaths=\nControlPID=0\nType=simple\nRestart=on-failure\nKillMode=process\nSendSIGKILL=no\nExecStart={ path=/private/nession ; argv[]=/private/nession agent start ; ignore_errors=no ; status=0/0 }\nActiveState=active\nSubState=running\nMainPID=41\nInvocationID=12345678901234567890123456789012\n";

        #[test]
        fn only_the_effective_stock_definition_and_exact_pid_can_be_used() {
            let verify = |output: &str| {
                let unit = Unit::parse(output)?;
                unit.verify_definition(
                    "nession-agent.service",
                    "/private/unit",
                    "/private/nession",
                    "/private/nession agent start",
                )?;
                unit.active_pid()
            };
            assert_eq!(verify(ACTIVE).unwrap(), Some(41));
            for (from, to) in [
                ("DropInPaths=\n", "DropInPaths=/foreign/override\n"),
                ("NeedDaemonReload=no", "NeedDaemonReload=yes"),
                ("KillMode=process", "KillMode=control-group"),
                ("SendSIGKILL=no", "SendSIGKILL=yes"),
                ("agent start ;", "agent restart ;"),
                ("MainPID=41", "MainPID=0"),
                ("SubState=running", "SubState=auto-restart"),
                ("FragmentPath=/private/unit", "FragmentPath=/foreign/unit"),
            ] {
                assert!(verify(&ACTIVE.replace(from, to)).is_err());
            }
            assert!(verify(&format!("{ACTIVE}MainPID=42\n")).is_err());
        }

        #[test]
        fn server_binding_rejects_agent_job_and_agent_argv() {
            let verify = |output: &str| {
                Unit::parse(output)?.verify_definition(
                    "nession-server.service",
                    "/private/unit",
                    "/private/nession",
                    "/private/nession server start",
                )
            };
            let server = ACTIVE.replace("agent", "server");
            assert!(verify(&server).is_ok());
            assert!(verify(ACTIVE).is_err());
            assert!(verify(&server.replace("server start", "agent start")).is_err());
        }

        #[test]
        fn unsupported_supervisor_platforms_and_macos_server_refuse() {
            use super::super::{require_platform_supervisor, Component};
            for component in [Component::Agent, Component::Server] {
                assert!(require_platform_supervisor(true, false, component).is_ok());
                let error = require_platform_supervisor(false, false, component).unwrap_err();
                assert!(error
                    .to_string()
                    .contains("no verified maintenance contract"));
            }
            assert!(require_platform_supervisor(false, true, Component::Agent).is_ok());
            let macos_server =
                require_platform_supervisor(false, true, Component::Server).unwrap_err();
            assert!(macos_server
                .to_string()
                .contains("no verified maintenance contract"));
        }

        #[test]
        fn inactive_requires_no_pid_and_no_waiting_job() {
            let inactive = "ActiveState=inactive\nSubState=dead\nMainPID=0\nJob=0\n";
            assert_eq!(Unit::parse(inactive).unwrap().active_pid().unwrap(), None);
            let pending = inactive.replace("Job=0", "Job=199");
            assert!(Unit::parse(&pending).unwrap().active_pid().is_err());
        }
    }
}

#[cfg(any(target_os = "macos", test))]
mod launchd_proof {
    use anyhow::{ensure, Result};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) struct LaunchdJob {
        pub(super) path: String,
        pub(super) state: String,
        pub(super) pid: Option<u32>,
    }

    pub(super) fn parse_print(stdout: &str) -> Result<LaunchdJob> {
        let mut path = None;
        let mut state = None;
        let mut pid = None;
        for line in stdout.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("path = ") {
                if path.is_none() {
                    path = Some(value.to_owned());
                }
            } else if let Some(value) = line.strip_prefix("state = ") {
                if state.is_none() {
                    state = Some(value.to_owned());
                }
            } else if let Some(value) = line.strip_prefix("pid = ") {
                if pid.is_none() {
                    let parsed: u32 = value.parse()?;
                    if parsed > 0 {
                        pid = Some(parsed);
                    }
                }
            }
        }
        Ok(LaunchdJob {
            path: path.unwrap_or_default(),
            state: state.unwrap_or_default(),
            pid,
        })
    }

    pub(super) fn parse_enablement(stdout: &str, label: &str) -> String {
        let needle = format!("\"{label}\"");
        for line in stdout.lines().map(str::trim) {
            if line.contains(&needle) {
                if line.contains("=> disabled") || line.contains("=> true") {
                    return "disabled".to_owned();
                }
                if line.contains("=> enabled") || line.contains("=> false") {
                    return "enabled".to_owned();
                }
            }
        }
        "default".to_owned()
    }

    pub(super) fn verify_domain_pair(
        primary: Option<&LaunchdJob>,
        sibling: Option<&LaunchdJob>,
        expected_path: &str,
    ) -> Result<Option<u32>> {
        match (primary, sibling) {
            (None, None) => Ok(None),
            (None, Some(_)) => {
                anyhow::bail!("sibling launchd domain still has a loaded job after quiescence")
            }
            (Some(job), other) => {
                if let Some(other_job) = other {
                    ensure!(
                        other_job == job,
                        "sibling launchd domain names a distinct job instead of an alias"
                    );
                }
                ensure!(
                    job.path == expected_path,
                    "launchd loaded a different plist registration path"
                );
                ensure!(
                    job.state == "running",
                    "launchd job is loaded but not conclusively running"
                );
                let pid = job
                    .pid
                    .ok_or_else(|| anyhow::anyhow!("launchd running job is missing a valid PID"))?;
                Ok(Some(pid))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PRINT_RUNNING: &str = "gui/501/com.nession.agent = {\n\
            \tactive count = 1\n\
            \tpath = /Users/me/Library/LaunchAgents/com.nession.agent.plist\n\
            \tstate = running\n\
            \tpid = 4242\n\
            }\n";

        #[test]
        fn parses_running_launchd_job_and_rejects_sibling_disagreement() {
            let job = parse_print(PRINT_RUNNING).unwrap();
            assert_eq!(
                verify_domain_pair(Some(&job), Some(&job), &job.path).unwrap(),
                Some(4242)
            );
            assert_eq!(
                verify_domain_pair(Some(&job), None, &job.path).unwrap(),
                Some(4242)
            );
            assert_eq!(verify_domain_pair(None, None, &job.path).unwrap(), None);
            assert!(verify_domain_pair(None, Some(&job), &job.path).is_err());

            let distinct = LaunchdJob {
                pid: Some(9999),
                ..job.clone()
            };
            assert!(verify_domain_pair(Some(&job), Some(&distinct), &job.path).is_err());
            assert!(verify_domain_pair(Some(&job), None, "/elsewhere/other.plist").is_err());
        }

        #[test]
        fn parses_launchd_enablement_states() {
            assert_eq!(
                parse_enablement(
                    "disabled services = {\n\t\"com.nession.agent\" => enabled\n}",
                    "com.nession.agent"
                ),
                "enabled"
            );
            assert_eq!(
                parse_enablement(
                    "disabled services = {\n\t\"com.nession.agent\" => disabled\n}",
                    "com.nession.agent"
                ),
                "disabled"
            );
            assert_eq!(
                parse_enablement(
                    "disabled services = {\n\t\"other\" => disabled\n}",
                    "com.nession.agent"
                ),
                "default"
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod systemd;

#[cfg(target_os = "macos")]
mod launchd;
