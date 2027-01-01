//! Same-user attachment service hosted by the existing Nession Agent.

use std::collections::HashMap;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nession_chrome::adapter::{ExternalCommandBridge, ExternalTabCommand, ExternalTabReply};
use nession_chrome::auth::{ExternalRemoteControlCapabilities, BRIDGE_PROTOCOL_VERSION};
use nession_chrome::manager::{Attachment, AuthorizedTab, ChromeManager, Fault};
use nession_chrome::model::{ChromeOutcomeCode, ChromeTabAccess, ChromeTabOwnership};
use nix::unistd::Uid;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use uuid::Uuid;

use crate::local::{self, Access, Reply, Request, TabOwnership};
use crate::pairing::Pairings;

const MAX_CONNECTIONS: usize = 48;
const MAX_PENDING_COMMANDS: usize = 8;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const PAIRED_IDLE: Duration = Duration::from_secs(20);
const UNPAIRED_IDLE: Duration = Duration::from_secs(150);
const SOCKET_NAME: &str = "chrome-native.sock";

struct OutgoingCommand {
    call_id: Uuid,
    command: ExternalTabCommand,
    reply_tx: oneshot::Sender<Result<ExternalTabReply, Fault>>,
}

struct ReloadNotice {
    request_id: Uuid,
    target_version: String,
    target_commit: Option<String>,
    expected_extension_id: String,
}

struct LiveProfile {
    attachment: Attachment,
    supports_extension_reload: bool,
    extension_version: Option<String>,
    compatible: bool,
    reload_tx: mpsc::Sender<ReloadNotice>,
}

fn known_extension_id(id: &str) -> bool {
    crate::installation::identity(false).is_ok_and(|release| release.id == id)
        || crate::installation::identity(true).is_ok_and(|dev| dev.id == id)
}

struct SocketExternalBridge {
    tx: mpsc::Sender<OutgoingCommand>,
}

#[async_trait]
impl ExternalCommandBridge for SocketExternalBridge {
    async fn execute(&self, command: ExternalTabCommand) -> Result<ExternalTabReply, Fault> {
        let call_id = Uuid::new_v4();
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(OutgoingCommand {
                call_id,
                command,
                reply_tx,
            })
            .await
            .map_err(|_| Fault::new(ChromeOutcomeCode::Offline, "chrome_extension_disconnected"))?;
        match timeout(COMMAND_TIMEOUT, reply_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Fault::new(
                ChromeOutcomeCode::Offline,
                "chrome_extension_disconnected",
            )),
            Err(_) => Err(Fault::new(
                ChromeOutcomeCode::Unavailable,
                "chrome_extension_command_timeout",
            )),
        }
    }
}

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
    cmd_rx: mpsc::Receiver<OutgoingCommand>,
    reload_rx: mpsc::Receiver<ReloadNotice>,
}

