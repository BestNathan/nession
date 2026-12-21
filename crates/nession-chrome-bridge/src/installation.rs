//! User-level, origin-pinned Chrome Native Messaging registration.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const OWNER: &str = "Nession Chrome Native Messaging";
const SCRIPT_OWNER: &str = "# Nession Chrome Native Messaging launcher";
const MAX_FILE: u64 = 16 * 1024;

#[derive(Clone, Deserialize)]
pub struct Identity {
    pub host: String,
    pub id: String,
    public_key: String,
}

impl Identity {
    /// Public manifest key that gives this channel its stable Chrome extension ID.
    pub fn public_key(&self) -> &str {
        &self.public_key
    }
}

#[derive(Deserialize)]
struct Channels {
    release: Identity,
    development: Identity,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    description: String,
    path: PathBuf,
    #[serde(rename = "type")]
    transport: String,
    allowed_origins: [String; 1],
}

#[derive(Deserialize)]
struct Bundle {
    manifest_version: u32,
    version: String,
    key: String,
}

pub struct Installed {
    pub manifest: PathBuf,
    pub extension_id: String,
    pub version: String,
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

pub fn identity(development: bool) -> io::Result<Identity> {
    let channels: Channels =
        serde_json::from_str(include_str!("../assets/identities.json")).map_err(|_| invalid())?;
    Ok(if development {
        channels.development
    } else {
        channels.release
    })
}

pub fn host_directory(profile_root: Option<&Path>) -> io::Result<PathBuf> {
    if let Some(path) = profile_root {
        return path
            .is_absolute()
            .then(|| path.join("NativeMessagingHosts"))
            .ok_or_else(invalid);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(invalid)?;
    #[cfg(target_os = "macos")]
    let chrome = home.join("Library/Application Support/Google/Chrome");
    #[cfg(target_os = "linux")]
    let chrome = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("google-chrome");
    Ok(chrome.join("NativeMessagingHosts"))
}

fn read_owned(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file()
        || metadata.uid() != Uid::effective().as_raw()
        || metadata.mode() & 0o022 != 0
        || metadata.len() > MAX_FILE
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(invalid());
    }
    Ok(bytes)
}

fn origin(identity: &Identity) -> String {
    format!("chrome-extension://{}/", identity.id)
}

fn manifest_path(root: &Path, identity: &Identity) -> PathBuf {
    root.join(format!("{}.json", identity.host))
}

fn inspect(root: &Path, identity: &Identity) -> io::Result<Option<Manifest>> {
    let bytes = match read_owned(&manifest_path(root, identity)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let name = manifest
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    let prefix = format!("{}-", identity.host);
    let digest = name
        .strip_prefix(&prefix)
        .and_then(|name| name.strip_suffix(".sh"))
        .ok_or_else(invalid)?;
    if !manifest.description.starts_with(&format!("{OWNER} "))
        || manifest.name != identity.host
        || manifest.allowed_origins != [origin(identity)]
        || manifest.transport != "stdio"
        || manifest.path.parent() != Some(root)
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid());
    }
    let launcher = read_owned(&manifest.path)?;
    let observed = format!("{:x}", Sha256::digest(&launcher));
    if digest != observed
        || !launcher.starts_with(format!("#!/bin/sh\n{SCRIPT_OWNER}\n").as_bytes())
    {
        return Err(invalid());
    }
    Ok(Some(manifest))
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|value| !value.chars().any(char::is_control))
        .ok_or_else(invalid)
}

fn publish(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = path.parent().ok_or_else(invalid)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    File::open(dir)?.sync_all()
}

fn checked_directory(root: &Path) -> io::Result<PathBuf> {
    let path = root.canonicalize()?;
    let metadata = root.symlink_metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != Uid::effective().as_raw()
        || metadata.mode() & 0o022 != 0
    {
        return Err(invalid());
    }
    Ok(path)
}

fn lock(root: &Path, identity: &Identity) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(root.join(format!(".{}.lock", identity.host)))?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != Uid::effective().as_raw()
        || metadata.mode() & 0o777 != 0o600
    {
        return Err(invalid());
    }
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}

