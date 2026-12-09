//! Durable, cooperative transfer of the exclusive Server runtime.
//!
//! The Image Builder lock remains the writer fence. The journal additionally
//! requires positive release by its owner, even after the OS frees a dead
//! process's lock. Only the trusted deployment controller writes requests.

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
const MAX_RECORD_BYTES: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Ownership {
    Active { instance: Uuid, generation: Uuid },
    Released { successor: Uuid },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoffRequest {
    pub(crate) from: Uuid,
    pub(crate) generation: Uuid,
    pub(crate) to: Uuid,
}

pub(crate) struct RuntimeHandoff {
    request_path: PathBuf,
    pub(crate) instance: Uuid,
    pub(crate) generation: Uuid,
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
        let allowed = match current {
            None => config.bootstrap,
            Some(Ownership::Released { successor }) => successor == instance,
            Some(Ownership::Active { .. }) => false,
        };
        anyhow::ensure!(
            allowed,
            "Server runtime has no cooperative release for this instance"
        );
        let generation = Uuid::new_v4();
        publish(
            store.root(),
            &Ownership::Active {
                instance,
                generation,
            },
        )?;
        Ok(Some(Self {
            request_path: store.root().join(REQUEST_FILE),
            instance,
            generation,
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
                    .take(MAX_RECORD_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .is_ok()
                    && bytes.len() as u64 <= MAX_RECORD_BYTES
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
    pub(crate) fn release(&self, store: &BuildStore, successor: Uuid) -> Result<()> {
        anyhow::ensure!(
            read_record(&store.root().join(OWNER_FILE))?
                == Some(Ownership::Active {
                    instance: self.instance,
                    generation: self.generation,
                }),
            "Server writer journal changed during drain"
        );
        publish(store.root(), &Ownership::Released { successor })
    }
}

fn read_record<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("open Server writer journal"),
    };
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_RECORD_BYTES,
        "Server writer journal is too large"
    );
    Ok(Some(
        serde_json::from_slice(&bytes).context("decode Server writer journal")?,
    ))
}

fn publish(root: &Path, record: &Ownership) -> Result<()> {
    let pending = root.join(format!("{OWNER_FILE}.{}", Uuid::new_v4()));
    let path = root.join(OWNER_FILE);
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)?;
        file.write_all(&serde_json::to_vec(record)?)?;
        file.sync_all()?;
        fs::rename(&pending, &path)?;
        File::open(root)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result.context("publish Server writer journal")
}
