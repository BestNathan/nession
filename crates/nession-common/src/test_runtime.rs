//! The process-scoped Test Runtime context (#4597).
//!
//! Every supported test entrypoint — `scripts/filtered-test.sh` / `just test` /
//! `./gates/run rust-test-*`, `scripts/check-coverage.sh`, the E2E and
//! Acceptance harnesses — creates **one** run-owned root and exports it to its
//! children:
//!
//! ```text
//! NSESSION_TEST_RUNTIME_DIR       absolute run root (0700, owned by this user)
//! NSESSION_TEST_RUNTIME_MANIFEST  absolute manifest path inside that root
//! ```
//!
//! The root owns every mutable resource the run may touch: `HOME`,
//! `NESSION_HOME`, `NESSION_RUNTIME_DIR`, `TMPDIR`, XDG/tool config roots and
//! the private tmux socket. See `scripts/test-runtime.sh`, the executable owner.
//!
//! A Cargo test/benchmark binary must resolve durable and process-lifecycle
//! paths inside that verified root. This module is the fail-closed boundary for
//! the two roots every other durable/runtime path derives from:
//! [`paths::nession_home`](crate::paths::nession_home) and
//! [`paths::runtime_dir`](crate::paths::runtime_dir). A bare `cargo test` that
//! never received a run root therefore fails with actionable instructions
//! instead of reading or writing the developer's live state; the tmux socket
//! has its own chokepoint guard (#4596) in `nession_agent::tmux::cmd`.
//!
//! Product binaries and `cargo run` output live directly under
//! `<target>/<profile>/`, not under `deps/`, so this boundary is never active
//! for shipped behavior. Subprocesses started by tests inherit the exported
//! run root; a test that spawns a product binary without it is a test bug the
//! inventory in `docs/engineering/test-runtime-isolation.md` classifies.
//!
//! Deliberately not used as authority: a name prefix, a PID, or the socket
//! server's self-report. The root must be a real directory owned by the current
//! effective uid with no group/other permission bits, must contain a
//! non-symlink manifest whose `root`/`uid`/`lifecycle` agree with it, and the
//! resolved path must canonicalize inside it.

use serde::Deserialize;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Absolute run root exported by the test entrypoint.
pub const TEST_RUNTIME_DIR_ENV: &str = "NSESSION_TEST_RUNTIME_DIR";

/// Absolute manifest path inside [`TEST_RUNTIME_DIR_ENV`].
pub const TEST_RUNTIME_MANIFEST_ENV: &str = "NSESSION_TEST_RUNTIME_MANIFEST";

/// The only manifest schema this build understands.
pub const TEST_RUNTIME_SCHEMA_VERSION: u32 = 1;

/// The manifest `scripts/test-runtime.sh` writes at run-root creation.
///
/// One owner writes it and both the shell/JS harnesses and this module read it;
/// unknown future fields are tolerated so an additive schema change does not
/// force a lockstep upgrade.
#[derive(Debug, Clone, Deserialize)]
pub struct TestRuntimeManifest {
    pub schema_version: u32,
    pub run_id: String,
    pub owner_pid: u32,
    pub uid: u32,
    pub root: String,
    pub tmux_socket: String,
    pub lifecycle: String,
}

/// A verified Test Runtime root for this process.
#[derive(Debug, Clone)]
pub struct TestRuntimeContext {
    root: PathBuf,
    manifest: TestRuntimeManifest,
}

impl TestRuntimeContext {
    /// The canonical run root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The parsed manifest that verified this root.
    pub fn manifest(&self) -> &TestRuntimeManifest {
        &self.manifest
    }
}

/// Whether this process is a Cargo test or benchmark executable.
///
/// The same predicate the tmux chokepoint uses: test/bench executables live
/// under `<target>/<profile>/deps/`, product binaries do not.
pub fn running_under_cargo_test_harness() -> bool {
    crate::tmux_socket::running_under_cargo_test_harness()
}

