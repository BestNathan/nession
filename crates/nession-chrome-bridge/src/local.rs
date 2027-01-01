use nession_chrome::adapter::{ExternalTabCommand, ExternalTabReply};
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;

pub(crate) const FRAME_LIMIT: usize = 16 * 1024;
pub(crate) const COMMAND_REPLY_FRAME_LIMIT: usize = 6 * 1024 * 1024;
const TAB_LIMIT: usize = 32;
pub(crate) const DEADLINE: Duration = Duration::from_secs(4);

// Private adapter transport. These identifiers do not address Protocol Kernel
// resources. The registry integration maps a connection and its local tab keys
// to its own opaque Chrome, instance and tab identities.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Approve {},
    InstallationStatus {},
    ReloadExtensions {
        request_id: Uuid,
        target_version: String,
        #[serde(default)]
        target_commit: Option<String>,
        expected_extension_id: String,
    },
    Status {},
    Pair {
        profile_id: Uuid,
        expected_agent_id: String,
        nonce: String,
        alias: String,
    },
    Attach {
        profile_id: Uuid,
        expected_agent_id: String,
        credential: String,
        #[serde(default)]
        remote_control_supported: bool,
        #[serde(default)]
        remote_control_enabled: bool,
        #[serde(default)]
        chrome_permissions_ready: bool,
        #[serde(default)]
        default_profile: bool,
        #[serde(default)]
        domain_allowlist_enabled: bool,
        #[serde(default)]
        allowed_domains: Vec<String>,
        #[serde(default)]
        bridge_protocol_version: Option<u32>,
        #[serde(default)]
        compatible_nession: Option<String>,
        #[serde(default)]
        extension_version: Option<String>,
        #[serde(default)]
        supports_extension_reload: bool,
    },
    Inventory {
        generation: Uuid,
        tabs: Vec<SharedTab>,
        #[serde(default)]
        remote_control_enabled: Option<bool>,
        #[serde(default)]
        chrome_permissions_ready: Option<bool>,
        #[serde(default)]
        default_profile: Option<bool>,
        #[serde(default)]
        domain_allowlist_enabled: Option<bool>,
        #[serde(default)]
        allowed_domains: Option<Vec<String>>,
        #[serde(default)]
        bridge_protocol_version: Option<u32>,
        #[serde(default)]
        compatible_nession: Option<String>,
        #[serde(default)]
        extension_version: Option<String>,
        #[serde(default)]
        supports_extension_reload: Option<bool>,
    },
    Unpair {
        generation: Uuid,
    },
    CommandReply {
        call_id: Uuid,
        generation: Uuid,
        reply: ExternalTabReply,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedTab {
    pub local_id: Uuid,
    pub origin: String,
    pub access: Access,
    #[serde(default)]
    pub ownership: TabOwnership,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TabOwnership {
    #[default]
    Manual,
    Owned,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Access {
    ReadOnly,
    Interactive,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectedProfile {
    pub profile_id: Uuid,
    pub instance_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_version: Option<String>,
    #[serde(default)]
    pub supports_extension_reload: bool,
    #[serde(default)]
    pub compatible: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    InstallationStatus {
        version: String,
        connected_profiles: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        profiles: Vec<ConnectedProfile>,
    },
    ReloadDispatched {
        notified_profiles: usize,
        unsupported_profiles: usize,
        connected_profiles: usize,
    },
    ReloadExtension {
        request_id: Uuid,
        target_version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_commit: Option<String>,
        expected_extension_id: String,
    },
    Approval {
        nonce: String,
    },
    Status {
        agent_id: String,
        agent_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridge_protocol_version: Option<u32>,
    },
    Paired {
        credential: String,
    },
    Attached {
        generation: Uuid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridge_protocol_version: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compatible: Option<bool>,
    },
    Ack {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bridge_protocol_version: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compatible: Option<bool>,
    },
    Denied {},
    Command {
        call_id: Uuid,
        generation: Uuid,
        command: ExternalTabCommand,
    },
}

pub(crate) fn rejected() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn label(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn secret(value: &str) -> bool {
    (22..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn permitted_origin(value: &str) -> bool {
    value.len() <= 256
        && Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https") && url.origin().ascii_serialization() == value
        })
}

impl Request {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Status {} => true,
            Self::Approve {} | Self::InstallationStatus {} | Self::ReloadExtensions { .. } => false,
            Self::Pair {
                profile_id,
                expected_agent_id,
                nonce,
                alias,
            } => {
                !profile_id.is_nil()
                    && label(expected_agent_id, 128)
                    && secret(nonce)
                    && label(alias, 64)
            }
            Self::Attach {
                profile_id,
                expected_agent_id,
                credential,
                allowed_domains,
                compatible_nession,
                extension_version,
                ..
            } => {
                !profile_id.is_nil()
                    && label(expected_agent_id, 128)
                    && secret(credential)
                    && nession_chrome::auth::normalize_allowed_domains(allowed_domains).is_ok()
                    && compatible_nession.as_deref().is_none_or(|v| label(v, 64))
                    && extension_version.as_deref().is_none_or(|v| label(v, 64))
            }
            Self::Inventory {
                generation,
                tabs,
                allowed_domains,
                compatible_nession,
                extension_version,
                ..
            } => {
                let mut seen = HashSet::new();
                let domains_ok = allowed_domains
                    .as_deref()
                    .is_none_or(|d| nession_chrome::auth::normalize_allowed_domains(d).is_ok());
                !generation.is_nil()
                    && domains_ok
                    && compatible_nession.as_deref().is_none_or(|v| label(v, 64))
                    && extension_version.as_deref().is_none_or(|v| label(v, 64))
                    && tabs.len() <= TAB_LIMIT
                    && tabs.iter().all(|tab| {
                        !tab.local_id.is_nil()
                            && seen.insert(tab.local_id)
                            && permitted_origin(&tab.origin)
                    })
            }
            Self::Unpair { generation } => !generation.is_nil(),
            Self::CommandReply {
                call_id,
                generation,
                ..
            } => !call_id.is_nil() && !generation.is_nil(),
        }
    }

    pub(crate) fn valid_admin(&self) -> bool {
        match self {
            Self::Approve {} | Self::InstallationStatus {} => true,
            Self::ReloadExtensions {
                request_id,
                target_version,
                target_commit,
                expected_extension_id,
            } => {
                !request_id.is_nil()
                    && label(target_version, 64)
                    && target_commit.as_deref().is_none_or(|c| label(c, 64))
                    && valid_extension_id(expected_extension_id)
            }
            _ => false,
        }
    }

    fn accepts(&self, reply: &Reply) -> bool {
        match (self, reply) {
            (_, Reply::Denied {}) => true,
            (Self::InstallationStatus {}, Reply::InstallationStatus { version, .. }) => {
                label(version, 64)
            }
            (Self::ReloadExtensions { .. }, Reply::ReloadDispatched { .. }) => true,
            (Self::Approve {}, Reply::Approval { nonce }) => secret(nonce),
            (
                Self::Status {},
                Reply::Status {
                    agent_id,
                    agent_name,
                    ..
                },
            ) => label(agent_id, 128) && label(agent_name, 128),
            (Self::Pair { .. }, Reply::Paired { credential }) => secret(credential),
            (Self::Attach { .. }, Reply::Attached { generation, .. }) => !generation.is_nil(),
            (Self::Inventory { .. } | Self::Unpair { .. }, Reply::Ack { .. }) => true,
            _ => false,
        }
    }
}

fn frame_len_limit(header: [u8; 4], limit: usize) -> io::Result<usize> {
    let size = u32::from_ne_bytes(header) as usize;
    if (1..=limit).contains(&size) {
        return Ok(size);
    }
    Err(rejected())
}

fn read_request(mut input: impl Read) -> io::Result<Option<Request>> {
    let mut header = [0; 4];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let size = frame_len_limit(header, COMMAND_REPLY_FRAME_LIMIT)?;
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    let request: Request = serde_json::from_slice(&bytes).map_err(|_| rejected())?;
    if !matches!(request, Request::CommandReply { .. }) && size > FRAME_LIMIT {
        return Err(rejected());
    }
    if !request.valid() {
        return Err(rejected());
    }
    Ok(Some(request))
}

pub(crate) fn frame_with_limit(value: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| rejected())?;
    let header = u32::try_from(bytes.len())
        .map_err(|_| rejected())?
        .to_ne_bytes();
    frame_len_limit(header, limit)?;
    let mut framed = Vec::with_capacity(4 + bytes.len());
    framed.extend_from_slice(&header);
    framed.extend_from_slice(&bytes);
    Ok(framed)
}

pub(crate) fn frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    frame_with_limit(value, FRAME_LIMIT)
}

pub(crate) fn frame_request(request: &Request) -> io::Result<Vec<u8>> {
    let limit = if matches!(request, Request::CommandReply { .. }) {
        COMMAND_REPLY_FRAME_LIMIT
    } else {
        FRAME_LIMIT
    };
    frame_with_limit(request, limit)
}

pub(crate) async fn read_async_reader<T: serde::de::DeserializeOwned, R: AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<Option<T>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let mut bytes = vec![0; frame_len_limit(header, limit)?];
    reader.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| rejected())
}