pub fn bundle_version(extension: &Path, identity: &Identity) -> io::Result<String> {
    let bundle: Bundle = serde_json::from_slice(&read_owned(&extension.join("manifest.json"))?)
        .map_err(|_| invalid())?;
    if bundle.manifest_version != 3
        || bundle.key != identity.public_key
        || bundle.version.len() > 24
        || bundle.version.split('.').count() > 4
        || bundle
            .version
            .split('.')
            .any(|part| part.is_empty() || part.parse::<u16>().is_err())
    {
        return Err(invalid());
    }
    Ok(bundle.version)
}

pub fn install(
    root: &Path,
    socket: &Path,
    binary: &Path,
    extension: &Path,
    identity: &Identity,
) -> io::Result<Installed> {
    let version = bundle_version(extension, identity)?;
    if !socket.is_absolute() {
        return Err(invalid());
    }
    let executable = binary.canonicalize()?;
    let mode = executable.metadata()?;
    if !mode.is_file() || mode.mode() & 0o111 == 0 || mode.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    fs::create_dir_all(root)?;
    let root = checked_directory(root)?;
    let _lock = lock(&root, identity)?;
    let current = inspect(&root, identity)?;
    let launcher = format!(
        "#!/bin/sh\n{SCRIPT_OWNER}\nexec {} __chrome-native {} {} \"$@\"\n",
        quote(text(&executable)?),
        quote(text(socket)?),
        quote(&identity.id)
    );
    let hash = Sha256::digest(launcher.as_bytes());
    let path = root.join(format!("{}-{hash:x}.sh", identity.host));
    match read_owned(&path) {
        Ok(old) if old == launcher.as_bytes() => {}
        Ok(_) => return Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            publish(&path, launcher.as_bytes(), 0o700)?
        }
        Err(error) => return Err(error),
    }
    let manifest = Manifest {
        name: identity.host.clone(),
        description: format!("{OWNER} {version}"),
        path,
        transport: "stdio".into(),
        allowed_origins: [origin(identity)],
    };
    let registration = manifest_path(&root, identity);
    publish(
        &registration,
        &serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?,
        0o600,
    )?;
    let installed = inspect(&root, identity)?.ok_or_else(invalid)?;
    if let Some(previous) = current.filter(|previous| previous.path != installed.path) {
        fs::remove_file(previous.path)?;
    }
    Ok(Installed {
        manifest: registration,
        extension_id: identity.id.clone(),
        version,
    })
}

pub fn status(root: &Path, identity: &Identity) -> io::Result<Option<Installed>> {
    let root = match checked_directory(root) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(inspect(&root, identity)?.map(|m| Installed {
        manifest: manifest_path(&root, identity),
        extension_id: identity.id.clone(),
        version: m
            .description
            .strip_prefix(OWNER)
            .unwrap_or_default()
            .trim()
            .into(),
    }))
}

pub fn uninstall(root: &Path, identity: &Identity) -> io::Result<bool> {
    let root = match checked_directory(root) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let _lock = lock(&root, identity)?;
    let Some(current) = inspect(&root, identity)? else {
        return Ok(false);
    };
    fs::remove_file(manifest_path(&root, identity))?;
    fs::remove_file(current.path)?;
    File::open(root)?.sync_all()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn release_and_development_registrations_are_distinct_and_owned() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let host = root.join("NativeMessagingHosts");
        let extension = root.join("extension");
        fs::create_dir(&extension).unwrap();
        let release = identity(false).unwrap();
        let development = identity(true).unwrap();
        assert_ne!(release.id, development.id);
        assert_ne!(release.host, development.host);
        let bundle = extension.join("manifest.json");
        fs::write(
            &bundle,
            json!({ "manifest_version": 3, "version": "0.1.0", "key": release.public_key })
                .to_string(),
        )
        .unwrap();
        let bin = root.join("fixture-cli");
        fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&bin, Permissions::from_mode(0o700)).unwrap();
        let socket = root.join("chrome.sock");
        let first = install(&host, &socket, &bin, &extension, &release).unwrap();
        let repeated = install(&host, &socket, &bin, &extension, &release).unwrap();
        assert_eq!(first.manifest, repeated.manifest);
        assert!(install(&host, &socket, &bin, &extension, &development).is_err());
        assert_eq!(
            inspect(&host, &release).unwrap().unwrap().allowed_origins,
            [origin(&release)]
        );
        let unrelated = host.join("personal.json");
        fs::write(&unrelated, "unrelated").unwrap();
        assert!(uninstall(&host, &release).unwrap());
        assert!(status(&host, &release).unwrap().is_none());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "unrelated");
    }
}