/// The verified run root for this process, when the harness installed one.
///
/// `Ok(None)` means this is not a test binary (production never consults a
/// test context), or a test binary was started without the capability. The
/// caller decides whether that is fatal; [`ensure_owned_path`] treats it as
/// fatal because a path resolution is about to leave the run's owned space.
pub fn installed() -> io::Result<Option<TestRuntimeContext>> {
    if !running_under_cargo_test_harness() {
        return Ok(None);
    }
    installed_for(
        std::env::var(TEST_RUNTIME_DIR_ENV).ok().as_deref(),
        std::env::var(TEST_RUNTIME_MANIFEST_ENV).ok().as_deref(),
        true,
        current_uid(),
    )
}

/// Refuse `path` unless it lives inside this run's verified root.
///
/// Inert for product processes. For a test binary it is the fail-closed
/// boundary in front of durable/runtime path resolution: no capability means
/// no production path, and a capability means only paths inside its root.
pub fn ensure_owned_path(kind: &str, path: &Path) -> io::Result<()> {
    if !running_under_cargo_test_harness() {
        return Ok(());
    }
    let Some(context) = installed()? else {
        return Err(missing_context(kind, path));
    };
    if path_inside(&context.root, path) {
        return Ok(());
    }
    Err(outside_context(kind, path, &context.root))
}

fn missing_context(kind: &str, path: &Path) -> io::Error {
    io::Error::other(format!(
        "refusing to resolve the production {kind} path {} in a Cargo test binary: this run \
         has no verified Test Runtime root (#4597). Run tests through scripts/filtered-test.sh, \
         `just test`, `./gates/run rust-test-*`, or the E2E/Acceptance harness \
         (scripts/test-runtime.sh creates the owned root), or point \
         {TEST_RUNTIME_DIR_ENV} and {TEST_RUNTIME_MANIFEST_ENV} at a root that harness created.",
        path.display()
    ))
}

fn outside_context(kind: &str, path: &Path, root: &Path) -> io::Error {
    io::Error::other(format!(
        "refusing to resolve the {kind} path {} in a Cargo test binary: it is outside this \
         run's verified Test Runtime root {} (#4597). Tests must resolve durable and \
         process-lifecycle state under the run root (HOME/NESSION_HOME/NESSION_RUNTIME_DIR), or \
         pass an explicit root to the owner constructor (for example \
         SessionMetadataStore::with_root) instead of a production or ad-hoc path.",
        path.display(),
        root.display()
    ))
}

