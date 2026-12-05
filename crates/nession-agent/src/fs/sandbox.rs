use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Anchors relative file operations at a root directory.
///
/// **This is an anchor, not an access boundary.** Relative paths resolve under
/// [`Self::root`], and the root is what a caller sees when it supplies an empty
/// path. Absolute paths and `..` are canonicalized and used as given, and
/// symlinks are followed. A path outside the root is not refused by this type;
/// the effective authorization is the Agent process's host account plus the
/// authenticated WebSocket session that reached it. That is deliberate: the
/// file browser already follows the terminal's ability to address absolute host
/// paths, and imposing a root-only rule here would break valid existing
/// Sessions and Project Locations.
///
/// The tests below pin this contract, including the outside-root cases, so a
/// future change to it is a visible policy change rather than a comment drift.
#[derive(Debug, Clone)]
pub struct PathSandbox {
    /// Canonicalized absolute root directory.
    root: PathBuf,
}

impl PathSandbox {
    /// Create a new sandbox rooted at `root`.
    ///
    /// The root path is canonicalized immediately. Returns an error if
    /// the root does not exist or cannot be accessed.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = std::fs::canonicalize(root.as_ref())
            .with_context(|| format!("sandbox root does not exist: {}", root.as_ref().display()))?;
        Ok(Self { root })
    }

    /// Resolve a user-supplied path relative to the sandbox root.
    ///
    /// Returns the resolved path; existing components are canonicalized.
    /// Absolute paths and paths outside the root are resolved as given — see
    /// the type-level policy above. There is no synthetic root check.
    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        // If the path is absolute, canonicalize it directly — don't join with
        // the sandbox root.  For non-existent absolute paths the ancestor walk
        // below handles the resolution without incorrectly nesting the path
        // under the sandbox root.
        if path.starts_with('/') {
            if let Ok(canonical) = std::fs::canonicalize(path) {
                return Ok(canonical);
            }
            return Self::resolve_absolute(path);
        }

        // Relative path: join with the sandbox root, preferring the literal
        // reading. Some clients send "<root-name>/rest" meaning "<root>/rest",
        // so a duplicated leading component is stripped — but only as a
        // fallback. Stripping unconditionally made a real subdirectory whose
        // name matches the root's own name unreachable: browsing into
        // "<root>/<root-name>" silently re-listed the root.
        let combined = self.root.join(path);
        if combined.exists() {
            return Self::resolve_existing_or_ancestor(&combined);
        }

        if let Some(stripped) = self.strip_duplicated_root_name(path) {
            // Accept the stripped reading when it exists, or when its parent
            // does — the latter keeps "create a new file" working.
            let parent_exists = stripped.parent().is_some_and(Path::exists);
            if stripped.exists() || parent_exists {
                return Self::resolve_existing_or_ancestor(&stripped);
            }
        }

        // Canonicalize. For non-existent paths (create_dir, write_file),
        // walk up the ancestor chain and append the suffix.
        Self::resolve_existing_or_ancestor(&combined)
    }

    /// If `path` starts with the sandbox root's own directory name, return the
    /// root joined with the remainder. Returns `None` when there is nothing to
    /// strip.
    fn strip_duplicated_root_name(&self, path: &str) -> Option<PathBuf> {
        let root_name = self.root.file_name()?;
        let rest = Path::new(path).strip_prefix(root_name).ok()?;
        Some(self.root.join(rest))
    }

    /// Walk up from `base` until an existing ancestor is found, then join
    /// the remaining suffix back on. Returns the canonical ancestor joined
    /// with the missing tail.
    fn resolve_existing_or_ancestor(base: &Path) -> Result<PathBuf> {
        match std::fs::canonicalize(base) {
            Ok(p) => Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut ancestor = base;
                let mut suffix: Option<PathBuf> = None;
                loop {
                    match std::fs::canonicalize(ancestor) {
                        Ok(canonical) => {
                            return Ok(match suffix {
                                Some(s) => canonical.join(&s),
                                None => canonical,
                            });
                        }
                        Err(inner) if inner.kind() == std::io::ErrorKind::NotFound => {
                            let name = ancestor.file_name().context("path has no filename")?;
                            suffix = Some(match suffix {
                                Some(s) => PathBuf::from(name).join(&s),
                                None => PathBuf::from(name),
                            });
                            ancestor = ancestor.parent().context("path has no parent")?;
                        }
                        Err(inner) => {
                            return Err(anyhow::Error::from(inner)).with_context(|| {
                                format!("failed to resolve path: {}", base.display())
                            })
                        }
                    }
                }
            }
            Err(e) => Err(anyhow::Error::from(e))
                .with_context(|| format!("failed to resolve path: {}", base.display())),
        }
    }

    /// Resolve a non-existent absolute path by walking up from the given
    /// path to find the nearest existing ancestor, then joining the suffix.
    fn resolve_absolute(path: &str) -> Result<PathBuf> {
        let p = Path::new(path);
        Self::resolve_existing_or_ancestor(p)
    }

    /// Resolve a path without following a symlink in its final component.
    ///
    /// The parent chain is canonicalized exactly as [`resolve`] does, but the
    /// last component is appended verbatim. Deletion needs this: `resolve`
    /// canonicalizes the whole path, so deleting a symlink would operate on its
    /// target instead — and with a recursive directory delete that would wipe
    /// the tree the link points at rather than just unlinking it.
    pub fn resolve_no_follow(&self, path: &str) -> Result<PathBuf> {
        let p = Path::new(path);
        // "/", "." and ".." have no final component worth preserving; nothing
        // can be a symlink there, so fall back to the normal resolution.
        let Some(name) = p.file_name() else {
            return self.resolve(path);
        };
        let parent = p.parent().unwrap_or_else(|| Path::new(""));
        let resolved_parent = self.resolve(&parent.to_string_lossy())?;
        Ok(resolved_parent.join(name))
    }

    /// Return the sandbox root path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Convert an absolute path to a path usable by [`resolve`].
    ///
    /// If the path is inside the sandbox root, returns a relative path
    /// (empty string for the root itself). Otherwise returns the absolute
    /// path so `resolve()` can canonicalize it directly.
    pub fn relative_path(&self, abs_path: &str) -> Result<String> {
        let canonical = std::fs::canonicalize(abs_path)
            .with_context(|| format!("failed to canonicalize path: {abs_path}"))?;
        if let Ok(rel) = canonical.strip_prefix(&self.root) {
            let s = rel.to_string_lossy().to_string();
            return Ok(s.trim_start_matches('/').to_string());
        }
        // Path is outside sandbox — return as absolute path.
        Ok(canonical.to_string_lossy().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn setup_sandbox() -> (tempfile::TempDir, PathSandbox) {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = PathSandbox::new(dir.path()).unwrap();
        (dir, sandbox)
    }

    #[test]
    fn test_resolve_simple_path() {
        let (dir, sandbox) = setup_sandbox();
        let file_path = dir.path().join("test.txt");
        fs::write(&file_path, b"hello").unwrap();

        let resolved = sandbox.resolve("test.txt").unwrap();
        assert_eq!(resolved, file_path.canonicalize().unwrap());
    }

    #[test]
    fn test_resolve_nonexistent_path() {
        let (dir, sandbox) = setup_sandbox();
        let resolved = sandbox.resolve("new_file.txt").unwrap();
        assert_eq!(
            resolved,
            dir.path().canonicalize().unwrap().join("new_file.txt")
        );
    }

    #[test]
    fn test_resolve_subdirectory() {
        let (dir, sandbox) = setup_sandbox();
        let subdir = dir.path().join("sub");
        fs::create_dir(&subdir).unwrap();
        let file = subdir.join("nested.txt");
        fs::write(&file, b"nested").unwrap();

        let resolved = sandbox.resolve("sub/nested.txt").unwrap();
        assert_eq!(resolved, file.canonicalize().unwrap());
    }

    #[test]
    fn test_resolve_allows_dot_dot_outside_sandbox() {
        let (_dir, sandbox) = setup_sandbox();
        // Sandbox boundary is intentionally not enforced — terminal can
        // access arbitrary paths, so the file browser follows.
        let result = sandbox.resolve("../etc/passwd");
        // May succeed or fail depending on whether /etc/passwd exists.
        // The key is it no longer rejects with permission_denied.
        if let Err(e) = &result {
            assert!(
                !e.to_string().contains("permission_denied"),
                "should not reject with permission_denied: {e}"
            );
        }
    }

    #[test]
    fn test_resolve_absolute_path_strips_leading_slash() {
        let (_dir, sandbox) = setup_sandbox();
        // A non-existent absolute path resolves as an absolute path (no
        // longer joined with the sandbox root).  Walk up from the full
        // absolute path, find `/` as the existing ancestor, then join
        // the suffix back.
        let result = sandbox.resolve("/nonexistent-dir-xyz/file").unwrap();
        assert_eq!(result, Path::new("/nonexistent-dir-xyz/file"));
    }

    #[test]
    fn test_resolve_allows_symlink_outside_sandbox() {
        let (dir, sandbox) = setup_sandbox();
        let link_path = dir.path().join("escape_link");
        symlink("/etc/passwd", &link_path).unwrap();

        // Boundary intentionally not enforced — symlinks to outside paths are allowed.
        let result = sandbox.resolve("escape_link");
        // Should succeed if /etc/passwd exists, fail for other reasons (e.g. permissions).
        if let Err(e) = &result {
            assert!(
                !e.to_string().contains("permission_denied"),
                "should not reject with permission_denied: {e}"
            );
        }
    }

    #[test]
    fn test_resolve_allows_symlink_within_sandbox() {
        let (dir, sandbox) = setup_sandbox();
        let target = dir.path().join("target.txt");
        fs::write(&target, b"target").unwrap();
        let link_path = dir.path().join("link.txt");
        symlink(&target, &link_path).unwrap();

        let resolved = sandbox.resolve("link.txt").unwrap();
        assert_eq!(resolved, target.canonicalize().unwrap());
    }

    #[test]
    fn test_resolve_no_follow_keeps_symlink_final_component() {
        let (dir, sandbox) = setup_sandbox();
        let target = dir.path().join("target.txt");
        fs::write(&target, b"target").unwrap();
        let link_path = dir.path().join("link.txt");
        symlink(&target, &link_path).unwrap();

        // resolve() follows the link; resolve_no_follow() must not, so that a
        // delete unlinks the link instead of destroying its target.
        assert_eq!(
            sandbox.resolve("link.txt").unwrap(),
            target.canonicalize().unwrap()
        );
        assert_eq!(
            sandbox.resolve_no_follow("link.txt").unwrap(),
            dir.path().canonicalize().unwrap().join("link.txt")
        );
    }

    #[test]
    fn test_resolve_no_follow_still_canonicalizes_parents() {
        let (dir, sandbox) = setup_sandbox();
        let real_dir = dir.path().join("real");
        fs::create_dir(&real_dir).unwrap();
        fs::write(real_dir.join("f.txt"), b"x").unwrap();
        symlink(&real_dir, dir.path().join("aliased")).unwrap();

        // The parent symlink resolves, the final component stays literal.
        let resolved = sandbox.resolve_no_follow("aliased/f.txt").unwrap();
        assert_eq!(resolved, real_dir.canonicalize().unwrap().join("f.txt"));
    }

    #[test]
    fn test_resolve_no_follow_nonexistent_path() {
        let (dir, sandbox) = setup_sandbox();
        let resolved = sandbox.resolve_no_follow("nope.txt").unwrap();
        assert_eq!(
            resolved,
            dir.path().canonicalize().unwrap().join("nope.txt")
        );
    }

    /// A real subdirectory whose name matches the sandbox root's own name must
    /// stay reachable. The duplicated-root-name strip is only a fallback, so
    /// the literal reading wins whenever it actually exists.
    #[test]
    fn test_resolve_prefers_real_subdir_over_root_name_strip() {
        let parent = tempfile::tempdir().unwrap();
        let root_path = parent.path().join("proj");
        fs::create_dir(&root_path).unwrap();
        let sandbox = PathSandbox::new(&root_path).unwrap();

        // <root>/proj/inside/x.txt — "proj" here is a genuine subdirectory.
        let nested = root_path.join("proj/inside");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("x.txt"), b"x").unwrap();

        assert_eq!(
            sandbox.resolve("proj").unwrap(),
            root_path.join("proj").canonicalize().unwrap()
        );
        assert_eq!(
            sandbox.resolve("proj/inside").unwrap(),
            nested.canonicalize().unwrap()
        );
        assert_eq!(
            sandbox.resolve("proj/inside/x.txt").unwrap(),
            nested.join("x.txt").canonicalize().unwrap()
        );
    }

    /// With no real `<root>/<root-name>` directory, a client sending
    /// "<root-name>/rest" still means "<root>/rest".
    #[test]
    fn test_resolve_strips_root_name_for_new_file() {
        let parent = tempfile::tempdir().unwrap();
        let root_path = parent.path().join("proj");
        fs::create_dir(&root_path).unwrap();
        let sandbox = PathSandbox::new(&root_path).unwrap();

        // Nothing exists yet, so the stripped reading wins on parent existence.
        let resolved = sandbox.resolve("proj/new.txt").unwrap();
        assert_eq!(resolved, root_path.canonicalize().unwrap().join("new.txt"));
    }

    #[test]
    fn test_resolve_with_leading_slash() {
        let (dir, sandbox) = setup_sandbox();
        let file = dir.path().join("slash_test.txt");
        fs::write(&file, b"slash").unwrap();

        // An absolute path that doesn't exist at the filesystem root is
        // resolved as an absolute path (not joined with the sandbox root).
        // `/slash_test.txt` doesn't exist → resolve walks up to `/` and
        // joins `slash_test.txt` → `/slash_test.txt`.
        let resolved = sandbox.resolve("/slash_test.txt").unwrap();
        assert_eq!(resolved, Path::new("/slash_test.txt"));
    }

    /// Regression test: when a client sends a relative path whose first
    /// component matches the sandbox root's own directory name, the root
    /// must NOT be doubled. E.g., sandbox at `/root` + path `root/.bashrc`
    /// must resolve to `/root/.bashrc`, not `/root/root/.bashrc`.
    #[test]
    fn test_resolve_strips_duplicated_root_name() {
        // Create a sandbox in a parent dir whose name matches the first
        // path component we'll resolve (simulates "/root" + "root/.bashrc").
        let parent = tempfile::tempdir().unwrap();
        let root_dir_name = "testroot";
        let root_path = parent.path().join(root_dir_name);
        fs::create_dir(&root_path).unwrap();

        let sandbox = PathSandbox::new(&root_path).unwrap();

        // Create a target file inside the sandbox.
        let target = root_path.join(".bashrc");
        fs::write(&target, b"hello").unwrap();

        // 1. Relative path with root name duplicated (the failing case).
        let dup_relative = format!("{root_dir_name}/.bashrc");
        let resolved = sandbox.resolve(&dup_relative).unwrap();
        assert_eq!(resolved, target.canonicalize().unwrap());

        // 2. Absolute path that starts with the root name — treated as
        //    an absolute filesystem path under the new resolve semantics.
        let dup_absolute = format!("/{root_dir_name}/.bashrc");
        let resolved = sandbox.resolve(&dup_absolute).unwrap();
        assert_eq!(resolved, Path::new(&dup_absolute));

        // 3. Regular relative path (no duplication) still works.
        let resolved = sandbox.resolve(".bashrc").unwrap();
        assert_eq!(resolved, target.canonicalize().unwrap());

        // 4. Absolute path without root-name duplication — treated as
        //    an absolute filesystem path.
        let resolved = sandbox.resolve("/.bashrc").unwrap();
        assert_eq!(resolved, Path::new("/.bashrc"));
    }

    #[test]
    fn test_sandbox_nonexistent_root() {
        let result = PathSandbox::new("/tmp/nession-nonexistent-dir-xyz");
        assert!(result.is_err());
    }
}