struct Authorization {
    pairings: Pairings,
    active: HashMap<Uuid, LiveProfile>,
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
            for (_, live) in authorization.active.drain() {
                service.withdraw(&live.attachment).await;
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

    async fn run(self: Arc<Self>, stream: UnixStream) {
        let (mut reader, mut writer) = stream.into_split();
        let mut active: Option<Active> = None;
        let mut pending: HashMap<Uuid, oneshot::Sender<Result<ExternalTabReply, Fault>>> =
            HashMap::new();
        loop {
            let idle = if active.is_some() {
                PAIRED_IDLE
            } else {
                UNPAIRED_IDLE
            };
            enum ActiveEvent {
                Command(OutgoingCommand),
                Reload(ReloadNotice),
            }
            let next_event = async {
                match active.as_mut() {
                    Some(a) => tokio::select! {
                        cmd = a.cmd_rx.recv() => match cmd {
                            Some(outgoing) => ActiveEvent::Command(outgoing),
                            None => std::future::pending().await,
                        },
                        reload = a.reload_rx.recv() => match reload {
                            Some(notice) => ActiveEvent::Reload(notice),
                            None => std::future::pending().await,
                        },
                    },
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                incoming = timeout(idle, local::read_async_request(&mut reader)) => {
                    let Ok(Ok(Some(request))) = incoming else {
                        break;
                    };
                    let admin = matches!(
                        request,
                        Request::Approve {}
                            | Request::InstallationStatus {}
                            | Request::ReloadExtensions { .. }
                    );
                    if admin {
                        if !request.valid_admin() {
                            break;
                        }
                    } else if !request.valid() {
                        break;
                    }
                    if let Request::CommandReply { call_id, generation, reply } = request {
                        if same_generation(active.as_ref(), generation).is_some() {
                            if let Some(tx) = pending.remove(&call_id) {
                                let _ = tx.send(Ok(reply));
                            }
                        }
                        continue;
                    }
                    let reply = self.handle(request, &mut active).await;
                    if active.is_none() {
                        for (_, tx) in pending.drain() {
                            let _ = tx.send(Err(Fault::new(
                                ChromeOutcomeCode::Offline,
                                "chrome_extension_disconnected",
                            )));
                        }
                    }
                    let Ok(bytes) = local::frame(&reply) else {
                        break;
                    };
                    if !matches!(
                        timeout(local::DEADLINE, writer.write_all(&bytes)).await,
                        Ok(Ok(()))
                    ) || admin
                    {
                        break;
                    }
                }
                event = next_event => match event {
                    ActiveEvent::Command(outgoing) => {
                        let Some(current) = active.as_ref() else {
                            let _ = outgoing.reply_tx.send(Err(Fault::new(
                                ChromeOutcomeCode::Offline,
                                "chrome_extension_disconnected",
                            )));
                            continue;
                        };
                        if pending.len() >= MAX_PENDING_COMMANDS {
                            let _ = outgoing.reply_tx.send(Err(Fault::new(
                                ChromeOutcomeCode::Conflict,
                                "chrome_extension_command_queue_full",
                            )));
                            continue;
                        }
                        let frame_msg = Reply::Command {
                            call_id: outgoing.call_id,
                            generation: current.attachment.instance_id,
                            command: outgoing.command,
                        };
                        let Ok(bytes) = local::frame(&frame_msg) else {
                            let _ = outgoing.reply_tx.send(Err(Fault::new(
                                ChromeOutcomeCode::InvalidRequest,
                                "chrome_extension_command_too_large",
                            )));
                            continue;
                        };
                        if !matches!(
                            timeout(local::DEADLINE, writer.write_all(&bytes)).await,
                            Ok(Ok(()))
                        ) {
                            let _ = outgoing.reply_tx.send(Err(Fault::new(
                                ChromeOutcomeCode::Offline,
                                "chrome_extension_disconnected",
                            )));
                            break;
                        }
                        pending.insert(outgoing.call_id, outgoing.reply_tx);
                    }
                    ActiveEvent::Reload(notice) => {
                        if active.is_none() {
                            continue;
                        }
                        let frame_msg = Reply::ReloadExtension {
                            request_id: notice.request_id,
                            target_version: notice.target_version,
                            target_commit: notice.target_commit,
                            expected_extension_id: notice.expected_extension_id,
                        };
                        let Ok(bytes) = local::frame(&frame_msg) else {
                            continue;
                        };
                        if !matches!(
                            timeout(local::DEADLINE, writer.write_all(&bytes)).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                }
            }
        }
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(Fault::new(
                ChromeOutcomeCode::Offline,
                "chrome_extension_disconnected",
            )));
        }
        if let Some(active) = active {
            let mut auth = self.auth.lock().await;
            if auth
                .active
                .get(&active.profile)
                .is_some_and(|live| live.attachment == active.attachment)
            {
                auth.active.remove(&active.profile);
                self.withdraw(&active.attachment).await;
            }
        }
    }

    async fn handle(&self, request: Request, active: &mut Option<Active>) -> Reply {
        match request {
            Request::InstallationStatus {} if active.is_none() => {
                let auth = self.auth.lock().await;
                let profiles: Vec<local::ConnectedProfile> = auth
                    .active
                    .iter()
                    .map(|(profile_id, live)| local::ConnectedProfile {
                        profile_id: *profile_id,
                        instance_id: live.attachment.instance_id,
                        extension_version: live.extension_version.clone(),
                        supports_extension_reload: live.supports_extension_reload,
                        compatible: live.compatible,
                    })
                    .collect();
                Reply::InstallationStatus {
                    version: env!("CARGO_PKG_VERSION").into(),
                    connected_profiles: profiles.len(),
                    profiles,
                }
            }
            Request::ReloadExtensions {
                request_id,
                target_version,
                target_commit,
                expected_extension_id,
            } if active.is_none() => {
                if !known_extension_id(&expected_extension_id) {
                    return Reply::Denied {};
                }
                let auth = self.auth.lock().await;
                let connected_profiles = auth.active.len();
                let mut notified_profiles = 0;
                let mut unsupported_profiles = 0;
                for live in auth.active.values() {
                    if !live.supports_extension_reload {
                        unsupported_profiles += 1;
                        continue;
                    }
                    let notice = ReloadNotice {
                        request_id,
                        target_version: target_version.clone(),
                        target_commit: target_commit.clone(),
                        expected_extension_id: expected_extension_id.clone(),
                    };
                    if live.reload_tx.try_send(notice).is_ok() {
                        notified_profiles += 1;
                    }
                }
                Reply::ReloadDispatched {
                    notified_profiles,
                    unsupported_profiles,
                    connected_profiles,
                }
            }
            Request::Status {} => Reply::Status {
                agent_id: self.manager.agent_id().into(),
                agent_name: self.name.clone(),
                agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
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
                            self.withdraw(&old.attachment).await;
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
                remote_control_supported,
                remote_control_enabled,
                chrome_permissions_ready,
                default_profile,
                domain_allowlist_enabled,
                allowed_domains,
                bridge_protocol_version,
                compatible_nession,
                extension_version,
                supports_extension_reload,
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
                let Ok(normalized_domains) =
                    nession_chrome::auth::normalize_allowed_domains(&allowed_domains)
                else {
                    return Reply::Denied {};
                };
                let (cmd_tx, cmd_rx) = mpsc::channel(MAX_PENDING_COMMANDS);
                let bridge: Arc<dyn ExternalCommandBridge> =
                    Arc::new(SocketExternalBridge { tx: cmd_tx });
                let Ok(attachment) = self
                    .manager
                    .attach_external_with_bridge(&expected_agent_id, profile_id, alias, bridge)
                    .await
                else {
                    return Reply::Denied {};
                };
                let live_extension_version = extension_version.clone();
                let caps = ExternalRemoteControlCapabilities {
                    supported: remote_control_supported,
                    opt_in_enabled: remote_control_enabled,
                    chrome_permissions_ready,
                    default_profile,
                    domain_allowlist_enabled,
                    allowed_domains: normalized_domains,
                    bridge_protocol_version,
                    compatible_nession,
                    extension_version,
                    agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                };
                let compatible = caps.is_protocol_compatible();
                if self
                    .manager
                    .update_external_capabilities(&attachment, caps)
                    .await
                    .is_err()
                {
                    auth.active.remove(&profile_id);
                    self.withdraw(&attachment).await;
                    return Reply::Denied {};
                }
                let generation = attachment.instance_id;
                let (reload_tx, reload_rx) = mpsc::channel(4);
                auth.active.insert(
                    profile_id,
                    LiveProfile {
                        attachment: attachment.clone(),
                        supports_extension_reload,
                        extension_version: live_extension_version,
                        compatible,
                        reload_tx,
                    },
                );
                *active = Some(Active {
                    profile: profile_id,
                    expected_agent: expected_agent_id,
                    credential,
                    attachment,
                    cmd_rx,
                    reload_rx,
                });
                Reply::Attached {
                    generation,
                    agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                    bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                    compatible: Some(compatible),
                }
            }
            Request::Inventory {
                generation,
                tabs,
                remote_control_enabled,
                chrome_permissions_ready,
                default_profile,
                domain_allowlist_enabled,
                allowed_domains,
                bridge_protocol_version,
                compatible_nession,
                extension_version,
                supports_extension_reload,
            } => {
                let Some(lease) = same_generation(active.as_ref(), generation) else {
                    return Reply::Denied {};
                };
                let mut auth = self.auth.lock().await;
                if !auth
                    .active
                    .get(&lease.profile)
                    .is_some_and(|live| live.attachment == lease.attachment)
                {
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
                let normalized_domains = match allowed_domains {
                    Some(domains) => {
                        let Ok(norm) = nession_chrome::auth::normalize_allowed_domains(&domains)
                        else {
                            return Reply::Denied {};
                        };
                        Some(norm)
                    }
                    None => None,
                };
                let live_extension_version = extension_version.clone();
                let mut compatible = None;
                if remote_control_enabled.is_some()
                    || chrome_permissions_ready.is_some()
                    || default_profile.is_some()
                    || domain_allowlist_enabled.is_some()
                    || normalized_domains.is_some()
                    || bridge_protocol_version.is_some()
                    || compatible_nession.is_some()
                    || extension_version.is_some()
                {
                    if let Ok(ok) = self
                        .manager
                        .patch_external_capabilities(
                            &lease.attachment,
                            remote_control_enabled,
                            chrome_permissions_ready,
                            default_profile,
                            domain_allowlist_enabled,
                            normalized_domains,
                            bridge_protocol_version,
                            compatible_nession,
                            extension_version,
                        )
                        .await
                    {
                        compatible = Some(ok);
                    }
                }
                if let Some(live) = auth
                    .active
                    .get_mut(&lease.profile)
                    .filter(|live| live.attachment == lease.attachment)
                {
                    if let Some(version) = live_extension_version {
                        live.extension_version = Some(version);
                    }
                    if let Some(ok) = compatible {
                        live.compatible = ok;
                    }
                    if let Some(supported) = supports_extension_reload {
                        live.supports_extension_reload = supported;
                    }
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
                        ownership: match tab.ownership {
                            TabOwnership::Manual => ChromeTabOwnership::Manual,
                            TabOwnership::Owned => ChromeTabOwnership::Owned,
                        },
                    })
                    .collect();
                if self
                    .manager
                    .replace_inventory(&lease.attachment, authorized)
                    .await
                    .is_ok()
                {
                    Reply::Ack {
                        agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                        bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                        compatible,
                    }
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
                if !auth
                    .active
                    .get(&lease.profile)
                    .is_some_and(|live| live.attachment == lease.attachment)
                {
                    *active = None;
                    return Reply::Denied {};
                }
                if auth.pairings.revoke(lease.profile).is_err() {
                    return Reply::Denied {};
                }
                auth.active.remove(&lease.profile);
                self.withdraw(&lease.attachment).await;
                *active = None;
                Reply::Ack {
                    agent_version: Some(env!("CARGO_PKG_VERSION").into()),
                    bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                    compatible: None,
                }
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
        assert_eq!(
            local::installation_status(&socket).await.unwrap(),
            (env!("CARGO_PKG_VERSION").to_string(), 0)
        );
        assert!(!Request::InstallationStatus {}.valid());
        let mut first = local::connect(&socket).await.unwrap();
        let mut second = local::connect(&socket).await.unwrap();
        let profile = Uuid::new_v4();
        let generation = Uuid::new_v4();
        assert!(matches!(
            request(
                &mut first,
                Request::Inventory {
                    generation,
                    tabs: Vec::new(),
                    remote_control_enabled: None,
                    chrome_permissions_ready: None,
                    default_profile: None,
                    domain_allowlist_enabled: None,
                    allowed_domains: None,
                    bridge_protocol_version: None,
                    compatible_nession: None,
                    extension_version: None,
                    supports_extension_reload: None,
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
            remote_control_supported: false,
            remote_control_enabled: false,
            chrome_permissions_ready: false,
            default_profile: false,
            domain_allowlist_enabled: false,
            allowed_domains: Vec::new(),
            bridge_protocol_version: None,
            compatible_nession: None,
            extension_version: None,
            supports_extension_reload: false,
        };
        assert!(matches!(
            request(&mut second, attach(Uuid::new_v4(), "fixture-agent")).await,
            Reply::Denied {}
        ));
        assert!(matches!(
            request(&mut second, attach(profile, "wrong-agent")).await,
            Reply::Denied {}
        ));
        let Reply::Attached {
            generation: old, ..
        } = request(&mut first, attach(profile, "fixture-agent")).await
        else {
            panic!("attachment failed")
        };
        let inventory = Request::Inventory {
            generation: old,
            tabs: vec![SharedTab {
                local_id: Uuid::new_v4(),
                origin: "https://fixture.invalid".into(),
                access: Access::Interactive,
                ownership: TabOwnership::Manual,
            }],
            remote_control_enabled: None,
            chrome_permissions_ready: None,
            default_profile: None,
            domain_allowlist_enabled: None,
            allowed_domains: None,
            bridge_protocol_version: None,
            compatible_nession: None,
            extension_version: None,
            supports_extension_reload: None,
        };
        assert!(matches!(
            request(&mut first, inventory).await,
            Reply::Ack { .. }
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
            ..
        } = request(
            &mut other,
            Request::Attach {
                profile_id: other_profile,
                expected_agent_id: "fixture-agent".into(),
                credential: other_credential,
                remote_control_supported: false,
                remote_control_enabled: false,
                chrome_permissions_ready: false,
                default_profile: false,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: None,
                compatible_nession: None,
                extension_version: None,
                supports_extension_reload: false,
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
                        ownership: TabOwnership::Manual,
                    }],
                    remote_control_enabled: None,
                    chrome_permissions_ready: None,
                    default_profile: None,
                    domain_allowlist_enabled: None,
                    allowed_domains: None,
                    bridge_protocol_version: None,
                    compatible_nession: None,
                    extension_version: None,
                    supports_extension_reload: None,
                },
            )
            .await,
            Reply::Ack { .. }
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
        let Reply::Attached {
            generation: new, ..
        } = request(&mut second, attach(profile, "fixture-agent")).await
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
            Reply::Ack { .. }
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

    #[tokio::test]
    async fn live_endpoint_forwards_typed_commands_over_same_user_socket() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("agent-rpc.sock");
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
        let mut peer = local::connect(&socket).await.unwrap();
        let profile = Uuid::new_v4();
        let nonce = local::approve(&socket).await.unwrap();
        let Reply::Paired { credential } = request(
            &mut peer,
            Request::Pair {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                nonce,
                alias: "Bridge Browser".into(),
            },
        )
        .await
        else {
            panic!("pairing failed")
        };
        let Reply::Attached { generation, .. } = request(
            &mut peer,
            Request::Attach {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                credential,
                remote_control_supported: false,
                remote_control_enabled: false,
                chrome_permissions_ready: false,
                default_profile: false,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: None,
                compatible_nession: None,
                extension_version: None,
                supports_extension_reload: false,
            },
        )
        .await
        else {
            panic!("attach failed")
        };
        let local_tab = Uuid::new_v4();
        assert!(matches!(
            request(
                &mut peer,
                Request::Inventory {
                    generation,
                    tabs: vec![SharedTab {
                        local_id: local_tab,
                        origin: "https://bridge.example".into(),
                        access: Access::Interactive,
                        ownership: TabOwnership::Manual,
                    }],
                    remote_control_enabled: None,
                    chrome_permissions_ready: None,
                    default_profile: None,
                    domain_allowlist_enabled: None,
                    allowed_domains: None,
                    bridge_protocol_version: None,
                    compatible_nession: None,
                    extension_version: None,
                    supports_extension_reload: None,
                },
            )
            .await,
            Reply::Ack { .. }
        ));
        let inst = manager.list().await.pop().unwrap();
        let chrome_id = inst.chrome_id;
        let instance_id = inst.instance_id.unwrap();
        let tab_id = inst.shared_tabs[0].handle.tab_id.clone();

        // Spawn simulated extension responder handling Reply::Command -> Request::CommandReply
        let peer_task = tokio::spawn(async move {
            let incoming: Reply = timeout(local::DEADLINE, local::read_async(&mut peer))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Reply::Command {
                call_id,
                generation: cmd_gen,
                command,
            } = incoming
            else {
                panic!("expected Reply::Command");
            };
            assert_eq!(cmd_gen, generation);
            assert!(
                matches!(command, ExternalTabCommand::TabActivate { local_id } if local_id == local_tab)
            );
            let reply_frame = Request::CommandReply {
                call_id,
                generation,
                reply: ExternalTabReply::TabActivated {
                    url: "https://bridge.example/home".into(),
                    origin: "https://bridge.example".into(),
                    title: "Bridge Home".into(),
                },
            };
            peer.write_all(&local::frame_request(&reply_frame).unwrap())
                .await
                .unwrap();
            peer
        });

        let activated = manager
            .tab_activate(&chrome_id, &instance_id, &tab_id)
            .await
            .unwrap();
        assert_eq!(activated.title, "Bridge Home");
        assert_eq!(activated.origin, "https://bridge.example");
        let _peer = peer_task.await.unwrap();
        endpoint.shutdown().await;
    }

    #[tokio::test]
    async fn live_endpoint_syncs_domain_allowlist_and_rejects_invalid_entries_5767() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("agent-allowlist.sock");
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
        let mut peer = local::connect(&socket).await.unwrap();
        let profile = Uuid::new_v4();
        let nonce = local::approve(&socket).await.unwrap();
        let Reply::Paired { credential } = request(
            &mut peer,
            Request::Pair {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                nonce,
                alias: "Allowlist Browser".into(),
            },
        )
        .await
        else {
            panic!("pairing failed")
        };

        // Invalid domain entry on Attach fails closed (connection dropped / invalid request).
        let bad_attach = Request::Attach {
            profile_id: profile,
            expected_agent_id: "fixture-agent".into(),
            credential: credential.clone(),
            remote_control_supported: true,
            remote_control_enabled: true,
            chrome_permissions_ready: true,
            default_profile: false,
            domain_allowlist_enabled: true,
            allowed_domains: vec!["https://*.bad.example".into()],
            bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
            compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
            extension_version: Some(env!("CARGO_PKG_VERSION").into()),
            supports_extension_reload: false,
        };
        assert!(!bad_attach.valid());

        let Reply::Attached {
            generation,
            compatible,
            ..
        } = request(
            &mut peer,
            Request::Attach {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                credential,
                remote_control_supported: true,
                remote_control_enabled: true,
                chrome_permissions_ready: true,
                default_profile: true,
                domain_allowlist_enabled: true,
                allowed_domains: vec!["GitHub.COM".into(), "https://docs.example/guide".into()],
                bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
                extension_version: Some(env!("CARGO_PKG_VERSION").into()),
                supports_extension_reload: false,
            },
        )
        .await
        else {
            panic!("attach failed")
        };
        assert_eq!(compatible, Some(true));

        let inst = manager.list().await.pop().unwrap();
        let rc = inst.remote_control.expect("remote_control present");
        assert_eq!(
            rc.readiness,
            nession_chrome::model::ChromeRemoteReadiness::Ready
        );
        assert!(rc.domain_allowlist_enabled);
        assert_eq!(rc.allowed_domains, vec!["github.com", "docs.example"]);

        assert!(matches!(
            request(
                &mut peer,
                Request::Inventory {
                    generation,
                    tabs: Vec::new(),
                    remote_control_enabled: Some(true),
                    chrome_permissions_ready: Some(true),
                    default_profile: Some(false),
                    domain_allowlist_enabled: Some(false),
                    allowed_domains: Some(vec!["example.org".into()]),
                    bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                    compatible_nession: Some(env!("CARGO_PKG_VERSION").into()),
                    extension_version: Some(env!("CARGO_PKG_VERSION").into()),
                    supports_extension_reload: None,
                },
            )
            .await,
            Reply::Ack {
                compatible: Some(true),
                ..
            }
        ));
        let (status, _) = manager
            .auth_status(&inst.chrome_id, Some(&generation.to_string()))
            .await
            .unwrap();
        assert_eq!(
            status.readiness,
            nession_chrome::model::ChromeRemoteReadiness::Ready
        );
        assert!(!status.default_profile);
        assert!(!status.domain_allowlist_enabled);
        assert_eq!(status.allowed_domains, vec!["example.org"]);
        endpoint.shutdown().await;
    }

    #[tokio::test]
    async fn incompatible_extension_handshake_never_projects_ready_5818() {
        use nession_chrome::model::ChromeRemoteReadiness;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("agent-compat.sock");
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
        let mut peer = local::connect(&socket).await.unwrap();
        let profile = Uuid::new_v4();
        let nonce = local::approve(&socket).await.unwrap();

        let Reply::Status {
            agent_version,
            bridge_protocol_version,
            ..
        } = request(&mut peer, Request::Status {}).await
        else {
            panic!("status failed")
        };
        assert_eq!(agent_version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(bridge_protocol_version, Some(BRIDGE_PROTOCOL_VERSION));

        let Reply::Paired { credential } = request(
            &mut peer,
            Request::Pair {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                nonce,
                alias: "Legacy Browser".into(),
            },
        )
        .await
        else {
            panic!("pairing failed")
        };

        // Simulate v1.8.0 extension omitting bridge_protocol_version and compatible_nession.
        let Reply::Attached {
            generation,
            compatible,
            bridge_protocol_version,
            agent_version,
        } = request(
            &mut peer,
            Request::Attach {
                profile_id: profile,
                expected_agent_id: "fixture-agent".into(),
                credential: credential.clone(),
                remote_control_supported: true,
                remote_control_enabled: true,
                chrome_permissions_ready: true,
                default_profile: true,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: None,
                compatible_nession: None,
                extension_version: None,
                supports_extension_reload: false,
            },
        )
        .await
        else {
            panic!("legacy attach failed")
        };
        assert_eq!(compatible, Some(false));
        assert_eq!(bridge_protocol_version, Some(BRIDGE_PROTOCOL_VERSION));
        assert_eq!(agent_version.as_deref(), Some(env!("CARGO_PKG_VERSION")));

        let inst = manager.list().await.pop().unwrap();
        let rc = inst.remote_control.expect("remote_control present");
        assert_eq!(rc.readiness, ChromeRemoteReadiness::UpgradeRequired);
        let (status, _) = manager
            .auth_status(&inst.chrome_id, Some(&generation.to_string()))
            .await
            .unwrap();
        assert_eq!(status.readiness, ChromeRemoteReadiness::UpgradeRequired);
        assert_eq!(
            status.expected_bridge_protocol_version,
            Some(BRIDGE_PROTOCOL_VERSION)
        );
        let err = manager
            .tab_open(
                &inst.chrome_id,
                &generation.to_string(),
                "https://github.com/BestNathan/nession",
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ChromeOutcomeCode::Unsupported);
        assert_eq!(err.message, "chrome_extension_upgrade_required");

        // Explicit version mismatch on Inventory stays UpgradeRequired.
        let Reply::Ack { compatible, .. } = request(
            &mut peer,
            Request::Inventory {
                generation,
                tabs: Vec::new(),
                remote_control_enabled: Some(true),
                chrome_permissions_ready: Some(true),
                default_profile: Some(true),
                domain_allowlist_enabled: Some(false),
                allowed_domains: Some(Vec::new()),
                bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some("1.8.0".into()),
                extension_version: Some("1.8.0".into()),
                supports_extension_reload: None,
            },
        )
        .await
        else {
            panic!("inventory failed")
        };
        assert_eq!(compatible, Some(false));
        let (status, _) = manager
            .auth_status(&inst.chrome_id, Some(&generation.to_string()))
            .await
            .unwrap();
        assert_eq!(status.readiness, ChromeRemoteReadiness::UpgradeRequired);
        assert_eq!(status.compatible_nession.as_deref(), Some("1.8.0"));
        endpoint.shutdown().await;
    }

    #[tokio::test]
    async fn reload_extensions_enforces_admin_boundary_capability_negotiation_and_upgrade_required_5872(
    ) {
        use nession_chrome::model::ChromeRemoteReadiness;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("agent-reload.sock");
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
        let release_id = crate::installation::identity(false).unwrap().id;
        let version = env!("CARGO_PKG_VERSION").to_string();

        // Unknown extension ID is rejected even from a direct unattached CLI connection.
        assert!(local::reload_extensions(
            &socket,
            Uuid::new_v4(),
            version.clone(),
            None,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        )
        .await
        .is_err());

        async fn pair_and_attach(
            socket: &Path,
            alias: &str,
            compatible_nession: Option<String>,
            extension_version: Option<String>,
            bridge_protocol_version: Option<u32>,
            supports_extension_reload: bool,
        ) -> (UnixStream, Uuid, String, Uuid, Option<bool>) {
            let mut stream = local::connect(socket).await.unwrap();
            let profile_id = Uuid::new_v4();
            let nonce = local::approve(socket).await.unwrap();
            let Reply::Paired { credential } = request(
                &mut stream,
                Request::Pair {
                    profile_id,
                    expected_agent_id: "fixture-agent".into(),
                    nonce,
                    alias: alias.into(),
                },
            )
            .await
            else {
                panic!("pair failed for {alias}");
            };
            let Reply::Attached {
                generation,
                compatible,
                ..
            } = request(
                &mut stream,
                Request::Attach {
                    profile_id,
                    expected_agent_id: "fixture-agent".into(),
                    credential: credential.clone(),
                    remote_control_supported: true,
                    remote_control_enabled: true,
                    chrome_permissions_ready: true,
                    default_profile: false,
                    domain_allowlist_enabled: false,
                    allowed_domains: Vec::new(),
                    bridge_protocol_version,
                    compatible_nession,
                    extension_version,
                    supports_extension_reload,
                },
            )
            .await
            else {
                panic!("attach failed for {alias}");
            };
            (stream, profile_id, credential, generation, compatible)
        }

        // 1. Legacy profile (<= v1.10.0) omits supports_extension_reload.
        let (mut legacy_stream, legacy_profile, _, legacy_gen, _) = pair_and_attach(
            &socket,
            "Legacy",
            Some(version.clone()),
            Some(version.clone()),
            Some(BRIDGE_PROTOCOL_VERSION),
            false,
        )
        .await;

        // 2. Compatible modern profile.
        let (mut modern_stream, modern_profile, _, modern_gen, modern_compat) = pair_and_attach(
            &socket,
            "Modern",
            Some(version.clone()),
            Some(version.clone()),
            Some(BRIDGE_PROTOCOL_VERSION),
            true,
        )
        .await;
        assert_eq!(modern_compat, Some(true));

        // 3. Upgrade-required modern profile (still eligible for ReloadExtension).
        let (mut stale_stream, stale_profile, stale_cred, stale_gen, stale_compat) =
            pair_and_attach(
                &socket,
                "Stale Modern",
                Some("1.9.0".into()),
                Some("1.9.0".into()),
                Some(BRIDGE_PROTOCOL_VERSION),
                true,
            )
            .await;
        assert_eq!(stale_compat, Some(false));

        // Attached connection sending ReloadExtensions is denied and disconnected.
        let (mut rogue_stream, _, _, _, _) = pair_and_attach(
            &socket,
            "Rogue",
            Some(version.clone()),
            Some(version.clone()),
            Some(BRIDGE_PROTOCOL_VERSION),
            false,
        )
        .await;
        let denied = request(
            &mut rogue_stream,
            Request::ReloadExtensions {
                request_id: Uuid::new_v4(),
                target_version: version.clone(),
                target_commit: None,
                expected_extension_id: release_id.clone(),
            },
        )
        .await;
        assert!(matches!(denied, Reply::Denied {}));
        assert!(local::read_async::<Reply>(&mut rogue_stream)
            .await
            .unwrap()
            .is_none());
        drop(rogue_stream);
        // Wait briefly for the disconnected rogue profile to be removed.
        for _ in 0..20 {
            if local::installation_details(&socket)
                .await
                .unwrap()
                .connected_profiles
                == 3
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let before = local::installation_details(&socket).await.unwrap();
        assert_eq!(before.connected_profiles, 3);
        assert!(before
            .profiles
            .iter()
            .any(|p| p.profile_id == legacy_profile && !p.supports_extension_reload));
        assert!(before
            .profiles
            .iter()
            .any(|p| p.profile_id == modern_profile
                && p.supports_extension_reload
                && p.compatible));
        assert!(before.profiles.iter().any(|p| p.profile_id == stale_profile
            && p.supports_extension_reload
            && !p.compatible));

        let req_id = Uuid::new_v4();
        let target_commit = "c".repeat(40);
        let summary = local::reload_extensions(
            &socket,
            req_id,
            version.clone(),
            Some(target_commit.clone()),
            release_id.clone(),
        )
        .await
        .unwrap();
        assert_eq!(summary.connected_profiles, 3);
        assert_eq!(summary.notified_profiles, 2);
        assert_eq!(summary.unsupported_profiles, 1);

        // Both reload-capable profiles (including upgrade_required) receive the push frame.
        for stream in [&mut modern_stream, &mut stale_stream] {
            let incoming: Reply = timeout(local::DEADLINE, local::read_async(stream))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match incoming {
                Reply::ReloadExtension {
                    request_id,
                    target_version,
                    target_commit: commit,
                    expected_extension_id,
                } => {
                    assert_eq!(request_id, req_id);
                    assert_eq!(target_version, version);
                    assert_eq!(commit.as_deref(), Some(target_commit.as_str()));
                    assert_eq!(expected_extension_id, release_id);
                }
                _ => panic!("expected Reply::ReloadExtension"),
            }
        }

        // Legacy profile receives NO push frame and continues exchanging Inventory -> Ack.
        assert!(matches!(
            request(
                &mut legacy_stream,
                Request::Inventory {
                    generation: legacy_gen,
                    tabs: Vec::new(),
                    remote_control_enabled: None,
                    chrome_permissions_ready: None,
                    default_profile: None,
                    domain_allowlist_enabled: None,
                    allowed_domains: None,
                    bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                    compatible_nession: Some(version.clone()),
                    extension_version: Some(version.clone()),
                    supports_extension_reload: None,
                },
            )
            .await,
            Reply::Ack { .. }
        ));

        // Simulate stale modern profile reconnecting after hot-reload with compatible version.
        drop(stale_stream);
        let mut reconnected = local::connect(&socket).await.unwrap();
        let Reply::Attached {
            generation: new_stale_gen,
            compatible: new_stale_compat,
            ..
        } = request(
            &mut reconnected,
            Request::Attach {
                profile_id: stale_profile,
                expected_agent_id: "fixture-agent".into(),
                credential: stale_cred,
                remote_control_supported: true,
                remote_control_enabled: true,
                chrome_permissions_ready: true,
                default_profile: false,
                domain_allowlist_enabled: false,
                allowed_domains: Vec::new(),
                bridge_protocol_version: Some(BRIDGE_PROTOCOL_VERSION),
                compatible_nession: Some(version.clone()),
                extension_version: Some(version.clone()),
                supports_extension_reload: true,
            },
        )
        .await
        else {
            panic!("reconnected attach failed");
        };
        assert_ne!(new_stale_gen, stale_gen);
        assert_eq!(new_stale_compat, Some(true));

        let after = local::installation_details(&socket).await.unwrap();
        assert!(after.profiles.iter().any(|p| p.profile_id == stale_profile
            && p.instance_id == new_stale_gen
            && p.extension_version.as_deref() == Some(version.as_str())
            && p.compatible));
        let inst = manager
            .list()
            .await
            .into_iter()
            .find(|i| i.instance_id == Some(new_stale_gen.to_string()))
            .unwrap();
        assert_eq!(
            inst.remote_control.unwrap().readiness,
            ChromeRemoteReadiness::Ready
        );
        let _ = modern_gen;
        endpoint.shutdown().await;
    }
}