#[allow(clippy::too_many_lines)]
fn installed_for(
    root_env: Option<&str>,
    manifest_env: Option<&str>,
    test_binary: bool,
    uid: u32,
) -> io::Result<Option<TestRuntimeContext>> {
    if !test_binary {
        return Ok(None);
    }
    let root_value = root_env.map(str::trim).filter(|value| !value.is_empty());
    let manifest_value = manifest_env
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let (Some(root_value), Some(manifest_value)) = (root_value, manifest_value) else {
        if root_value.is_some() || manifest_value.is_some() {
            return Err(io::Error::other(format!(
                "incomplete Test Runtime capability: both {TEST_RUNTIME_DIR_ENV} and \
                 {TEST_RUNTIME_MANIFEST_ENV} are required (#4597); re-run through \
                 scripts/filtered-test.sh, `just test`, or `./gates/run rust-test-*`"
            )));
        }
        return Ok(None);
    };

    let root_path = Path::new(root_value);
    if !root_path.is_absolute() {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_DIR_ENV} must be an absolute path, but is '{root_value}' (#4597)"
        )));
    }
    let metadata = std::fs::symlink_metadata(root_path).map_err(|error| {
        io::Error::other(format!(
            "{TEST_RUNTIME_DIR_ENV} {} is not a usable run root: {error} (#4597)",
            root_path.display()
        ))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_DIR_ENV} {} is a symlink; the run root must be a real directory \
             (#4597)",
            root_path.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_DIR_ENV} {} is not a directory (#4597)",
            root_path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        if metadata.uid() != uid {
            return Err(io::Error::other(format!(
                "{TEST_RUNTIME_DIR_ENV} {} is owned by uid {}, not the current user (uid {uid}) \
                 (#4597)",
                root_path.display(),
                metadata.uid()
            )));
        }
        if metadata.mode() & 0o077 != 0 {
            return Err(io::Error::other(format!(
                "{TEST_RUNTIME_DIR_ENV} {} is accessible by group or other users (mode {:o}); the \
                 run root must be 0700 (#4597)",
                root_path.display(),
                metadata.mode() & 0o777
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = uid;
    let root = root_path.canonicalize().map_err(|error| {
        io::Error::other(format!(
            "cannot canonicalize the Test Runtime root {}: {error} (#4597)",
            root_path.display()
        ))
    })?;

    let manifest_path = Path::new(manifest_value);
    if !manifest_path.is_absolute() {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_MANIFEST_ENV} must be an absolute path, but is '{manifest_value}' \
             (#4597)"
        )));
    }
    let manifest_metadata = std::fs::symlink_metadata(manifest_path).map_err(|error| {
        io::Error::other(format!(
            "{TEST_RUNTIME_MANIFEST_ENV} {} is not readable: {error} (#4597)",
            manifest_path.display()
        ))
    })?;
    if manifest_metadata.file_type().is_symlink() {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_MANIFEST_ENV} {} is a symlink; the manifest must be a real file \
             inside the run root (#4597)",
            manifest_path.display()
        )));
    }
    let manifest_canonical = manifest_path.canonicalize().map_err(|error| {
        io::Error::other(format!(
            "cannot canonicalize the Test Runtime manifest {}: {error} (#4597)",
            manifest_path.display()
        ))
    })?;
    if !manifest_canonical.starts_with(&root) {
        return Err(io::Error::other(format!(
            "{TEST_RUNTIME_MANIFEST_ENV} {} is outside the run root {} (#4597)",
            manifest_canonical.display(),
            root.display()
        )));
    }

    let text = std::fs::read_to_string(&manifest_canonical).map_err(|error| {
        io::Error::other(format!(
            "cannot read the Test Runtime manifest {}: {error} (#4597)",
            manifest_canonical.display()
        ))
    })?;
    let manifest: TestRuntimeManifest = serde_json::from_str(&text).map_err(|error| {
        io::Error::other(format!(
            "invalid Test Runtime manifest {}: {error} (#4597)",
            manifest_canonical.display()
        ))
    })?;
    validate_manifest(&manifest, &root, uid, manifest_canonical.as_path())?;

    Ok(Some(TestRuntimeContext { root, manifest }))
}

fn validate_manifest(
    manifest: &TestRuntimeManifest,
    root: &Path,
    uid: u32,
    manifest_path: &Path,
) -> io::Result<()> {
    let invalid = |message: String| io::Error::other(format!("{message} (#4597)"));
    if manifest.schema_version != TEST_RUNTIME_SCHEMA_VERSION {
        return Err(invalid(format!(
            "Test Runtime manifest {} has schema_version {}, expected \
             {TEST_RUNTIME_SCHEMA_VERSION}",
            manifest_path.display(),
            manifest.schema_version
        )));
    }
    if manifest.run_id.trim().is_empty() {
        return Err(invalid(format!(
            "Test Runtime manifest {} has an empty run_id",
            manifest_path.display()
        )));
    }
    if manifest.lifecycle != "active" {
        return Err(invalid(format!(
            "Test Runtime manifest {} is '{}', not 'active'",
            manifest_path.display(),
            manifest.lifecycle
        )));
    }
    if manifest.uid != uid {
        return Err(invalid(format!(
            "Test Runtime manifest {} names uid {}, not the current user (uid {uid})",
            manifest_path.display(),
            manifest.uid
        )));
    }
    let manifest_root = Path::new(&manifest.root);
    if !manifest_root.is_absolute() || manifest_root.canonicalize().ok().as_deref() != Some(root) {
        return Err(invalid(format!(
            "Test Runtime manifest {} names root '{}', which does not match the verified root {}",
            manifest_path.display(),
            manifest.root,
            root.display()
        )));
    }
    let socket = Path::new(&manifest.tmux_socket);
    if !socket.is_absolute() || !path_inside(root, socket) {
        return Err(invalid(format!(
            "Test Runtime manifest {} names tmux socket '{}' outside the run root {}",
            manifest_path.display(),
            manifest.tmux_socket,
            root.display()
        )));
    }
    Ok(())
}

