//! Durable, cooperative transfer of the exclusive Server runtime.
//!
//! The Image Builder lock remains the writer fence. The journal additionally
//! requires positive release by its owner, even after the OS frees a dead
//! process's lock. Only the trusted deployment controller writes requests.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use nession_common::config::RuntimeHandoffConfig;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::image::BuildStore;

pub(crate) const REQUEST_FILE: &str = ".runtime-handoff-request.json";
const OWNER_FILE: &str = ".runtime-owner-v1.json";
const MAX_REQUEST_BYTES: u64 = 4096;
const MAX_JOURNAL_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Ownership {
    Active {
        instance: Uuid,
        generation: Uuid,
    },
    Released {
        successor: Uuid,
        routes: RouteSnapshot,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoffRequest {
    pub(crate) from: Uuid,
    pub(crate) generation: Uuid,
    pub(crate) to: Uuid,
}

/// The live command channels and exact Session incarnations to recover.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteSnapshot {
    agents: BTreeSet<String>,
    sessions: BTreeSet<(String, Option<String>)>,
}

impl RouteSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.sessions.is_empty()
    }

    pub(crate) fn covers(&self, expected: &Self) -> bool {
        expected.agents.is_subset(&self.agents) && expected.sessions.is_subset(&self.sessions)
    }

    pub(crate) async fn observe(
        agents: &crate::registry::AgentRegistry,
        broker: &crate::server::command_broker::CommandBroker,
        sessions: &crate::registry::SessionRegistry,
    ) -> Self {
        let mut live = BTreeSet::new();
        for agent in agents.list().await {
            if broker.active_generation(&agent.agent_id).await.is_some() {
                live.insert(agent.agent_id);
            }
        }
        let sessions = sessions
            .list()
            .await
            .into_iter()
            .filter(|session| {
                live.contains(&session.agent_id)
                    && matches!(
                        session.status,
                        crate::registry::SessionStatus::Active
                            | crate::registry::SessionStatus::Detached
                    )
            })
            .map(|session| (session.session_id, session.instance_id))
            .collect();
        Self {
            agents: live,
            sessions,
        }
    }
}

pub(crate) struct RuntimeHandoff {
    request_path: PathBuf,
    pub(crate) instance: Uuid,
    pub(crate) generation: Uuid,
    pub(crate) routes: RouteSnapshot,
}

impl RuntimeHandoff {
    pub(crate) fn claim(
        store: &BuildStore,
        config: Option<&RuntimeHandoffConfig>,
    ) -> Result<Option<Self>> {
        let path = store.root().join(OWNER_FILE);
        let current: Option<Ownership> = read_record(&path)?;
        let Some(config) = config else {
            anyhow::ensure!(
                current.is_none(),
                "build root belongs to cooperative Server runtime"
            );
            return Ok(None);
        };
        let instance = Uuid::parse_str(&config.instance).context("invalid Server instance ID")?;
        anyhow::ensure!(!instance.is_nil(), "invalid Server instance ID");
        let routes = match current {
            None if config.bootstrap => RouteSnapshot::default(),
            Some(Ownership::Released { successor, routes }) if successor == instance => routes,
            _ => anyhow::bail!("Server runtime has no cooperative release for this instance"),
        };
        let generation = Uuid::new_v4();
        publish_record(
            store.root(),
            OWNER_FILE,
            &Ownership::Active {
                instance,
                generation,
            },
            MAX_JOURNAL_BYTES,
        )?;
        Ok(Some(Self {
            request_path: store.root().join(REQUEST_FILE),
            instance,
            generation,
            routes,
        }))
    }

    pub(crate) async fn wait_request(&self) -> Uuid {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            if let Ok(file) = tokio::fs::File::open(&self.request_path).await {
                use tokio::io::AsyncReadExt;
                let mut bytes = Vec::new();
                if file
                    .take(MAX_REQUEST_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .is_ok()
                    && bytes.len() as u64 <= MAX_REQUEST_BYTES
                {
                    if let Ok(request) = serde_json::from_slice::<HandoffRequest>(&bytes) {
                        if request.from == self.instance
                            && request.generation == self.generation
                            && request.to != self.instance
                            && !request.to.is_nil()
                        {
                            return request.to;
                        }
                    }
                }
            }
        }
    }

    /// Called only after a successful runtime drain while its fence is held.
    pub(crate) fn release(
        &self,
        store: &BuildStore,
        successor: Uuid,
        routes: RouteSnapshot,
    ) -> Result<()> {
        anyhow::ensure!(
            read_record(&store.root().join(OWNER_FILE))?
                == Some(Ownership::Active {
                    instance: self.instance,
                    generation: self.generation,
                }),
            "Server writer journal changed during drain"
        );
        publish_record(
            store.root(),
            OWNER_FILE,
            &Ownership::Released { successor, routes },
            MAX_JOURNAL_BYTES,
        )
    }
}

pub(crate) fn read_ownership(root: &Path) -> Result<Option<Ownership>> {
    read_record(&root.join(OWNER_FILE))
}

pub(crate) fn read_request(root: &Path) -> Result<Option<HandoffRequest>> {
    read_record(&root.join(REQUEST_FILE))
}

/// Publish a generation-bound handoff request.
///
/// The request is written only by the trusted deployment controller, and only
/// after the candidate ingress has proved it can reach the serving writer.
/// Re-publishing the same request is idempotent: the owner either observes
/// the matching generation or ignores it.
pub(crate) fn publish_request(root: &Path, request: &HandoffRequest) -> Result<()> {
    publish_record(root, REQUEST_FILE, request, MAX_REQUEST_BYTES)
}

/// Retract `request` only when the durable file still holds exactly it.
///
/// This is the controller's safe abort before release: the owner journal is
/// never touched, so a request the owner has not acted on cannot start a
/// later handoff. An already-changed request is left alone.
pub(crate) fn withdraw_request(root: &Path, request: &HandoffRequest) -> Result<bool> {
    if read_request(root)?.as_ref() != Some(request) {
        return Ok(false);
    }
    match fs::remove_file(root.join(REQUEST_FILE)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("withdraw Server handoff request"),
    }
}

fn read_record<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("open Server writer journal"),
    };
    let mut bytes = Vec::new();
    file.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_JOURNAL_BYTES,
        "Server writer journal is too large"
    );
    Ok(Some(
        serde_json::from_slice(&bytes).context("decode Server writer journal")?,
    ))
}

pub(crate) fn publish_record<T: Serialize + ?Sized>(
    root: &Path,
    name: &str,
    record: &T,
    max_bytes: u64,
) -> Result<()> {
    let pending = root.join(format!("{name}.{}", Uuid::new_v4()));
    let path = root.join(name);
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)?;
        let bytes = serde_json::to_vec(record)?;
        anyhow::ensure!(
            bytes.len() as u64 <= max_bytes,
            "{name} is too large for the Server writer journal"
        );
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&pending, &path)?;
        File::open(root)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result.with_context(|| format!("publish {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reconnect_requires_the_current_agent_channel_and_session_incarnation() {
        let expected = RouteSnapshot {
            agents: BTreeSet::from(["agent".to_string()]),
            sessions: BTreeSet::from([("agent:shell".into(), Some("old-instance".into()))]),
        };
        let mut live = RouteSnapshot::default();
        assert!(!live.covers(&expected));
        live.agents = expected.agents.clone();
        assert!(!live.covers(&expected));
        live.sessions
            .insert(("agent:shell".into(), Some("new-instance".into())));
        assert!(!live.covers(&expected));
        live.sessions = expected.sessions.clone();
        assert!(live.covers(&expected));
    }
}
