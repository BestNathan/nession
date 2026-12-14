//! Installer maintenance for an exact, stock user-service registration.
//! No enablement operation or service definition rewrite belongs here.

use crate::lifecycle::pid_file::Component;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Registration {
    #[serde(default)]
    role: SystemdRole,
    unit_file: PathBuf,
    unit_digest: String,
    executable: PathBuf,
    argv: String,
    uid: u32,
    bus_dev: u64,
    bus_ino: u64,
    enablement: String,
    pub(crate) invocation: String,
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
        cfg!(target_os = "linux") && self.role == SystemdRole::from(component)
    }
}

pub(crate) fn require_supported_platform(component: Component) -> anyhow::Result<()> {
    require_linux_supervisor(cfg!(target_os = "linux"), component)
}

fn require_linux_supervisor(linux: bool, component: Component) -> anyhow::Result<()> {
    anyhow::ensure!(
        linux,
        "{} supervisor has no verified maintenance contract on this platform",
        component.as_str()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn manager_invoked_for(component: Component) -> bool {
    match component {
        Component::Agent => super::manager_invoked_process(),
        Component::Server => super::manager_invoked_with(super::MANAGED_SERVER_ENV),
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
        fn launchd_roles_refuse_without_a_verified_platform_contract() {
            use super::super::{require_linux_supervisor, Component};
            for component in [Component::Agent, Component::Server] {
                let error = require_linux_supervisor(false, component).unwrap_err();
                assert!(error
                    .to_string()
                    .contains("no verified maintenance contract"));
            }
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

#[cfg(target_os = "linux")]
mod systemd;