/// Whether `candidate` resolves inside `root`.
///
/// Lexical containment is checked first (so a path that needs no filesystem
/// access still resolves), then the longest existing ancestor is canonicalized
/// so a symlink inside the root cannot redirect the path outside it. The
/// candidate itself may not exist yet — a fresh home directory is created by
/// its owner after resolution.
fn path_inside(root: &Path, candidate: &Path) -> bool {
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(candidate),
            Err(_) => return false,
        }
    };
    let Some(normalized) = lexical_normalize(&absolute) else {
        return false;
    };
    if !normalized.starts_with(root) {
        return false;
    }
    let mut ancestor = normalized.as_path();
    loop {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => {
                return ancestor
                    .canonicalize()
                    .map(|canonical| canonical.starts_with(root))
                    .unwrap_or(false);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = ancestor.parent() else {
                    return false;
                };
                ancestor = parent;
            }
            Err(_) => return false,
        }
    }
}

/// Normalize `.`/`..` without touching the filesystem; `None` when a parent
/// traversal would escape the path's own root.
fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    Some(out)
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and reads process-global state.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn current_uid() -> u32 {
    0
}

/// Directory-name prefixes this repository gives its disposable test runs.
///
/// They mirror the patterns `scripts/sweep-test-sessions.sh` reclaims and the
/// roots `scripts/test-runtime.sh` / `e2e/runner/runtime/test-runtime.js`
/// create. A discovery candidate matching one of these is test-owned, whatever
/// its server or Session names claim (#4601 / #4597).
pub const RESERVED_TEST_ROOT_PREFIXES: [&str; 3] = [
    "nession-test-runtime.",
    "nession-test-tmux.",
    "nession-e2e-tmux-",
];

/// Whether `name` is one of the canonical test-run directory names.
///
/// Matching is on whole path components, not substrings: the prefix must start
/// the component. `nession-e2e` and `nession-acceptance` are accepted with a
/// name boundary (`.`, `-` or end) so `nession-e2e-leases` and
/// `nession-e2e.<random>` are covered without matching an unrelated
/// `nession-everything`.
pub fn is_reserved_test_root_name(name: &str) -> bool {
    RESERVED_TEST_ROOT_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || name == "nession-e2e"
        || name.starts_with("nession-e2e.")
        || name.starts_with("nession-e2e-")
        || name == "nession-acceptance"
        || name.starts_with("nession-acceptance.")
        || name.starts_with("nession-acceptance-")
}

/// Whether `path` is, or is inside, a test-run root this repository owns.
///
/// Two independent forms of evidence are accepted:
///
/// 1. a path component with a canonical test-run name (the mandatory floor:
///    it works for a root whose manifest was already removed);
/// 2. a directory whose `manifest.json` verifies as a Test Runtime manifest for
///    the current user, even if a future harness renames its directory.
///
/// Aliases are resolved first, so macOS `/tmp` vs `/private/tmp` and
/// `/var` vs `/private/var` cannot escape the check. Symlinks are not followed
/// at the final component.
pub fn is_reserved_test_path(path: &Path) -> bool {
    let canonical = canonicalize_best_effort(path);
    if canonical
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .any(is_reserved_test_root_name)
    {
        return true;
    }
    // A verified manifest is positive ownership evidence. Only the immediate
    // few ancestors can be a run root for a socket path; the bound keeps this
    // a constant-size check.
    canonical
        .ancestors()
        .take(4)
        .any(|ancestor| verified_run_root(ancestor).is_some())
}