pub(crate) async fn read_async_request<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<Request>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let size = frame_len_limit(header, COMMAND_REPLY_FRAME_LIMIT)?;
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    let request: Request = serde_json::from_slice(&bytes).map_err(|_| rejected())?;
    if !matches!(request, Request::CommandReply { .. }) && size > FRAME_LIMIT {
        return Err(rejected());
    }
    Ok(Some(request))
}

pub(crate) async fn read_async<T: serde::de::DeserializeOwned>(
    socket: &mut UnixStream,
) -> io::Result<Option<T>> {
    read_async_reader(socket, FRAME_LIMIT).await
}

async fn exchange(socket: &mut UnixStream, request: &Request) -> io::Result<Reply> {
    socket.write_all(&frame(request)?).await?;
    let reply = read_async(socket).await?.ok_or_else(rejected)?;
    if !request.accepts(&reply) {
        return Err(rejected());
    }
    Ok(reply)
}

pub(crate) fn valid_extension_id(extension_id: &str) -> bool {
    extension_id.len() == 32 && extension_id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

fn validate_origin(extension_id: &str, origin: &str) -> io::Result<()> {
    if valid_extension_id(extension_id) && origin == format!("chrome-extension://{extension_id}/") {
        return Ok(());
    }
    Err(rejected())
}

pub(crate) async fn connect(path: &Path) -> io::Result<UnixStream> {
    let uid = Uid::effective().as_raw();
    let parent = path.parent().ok_or_else(rejected)?;
    if !path.is_absolute() || parent.canonicalize()? != parent {
        return Err(rejected());
    }
    let dir = parent.symlink_metadata()?;
    let endpoint = path.symlink_metadata()?;
    if !dir.is_dir()
        || dir.uid() != uid
        || dir.mode() & 0o777 != 0o700
        || !endpoint.file_type().is_socket()
        || endpoint.uid() != uid
        || endpoint.mode() & 0o777 != 0o600
    {
        return Err(rejected());
    }
    let socket = UnixStream::connect(path).await?;
    if socket.peer_cred()?.uid() != uid {
        return Err(rejected());
    }
    Ok(socket)
}

pub fn bridge(args: Vec<std::ffi::OsString>) -> io::Result<()> {
    // The installed launcher pins the socket and extension ID, then appends
    // Chrome's argv. On Linux and macOS Chrome supplies the origin as argv[1]
    // of the launcher. No origin, path, or ID comes from a browser message.
    let [socket, extension_id, origin] = args.as_slice() else {
        return Err(rejected());
    };
    let launcher_extension_id = extension_id.to_str().ok_or_else(rejected)?.to_owned();
    validate_origin(
        &launcher_extension_id,
        origin.to_str().ok_or_else(rejected)?,
    )?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let socket =
        runtime.block_on(async { timeout(DEADLINE, connect(Path::new(socket))).await })??;
    let (stdin_tx, mut stdin_rx) = tokio::sync::mpsc::channel::<io::Result<Request>>(16);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            match read_request(&mut input) {
                Ok(Some(req)) => {
                    if stdin_tx.blocking_send(Ok(req)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    let _ = stdin_tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    #[derive(Clone, Copy)]
    enum PendingControl {
        Unpair,
        Inventory,
        Other,
    }

    runtime.block_on(async move {
        let (mut sock_read, mut sock_write) = socket.into_split();
        let mut output = io::stdout().lock();
        let mut generation = None;
        let mut pending_control: Option<PendingControl> = None;

        loop {
            tokio::select! {
                incoming = stdin_rx.recv() => {
                    let Some(res) = incoming else {
                        break;
                    };
                    let request = res?;
                    let allowed = match &request {
                        Request::Status {} => true,
                        Request::Approve {}
                        | Request::InstallationStatus {}
                        | Request::ReloadExtensions { .. } => false,
                        Request::Pair { .. } | Request::Attach { .. } => generation.is_none(),
                        Request::Inventory {
                            generation: expected,
                            ..
                        }
                        | Request::Unpair {
                            generation: expected,
                        }
                        | Request::CommandReply {
                            generation: expected,
                            ..
                        } => generation == Some(*expected),
                    };
                    if !allowed {
                        if !matches!(request, Request::CommandReply { .. }) {
                            output.write_all(&frame(&Reply::Denied {})?)?;
                            output.flush()?;
                        }
                        continue;
                    }
                    let encoded = frame_request(&request)?;
                    if !matches!(request, Request::CommandReply { .. }) {
                        pending_control = Some(match request {
                            Request::Unpair { .. } => PendingControl::Unpair,
                            Request::Inventory { .. } => PendingControl::Inventory,
                            _ => PendingControl::Other,
                        });
                    }
                    timeout(DEADLINE, sock_write.write_all(&encoded)).await??;
                }
                reply_res = read_async_reader::<Reply, _>(&mut sock_read, FRAME_LIMIT) => {
                    let Some(reply) = reply_res? else {
                        break;
                    };
                    match &reply {
                        Reply::Attached {
                            generation: attached,
                            ..
                        } => {
                            generation = Some(*attached);
                            pending_control = None;
                        }
                        Reply::Command { .. } => {
                            // Reverse command from Agent to extension; does not consume control state.
                        }
                        Reply::ReloadExtension {
                            expected_extension_id,
                            ..
                        } => {
                            // Push control frame from Agent to extension; does not consume control state.
                            if expected_extension_id != &launcher_extension_id {
                                continue;
                            }
                        }
                        Reply::Ack { .. } => {
                            if matches!(pending_control, Some(PendingControl::Unpair)) {
                                generation = None;
                            }
                            pending_control = None;
                        }
                        Reply::Denied {} => {
                            if matches!(
                                pending_control,
                                Some(PendingControl::Unpair | PendingControl::Inventory)
                            ) {
                                generation = None;
                            }
                            pending_control = None;
                        }
                        _ => {
                            pending_control = None;
                        }
                    }
                    output.write_all(&frame(&reply)?)?;
                    output.flush()?;
                }
            }
        }
        Ok(())
    })
}

/// Issue a one-time approval from the operator's local CLI.
pub async fn approve(path: &Path) -> io::Result<String> {
    timeout(DEADLINE, async {
        let mut socket = connect(path).await?;
        match exchange(&mut socket, &Request::Approve {}).await? {
            Reply::Approval { nonce } => Ok(nonce),
            _ => Err(rejected()),
        }
    })
    .await?
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReloadDispatchSummary {
    pub notified_profiles: usize,
    pub unsupported_profiles: usize,
    pub connected_profiles: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallationDetails {
    pub version: String,
    pub connected_profiles: usize,
    pub profiles: Vec<ConnectedProfile>,
}

/// Same-user CLI observation. The native messaging bridge rejects this request.
pub async fn installation_details(path: &Path) -> io::Result<InstallationDetails> {
    timeout(DEADLINE, async {
        let mut socket = connect(path).await?;
        match exchange(&mut socket, &Request::InstallationStatus {}).await? {
            Reply::InstallationStatus {
                version,
                connected_profiles,
                profiles,
            } => Ok(InstallationDetails {
                version,
                connected_profiles,
                profiles,
            }),
            _ => Err(rejected()),
        }
    })
    .await?
}

/// Same-user CLI observation. The native messaging bridge rejects this request.
pub async fn installation_status(path: &Path) -> io::Result<(String, usize)> {
    let details = installation_details(path).await?;
    Ok((details.version, details.connected_profiles))
}

/// Same-user CLI-only hot-reload dispatch. The native messaging bridge rejects this request.
pub async fn reload_extensions(
    path: &Path,
    request_id: Uuid,
    target_version: String,
    target_commit: Option<String>,
    expected_extension_id: String,
) -> io::Result<ReloadDispatchSummary> {
    let request = Request::ReloadExtensions {
        request_id,
        target_version,
        target_commit,
        expected_extension_id,
    };
    if !request.valid_admin() {
        return Err(rejected());
    }
    timeout(DEADLINE, async {
        let mut socket = connect(path).await?;
        match exchange(&mut socket, &request).await? {
            Reply::ReloadDispatched {
                notified_profiles,
                unsupported_profiles,
                connected_profiles,
            } => Ok(ReloadDispatchSummary {
                notified_profiles,
                unsupported_profiles,
                connected_profiles,
            }),
            _ => Err(rejected()),
        }
    })
    .await?
}

pub async fn agent_status(path: &Path) -> io::Result<(String, String)> {
    timeout(DEADLINE, async {
        let mut socket = connect(path).await?;
        match exchange(&mut socket, &Request::Status {}).await? {
            Reply::Status {
                agent_id,
                agent_name,
                ..
            } => Ok((agent_id, agent_name)),
            _ => Err(rejected()),
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_an_exact_extension_id() {
        let id = "abcdefghijklmnopabcdefghijklmnop";
        assert!(validate_origin(id, &format!("chrome-extension://{id}/")).is_ok());
        assert!(validate_origin(id, &format!("chrome-extension://{id}/extra")).is_err());
        assert!(
            validate_origin(id, "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/").is_err()
        );
    }

    #[test]
    fn framing_rejects_bad_lengths_truncation_and_unknown_messages() {
        assert!(read_request(&[][..]).unwrap().is_none());
        assert!(matches!(
            read_request(&frame(&Request::Status {}).unwrap()[..]),
            Ok(Some(Request::Status {}))
        ));
        assert!(read_request(&[1, 0][..]).is_err());
        assert!(read_request(&0_u32.to_ne_bytes()[..]).is_err());
        assert!(read_request(&u32::try_from(FRAME_LIMIT + 1).unwrap().to_ne_bytes()[..]).is_err());
        for json in [
            r#"{"type":"status","extra":true}"#,
            r#"{"type":"eval"}"#,
            "{",
        ] {
            let mut header = u32::try_from(json.len()).unwrap().to_ne_bytes().to_vec();
            header.extend_from_slice(json.as_bytes());
            assert!(read_request(&header[..]).is_err());
        }
    }

    #[tokio::test]
    async fn connects_only_to_a_private_same_user_socket() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let path = root.join("agent.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        let client = connect(&path).await.unwrap();
        let (accepted, _) = listener.accept().await.unwrap();
        assert_eq!(
            accepted.peer_cred().unwrap().uid(),
            Uid::effective().as_raw()
        );
        drop(client);

        fs::set_permissions(&path, Permissions::from_mode(0o660)).unwrap();
        assert!(connect(&path).await.is_err());
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        let link = root.join("link.sock");
        symlink(&path, &link).unwrap();
        assert!(connect(&link).await.is_err());

        fs::set_permissions(&root, Permissions::from_mode(0o750)).unwrap();
        assert!(connect(&path).await.is_err());
    }

    #[test]
    fn inventory_excludes_internal_pages_and_browsing_paths() {
        for origin in [
            "chrome://settings",
            "file:///test",
            "https://fixture.test/private",
            "https://a@fixture.test",
        ] {
            assert!(!permitted_origin(origin));
        }
        assert!(permitted_origin("http://127.0.0.1:8080"));
        assert!(permitted_origin("https://fixture.test"));
    }

    #[test]
    fn reload_extensions_request_is_admin_only_and_validates_payload() {
        let id = "ipgmafgobhcfaklcloongomjaclabfcd";
        let valid_req = Request::ReloadExtensions {
            request_id: Uuid::new_v4(),
            target_version: "1.10.0".into(),
            target_commit: Some("a".repeat(40)),
            expected_extension_id: id.into(),
        };
        assert!(!valid_req.valid());
        assert!(valid_req.valid_admin());
        assert!(read_request(&frame(&valid_req).unwrap()[..]).is_err());

        for invalid in [
            Request::ReloadExtensions {
                request_id: Uuid::nil(),
                target_version: "1.10.0".into(),
                target_commit: None,
                expected_extension_id: id.into(),
            },
            Request::ReloadExtensions {
                request_id: Uuid::new_v4(),
                target_version: "".into(),
                target_commit: None,
                expected_extension_id: id.into(),
            },
            Request::ReloadExtensions {
                request_id: Uuid::new_v4(),
                target_version: "1.10.0".into(),
                target_commit: Some("bad\ncommit".into()),
                expected_extension_id: id.into(),
            },
            Request::ReloadExtensions {
                request_id: Uuid::new_v4(),
                target_version: "1.10.0".into(),
                target_commit: None,
                expected_extension_id: "invalid-id".into(),
            },
            Request::ReloadExtensions {
                request_id: Uuid::new_v4(),
                target_version: "1.10.0".into(),
                target_commit: None,
                expected_extension_id: "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".into(),
            },
        ] {
            assert!(!invalid.valid());
            assert!(!invalid.valid_admin());
        }

        // Legacy Attach JSON omitting supports_extension_reload defaults to false.
        let legacy_json = serde_json::json!({
            "type": "attach",
            "profile_id": Uuid::new_v4(),
            "expected_agent_id": "agent-1",
            "credential": "a".repeat(32)
        });
        let legacy_req: Request = serde_json::from_value(legacy_json).unwrap();
        assert!(matches!(
            legacy_req,
            Request::Attach {
                supports_extension_reload: false,
                ..
            }
        ));

        let modern_json = serde_json::json!({
            "type": "attach",
            "profile_id": Uuid::new_v4(),
            "expected_agent_id": "agent-1",
            "credential": "a".repeat(32),
            "supports_extension_reload": true
        });
        let modern_req: Request = serde_json::from_value(modern_json).unwrap();
        assert!(matches!(
            modern_req,
            Request::Attach {
                supports_extension_reload: true,
                ..
            }
        ));

        let reload_frame = frame(&Reply::ReloadExtension {
            request_id: Uuid::new_v4(),
            target_version: "1.10.0".into(),
            target_commit: Some("b".repeat(40)),
            expected_extension_id: id.into(),
        })
        .unwrap();
        assert!(reload_frame.len() > 4);
        assert!(valid_req.accepts(&Reply::ReloadDispatched {
            notified_profiles: 1,
            unsupported_profiles: 0,
            connected_profiles: 1,
        }));
    }
}
