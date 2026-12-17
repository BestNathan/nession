//! Same-user attachment service hosted by the existing Nession Agent.

use std::collections::HashMap;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nession_chrome::manager::{Attachment, AuthorizedTab, ChromeManager};
use nession_chrome::model::{ChromeOutcomeCode, ChromeTabAccess};
use nix::unistd::Uid;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{oneshot, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use uuid::Uuid;

use crate::local::{self, Access, Reply, Request};
use crate::pairing::Pairings;

const MAX_CONNECTIONS: usize = 48;
const PAIRED_IDLE: Duration = Duration::from_secs(20);
const UNPAIRED_IDLE: Duration = Duration::from_secs(150);
const SOCKET_NAME: &str = "chrome-native.sock";

pub fn socket_path() -> io::Result<PathBuf> {
    Ok(nession_common::paths::ensure_runtime_dir()?
        .canonicalize()?
        .join(SOCKET_NAME))
}

struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if self.path.symlink_metadata().is_ok_and(|m| {
            m.file_type().is_socket() && m.dev() == self.device && m.ino() == self.inode
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

async fn bind(path: &Path) -> io::Result<(UnixListener, SocketFile)> {
    let parent = path.parent().ok_or_else(local::rejected)?;
    let metadata = parent.symlink_metadata()?;
    let uid = Uid::effective().as_raw();
    if !metadata.is_dir()
        || metadata.uid() != uid
        || metadata.mode() & 0o777 != 0o700
        || parent.canonicalize()? != parent
    {
        return Err(local::rejected());
    }
    match path.symlink_metadata() {
        Ok(existing) => {
            if !existing.file_type().is_socket()
                || existing.uid() != uid
                || existing.mode() & 0o777 != 0o600
            {
                return Err(local::rejected());
            }
            // A reachable owner is authoritative. Remove only an unreachable,
            // same-user socket with the expected identity in the private root.
            let result = timeout(local::DEADLINE, UnixStream::connect(path)).await?;
            if !matches!(result, Err(error) if error.kind() == io::ErrorKind::ConnectionRefused) {
                return Err(io::Error::from(io::ErrorKind::AddrInUse));
            }
            let current = path.symlink_metadata()?;
            if current.dev() != existing.dev() || current.ino() != existing.ino() {
                return Err(local::rejected());
            }
            fs::remove_file(path)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    let node = path.symlink_metadata()?;
    let file = SocketFile {
        path: path.to_owned(),
        device: node.dev(),
        inode: node.ino(),
    };
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    Ok((listener, file))
}

struct Active {
    profile: Uuid,
    expected_agent: String,
    credential: String,
    attachment: Attachment,
}

struct Authorization {
    pairings: Pairings,
    active: HashMap<Uuid, Attachment>,
}

struct Service {
    manager: Arc<ChromeManager>,
    name: String,
    // This serializes durable approval/credential transitions with the
    // corresponding in-memory attachment transition. Registry external
    // operations touch only bounded state and never wait on a managed child.
    auth: Mutex<Authorization>,
}

pub struct Endpoint {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Endpoint {
    pub async fn start(
        path: &Path,
        manager: Arc<ChromeManager>,
        display_name: Option<&str>,
    ) -> io::Result<Self> {
        let pairings = Pairings::open(manager.context().data_dir(), manager.agent_id().into())?;
        let name = display_name
            .filter(|s| !s.trim().is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
            .unwrap_or_else(|| manager.agent_id())
            .to_owned();
        let (listener, socket_file) = bind(path).await?;
        let service = Arc::new(Service {
            manager,
            name,
            auth: Mutex::new(Authorization {
                pairings,
                active: HashMap::new(),
            }),
        });
        let (stop, mut stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _socket_file = socket_file;
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    _ = peers.join_next(), if !peers.is_empty() => {}
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break; };
                        if peers.len() >= MAX_CONNECTIONS
                            || !stream.peer_cred().is_ok_and(|peer| peer.uid() == Uid::effective().as_raw())
                        {
                            continue;
                        }
                        let service = Arc::clone(&service);
                        peers.spawn(async move { service.run(stream).await; });
                    }
                }
            }
            peers.shutdown().await;
            let mut authorization = service.auth.lock().await;
            for (_, attachment) in authorization.active.drain() {
                service.withdraw(&attachment).await;
            }
        });
        Ok(Self { stop, task })
    }

    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

impl Service {
    async fn withdraw(&self, attachment: &Attachment) {
        if self
            .manager
            .replace_inventory(attachment, Vec::new())
            .await
            .is_err()
        {
            return;
        }
        // A concurrent status read can briefly hold the registry entry.
        // The inventory is already withdrawn; retry only the same generation.
        for _ in 0..3 {
            match self.manager.detach_external(attachment).await {
                Err(error) if error.code == ChromeOutcomeCode::Conflict => {
                    tokio::task::yield_now().await
                }
                _ => break,
            }
        }
    }

    async fn run(self: Arc<Self>, mut stream: UnixStream) {
        let mut active: Option<Active> = None;
        loop {
            let idle = if active.is_some() {
                PAIRED_IDLE
            } else {
                UNPAIRED_IDLE
            };
            let Ok(Ok(Some(request))) =
                timeout(idle, local::read_async::<Request>(&mut stream)).await
            else {
                break;
            };
            let admin = matches!(request, Request::Approve {});
            if !admin && !request.valid() {
                break;
            }
            let reply = self.handle(request, &mut active).await;
            let Ok(bytes) = local::frame(&reply) else {
                break;
            };
            if !matches!(
                timeout(local::DEADLINE, stream.write_all(&bytes)).await,
                Ok(Ok(()))
            ) || admin
            {
                break;
            }
        }
        if let Some(active) = active {
            let mut auth = self.auth.lock().await;
            if auth.active.get(&active.profile) == Some(&active.attachment) {
                auth.active.remove(&active.profile);
                self.withdraw(&active.attachment).await;
            }
        }
    }

    async fn handle(&self, request: Request, active: &mut Option<Active>) -> Reply {
        match request {
            Request::Status {} => Reply::Status {
                agent_id: self.manager.agent_id().into(),
                agent_name: self.name.clone(),
            },
            Request::Approve {} if active.is_none() => Reply::Approval {
                nonce: self.auth.lock().await.pairings.approve(),
            },
            Request::Pair {
                profile_id,
                expected_agent_id,
                nonce,
                alias,
            } if active.is_none() => {
                let mut auth = self.auth.lock().await;
                match auth
                    .pairings
                    .redeem(&expected_agent_id, profile_id, &nonce, alias)
                {
                    Ok(Some(credential)) => {
                        if let Some(old) = auth.active.remove(&profile_id) {
                            self.withdraw(&old).await;
                        }
                        Reply::Paired { credential }
                    }
                    _ => Reply::Denied {},
                }
            }
            Request::Attach {
                profile_id,
                expected_agent_id,
                credential,
            } if active.is_none() => {
                let mut auth = self.auth.lock().await;
                if !auth
                    .pairings
                    .authenticates(&expected_agent_id, profile_id, &credential)
                {
                    return Reply::Denied {};
                }
                let Some(alias) = auth.pairings.alias(profile_id) else {
                    return Reply::Denied {};
                };
                let Ok(attachment) = self
                    .manager
                    .attach_external(&expected_agent_id, profile_id, alias)
                    .await
                else {
                    return Reply::Denied {};
                };
                let generation = attachment.instance_id;
                auth.active.insert(profile_id, attachment.clone());
                *active = Some(Active {
                    profile: profile_id,
                    expected_agent: expected_agent_id,
                    credential,
                    attachment,
                });
                Reply::Attached { generation }
            }
            Request::Inventory { generation, tabs } => {
                let Some(lease) = same_generation(active.as_ref(), generation) else {
                    return Reply::Denied {};
                };
                let mut auth = self.auth.lock().await;
                if auth.active.get(&lease.profile) != Some(&lease.attachment) {
                    *active = None;
                    return Reply::Denied {};
                }
                if !auth.pairings.authenticates(
                    &lease.expected_agent,
                    lease.profile,
                    &lease.credential,
                ) {
                    auth.active.remove(&lease.profile);
                    self.withdraw(&lease.attachment).await;
                    *active = None;
                    return Reply::Denied {};
                }
                let authorized = tabs
                    .into_iter()
                    .map(|tab| AuthorizedTab {
                        local_id: tab.local_id,
                        origin: tab.origin,
                        access: match tab.access {
                            Access::ReadOnly => ChromeTabAccess::ReadOnly,
                            Access::Interactive => ChromeTabAccess::Interactive,
                        },
                    })
                    .collect();
                if self
                    .manager
                    .replace_inventory(&lease.attachment, authorized)
                    .await
                    .is_ok()
                {
                    Reply::Ack {}
                } else {
                    auth.active.remove(&lease.profile);
                    self.withdraw(&lease.attachment).await;
                    *active = None;
                    Reply::Denied {}
                }
            }
            Request::Unpair { generation } => {
                let Some(lease) = same_generation(active.as_ref(), generation) else {
                    return Reply::Denied {};
                };
                let mut auth = self.auth.lock().await;
                if auth.active.get(&lease.profile) != Some(&lease.attachment) {
                    *active = None;
                    return Reply::Denied {};
                }
                if auth.pairings.revoke(lease.profile).is_err() {
                    return Reply::Denied {};
                }
                auth.active.remove(&lease.profile);
                self.withdraw(&lease.attachment).await;
                *active = None;
                Reply::Ack {}
            }
            _ => Reply::Denied {},
        }
    }
}

fn same_generation(active: Option<&Active>, expected: Uuid) -> Option<&Active> {
    active.filter(|current| current.attachment.instance_id == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::SharedTab;
    use nession_common::extension::ExtensionContext;

    async fn request(stream: &mut UnixStream, request: Request) -> Reply {
        stream
            .write_all(&local::frame(&request).unwrap())
            .await
            .unwrap();
        timeout(local::DEADLINE, local::read_async(stream))
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn live_endpoint_limits_profile_authority_to_the_current_attachment() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("agent.sock");
        let manager = ChromeManager::open(
            "fixture-agent".into(),
            ExtensionContext::new("chrome", root),
            None,
        )
        .await
        .unwrap();
        let endpoint = Endpoint::start(&socket, Arc::clone(&manager), Some("Fixture Agent"))
            .await
            .unwrap();
        let mut first = local::connect(&socket).await.unwrap();
        let mut second = local::connect(&socket).await.unwrap();
        let profile = Uuid::new_v4();
        let generation = Uuid::new_v4();
        assert!(matches!(
            request(
                &mut first,
                Request::Inventory {
                    generation,
                    tabs: Vec::new()
                }
            )
            .await,
            Reply::Denied {}
        ));

        let nonce = local::approve(&socket).await.unwrap();
        let pair = || Request::Pair {
            profile_id: profile,
            expected_agent_id: "fixture-agent".into(),
            nonce: nonce.clone(),
            alias: "Browser One".into(),
        };
        let Reply::Paired { credential } = request(&mut first, pair()).await else {
            panic!("pairing failed")
        };
        assert!(matches!(
            request(&mut second, pair()).await,
            Reply::Denied {}
        ));
        let attach = |profile_id, expected_agent_id: &str| Request::Attach {
            profile_id,
            expected_agent_id: expected_agent_id.into(),
            credential: credential.clone(),
        };
        assert!(matches!(
            request(&mut second, attach(Uuid::new_v4(), "fixture-agent")).await,
            Reply::Denied {}
        ));
        assert!(matches!(
            request(&mut second, attach(profile, "wrong-agent")).await,
            Reply::Denied {}
        ));
        let Reply::Attached { generation: old } =
            request(&mut first, attach(profile, "fixture-agent")).await
        else {
            panic!("attachment failed")
        };
        let inventory = Request::Inventory {
            generation: old,
            tabs: vec![SharedTab {
                local_id: Uuid::new_v4(),
                origin: "https://fixture.invalid".into(),
                access: Access::Interactive,
            }],
        };
        assert!(matches!(
            request(&mut first, inventory).await,
            Reply::Ack {}
        ));
        let first_instance = manager.list().await.pop().unwrap();
        assert_eq!(first_instance.shared_tabs.len(), 1);

        let mut other = local::connect(&socket).await.unwrap();
        let other_profile = Uuid::new_v4();
        let other_nonce = local::approve(&socket).await.unwrap();
        let Reply::Paired {
            credential: other_credential,
        } = request(
            &mut other,
            Request::Pair {
                profile_id: other_profile,
                expected_agent_id: "fixture-agent".into(),
                nonce: other_nonce,
                alias: "Browser Two".into(),
            },
        )
        .await
        else {
            panic!("second profile pairing failed")
        };
        let Reply::Attached {
            generation: other_generation,
        } = request(
            &mut other,
            Request::Attach {
                profile_id: other_profile,
                expected_agent_id: "fixture-agent".into(),
                credential: other_credential,
            },
        )
        .await
        else {
            panic!("second profile attachment failed")
        };
        assert_ne!(other_generation, old);
        assert!(matches!(
            request(
                &mut other,
                Request::Inventory {
                    generation: other_generation,
                    tabs: vec![SharedTab {
                        local_id: Uuid::new_v4(),
                        origin: "https://other.fixture.invalid".into(),
                        access: Access::ReadOnly,
                    }],
                },
            )
            .await,
            Reply::Ack {}
        ));
        let instances = manager.list().await;
        assert_eq!(instances.len(), 2);
        assert!(instances.contains(&first_instance));
        let other_instance = instances
            .into_iter()
            .find(|instance| instance.chrome_id != first_instance.chrome_id)
            .unwrap();
        assert_eq!(other_instance.shared_tabs.len(), 1);
        assert_eq!(
            other_instance.shared_tabs[0].origin,
            "https://other.fixture.invalid"
        );
        let Reply::Attached { generation: new } =
            request(&mut second, attach(profile, "fixture-agent")).await
        else {
            panic!("replacement failed")
        };
        assert_ne!(old, new);
        assert!(manager
            .status(&first_instance.chrome_id, None)
            .await
            .unwrap()
            .shared_tabs
            .is_empty());
        assert!(matches!(
            request(&mut first, Request::Unpair { generation: old }).await,
            Reply::Denied {}
        ));
        assert!(matches!(
            request(&mut second, Request::Unpair { generation: new }).await,
            Reply::Ack {}
        ));
        assert!(matches!(
            request(&mut first, attach(profile, "fixture-agent")).await,
            Reply::Denied {}
        ));
        let revoked = manager
            .status(&first_instance.chrome_id, None)
            .await
            .unwrap();
        assert!(revoked.instance_id.is_none());
        assert!(revoked.shared_tabs.is_empty());
        assert_eq!(
            manager
                .status(&other_instance.chrome_id, None)
                .await
                .unwrap(),
            other_instance
        );
        endpoint.shutdown().await;
        assert!(!socket.exists());
    }
}