/// A Test Runtime manifest verified without a process capability.
///
/// Unlike [`installed`], this does not require the exported environment: it is
/// used to recognize a test root from its own contents (or its absence, which
/// the name check still covers). `active` and `finished` manifests both count —
/// a finished run's socket is still a test socket.
fn verified_run_root(dir: &Path) -> Option<TestRuntimeManifest> {
    let metadata = std::fs::symlink_metadata(dir).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return None;
    }
    let manifest_path = dir.join("manifest.json");
    let manifest_metadata = std::fs::symlink_metadata(&manifest_path).ok()?;
    if manifest_metadata.file_type().is_symlink() || !manifest_metadata.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&manifest_path).ok()?;
    let manifest: TestRuntimeManifest = serde_json::from_str(&text).ok()?;
    if manifest.schema_version != TEST_RUNTIME_SCHEMA_VERSION
        || !matches!(manifest.lifecycle.as_str(), "active" | "finished")
        || manifest.uid != current_uid()
    {
        return None;
    }
    let root = dir.canonicalize().ok()?;
    if Path::new(&manifest.root).canonicalize().ok().as_deref() != Some(root.as_path()) {
        return None;
    }
    let socket = Path::new(&manifest.tmux_socket);
    if !socket.is_absolute() || !path_inside(&root, socket) {
        return None;
    }
    Some(manifest)
}

/// Canonicalize the longest existing prefix of `path`, then re-append the
/// missing components.
///
/// Discovery inspects addresses that may not exist yet (a configured primary
/// endpoint). The symlink-resolved form of what does exist is still the
/// correct comparison base: on macOS `/tmp/run/tmux.sock` and
/// `/private/tmp/run/tmux.sock` are the same address even before the socket is
/// created.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    let mut suffix = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut resolved = canonical;
            for component in suffix.iter().rev() {
                resolved.push(component);
            }
            return resolved;
        }
        let (Some(name), Some(parent)) = (current.file_name(), current.parent()) else {
            return path.to_path_buf();
        };
        suffix.push(name.to_os_string());
        current = parent;
    }
}

/// The temporary roots this build may see a test run under.
///
/// `/tmp` is included regardless of `TMPDIR`; tmux uses `/tmp` for its own
/// default and the shell harness creates its short run root there. `TMPDIR`
/// and `TMUX_TMPDIR` are hints for legacy roots, never addressing. Entries are
/// canonicalized and deduplicated.
pub fn temp_roots() -> Vec<PathBuf> {
    temp_roots_from(get_temp_root_hints())
}

fn get_temp_root_hints() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/tmp")];
    if let Some(value) = std::env::var_os("TMPDIR") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            roots.push(path);
        }
    }
    if let Some(value) = std::env::var_os("TMUX_TMPDIR") {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            roots.push(path);
        }
    }
    roots
}

/// Testable half of [`temp_roots`].
pub fn temp_roots_from(hints: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for hint in hints {
        let canonical = canonicalize_best_effort(&hint);
        if !roots.contains(&canonical) {
            roots.push(canonical);
        }
    }
    roots
}

/// Whether `path` is directly inside one of `roots` (or is a root).
///
/// Used by callers that want a stricter standard-directory scan than the
/// component-name exclusion.
pub fn path_is_under_temp_root(path: &Path, roots: &[PathBuf]) -> bool {
    let canonical = canonicalize_best_effort(path);
    roots.iter().any(|root| canonical.starts_with(root))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn root_fixture() -> anyhow::Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        Ok(dir)
    }

    fn write_manifest(root: &Path, uid: u32, lifecycle: &str) -> std::io::Result<PathBuf> {
        let manifest = root.join("manifest.json");
        let socket = root.join("tmux.sock");
        let text = format!(
            "{{\"schema_version\":1,\"run_id\":\"probe-run\",\"owner_pid\":{},\
             \"uid\":{uid},\"root\":\"{}\",\"tmux_socket\":\"{}\",\
             \"lifecycle\":\"{lifecycle}\"}}",
            std::process::id(),
            root.display(),
            socket.display()
        );
        std::fs::write(&manifest, text)?;
        Ok(manifest)
    }

    #[test]
    fn a_verified_root_is_accepted() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "active").unwrap();
        let context = installed_for(
            Some(root.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            true,
            current_uid(),
        )
        .unwrap()
        .expect("a verified root");
        assert_eq!(context.root(), root);
        assert_eq!(context.manifest().run_id, "probe-run");
    }

    #[test]
    fn a_product_process_never_consults_a_test_context() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "active").unwrap();
        assert!(installed_for(
            Some(root.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            false,
            current_uid(),
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn a_test_binary_without_a_capability_is_refused() {
        assert!(installed_for(None, None, true, current_uid())
            .unwrap()
            .is_none());
        assert!(installed_for(Some(""), Some(""), true, current_uid())
            .unwrap()
            .is_none());
    }

    #[test]
    fn an_incomplete_capability_is_refused() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "active").unwrap();
        assert!(installed_for(Some(root.to_str().unwrap()), None, true, current_uid()).is_err());
        assert!(
            installed_for(None, Some(manifest.to_str().unwrap()), true, current_uid()).is_err()
        );
    }

    #[test]
    fn a_relative_root_is_refused() {
        assert!(installed_for(
            Some("relative/root"),
            Some("manifest.json"),
            true,
            current_uid()
        )
        .is_err());
    }

    #[test]
    fn a_symlinked_root_is_refused() {
        let dir = root_fixture().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let manifest = write_manifest(&real, current_uid(), "active").unwrap();
        let link = dir.path().join("link");
        symlink(&real, &link).unwrap();
        let error = installed_for(
            Some(link.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            true,
            current_uid(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("symlink"), "{error}");
    }

    #[test]
    fn a_foreign_uid_is_refused() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "active").unwrap();
        let error = installed_for(
            Some(root.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            true,
            current_uid() + 1,
        )
        .unwrap_err();
        assert!(error.to_string().contains("owned by uid"), "{error}");
    }

    #[test]
    fn a_manifest_outside_the_root_is_refused() {
        let outside_dir = root_fixture().unwrap();
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let outside = outside_dir.path().join("outside.json");
        std::fs::write(&outside, "{}").unwrap();
        let error = installed_for(
            Some(root.to_str().unwrap()),
            Some(outside.to_str().unwrap()),
            true,
            current_uid(),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("outside the run root"),
            "{error}"
        );
    }

    #[test]
    fn a_manifest_naming_another_root_is_refused() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = root.join("manifest.json");
        std::fs::write(
            &manifest,
            "{\"schema_version\":1,\"run_id\":\"probe\",\"owner_pid\":1,\"uid\":U,\
             \"root\":\"/tmp/other\",\"tmux_socket\":\"/tmp/other/tmux.sock\",\
             \"lifecycle\":\"active\"}"
                .replace('U', &current_uid().to_string()),
        )
        .unwrap();
        let error = installed_for(
            Some(root.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            true,
            current_uid(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("does not match"), "{error}");
    }

    #[test]
    fn a_finished_manifest_is_refused() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "finished").unwrap();
        let error = installed_for(
            Some(root.to_str().unwrap()),
            Some(manifest.to_str().unwrap()),
            true,
            current_uid(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("not 'active'"), "{error}");
    }

    #[test]
    fn a_path_inside_the_verified_root_is_owned() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let owned = root.join("home").join(".nession");
        assert!(path_inside(&root, &owned));
        assert!(path_inside(&root, &root));
    }

    #[test]
    fn a_path_outside_the_verified_root_is_not_owned() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert!(!path_inside(&root, Path::new("/tmp/nession-501/tmux.sock")));
        assert!(!path_inside(&root, &root.join("..").join("escape")));
    }

    #[test]
    fn a_symlink_inside_the_root_cannot_escape_it() {
        let outside_dir = root_fixture().unwrap();
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let link = root.join("escape");
        symlink(outside_dir.path(), &link).unwrap();
        assert!(!path_inside(&root, &link.join("state")));
    }

    #[test]
    fn this_test_process_has_a_verified_runtime_context() {
        // SC-01: the harness must install the context before any test code
        // resolves a durable/runtime path. This test binary is run by that
        // harness, so a missing or invalid capability is a harness defect.
        let context = installed()
            .expect("the Test Runtime capability must be valid")
            .expect("the private-socket harness must export the run root");
        assert!(context.root().is_dir());
        assert_eq!(context.manifest().lifecycle, "active");
    }

    // ── mandatory test-root exclusion (#4601) ────────────────────────────────

    #[test]
    fn canonical_run_root_names_are_reserved() {
        for name in [
            "nession-test-runtime.abc123",
            "nession-test-tmux.abc123",
            "nession-e2e-tmux-abc",
            "nession-e2e",
            "nession-e2e.abc",
            "nession-e2e-leases",
            "nession-acceptance",
            "nession-acceptance.abc",
        ] {
            assert!(is_reserved_test_root_name(name), "{name} must be reserved");
        }
        for name in [
            "nession-501",
            "tmux-501",
            "nession-everything",
            "my-nession-test-runtime.notes",
            "nession",
        ] {
            assert!(
                !is_reserved_test_root_name(name),
                "{name} must not be reserved"
            );
        }
    }

    #[test]
    fn a_socket_under_a_canonical_run_root_is_reserved_on_both_aliases() {
        for root in [
            PathBuf::from("/tmp/nession-test-runtime.abc123"),
            PathBuf::from("/private/tmp/nession-test-runtime.abc123"),
            PathBuf::from("/tmp/nession-e2e.abc/tmux.sock"),
            PathBuf::from("/tmp/nession-test-tmux.abc/nested/tmux.sock"),
        ] {
            assert!(
                is_reserved_test_path(&root.join("tmux.sock")),
                "{} must be excluded",
                root.display()
            );
        }
    }

    #[test]
    fn a_socket_outside_a_test_run_root_is_not_reserved() {
        // A synthetic address, not a created one: the property is the name
        // classification, and this test binary's own tempdir is deliberately
        // inside its verified run root (so it *is* reserved).
        assert!(!is_reserved_test_path(Path::new(
            "/opt/nession-probe/tmux.sock"
        )));
    }

    #[test]
    fn a_verified_manifest_reserves_a_root_with_an_arbitrary_name() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = write_manifest(&root, current_uid(), "active").unwrap();
        assert!(manifest.is_file());
        assert!(is_reserved_test_path(&root.join("tmux.sock")));
    }

    #[test]
    fn a_finished_run_manifest_still_reserves_its_socket() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        write_manifest(&root, current_uid(), "finished").unwrap();
        assert!(is_reserved_test_path(&root.join("tmux.sock")));
    }

    #[test]
    fn a_manifest_for_another_uid_does_not_verify_the_root() {
        // This root lives inside this test binary's own run root, so the name
        // rule reserves it regardless; the manifest check must still reject
        // the foreign uid rather than treating it as ownership evidence.
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        write_manifest(&root, current_uid().wrapping_add(1), "active").unwrap();
        assert!(verified_run_root(&root).is_none());
    }

    #[test]
    fn a_root_without_a_manifest_is_still_reserved_by_name() {
        let root = PathBuf::from("/tmp/nession-test-runtime.stale-name-only");
        assert!(is_reserved_test_path(&root.join("tmux.sock")));
    }

    #[test]
    fn temp_roots_include_slash_tmp_and_drop_duplicates() {
        let roots = temp_roots_from(vec![
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
        ]);
        assert!(roots
            .iter()
            .any(|root| root == Path::new("/tmp") || root == Path::new("/private/tmp")));
        assert_eq!(
            roots.iter().filter(|root| root.ends_with("tmp")).count(),
            roots.len()
        );
    }

    #[test]
    fn a_path_under_a_temp_root_is_recognized() {
        let dir = root_fixture().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let roots = vec![root.clone()];
        assert!(path_is_under_temp_root(&root.join("tmux.sock"), &roots));
        assert!(path_is_under_temp_root(&root, &roots));
        assert!(!path_is_under_temp_root(Path::new("/etc/passwd"), &roots));
    }
}
