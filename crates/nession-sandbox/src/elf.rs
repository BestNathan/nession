//! Minimal, fail-closed ELF64 and script-interpreter ABI verification (#4255).
//!
//! Validates that executables inside a composed Base Runtime or Toolchain
//! EROFS match the target Linux architecture and that every dynamically linked
//! binary's `PT_INTERP` loader resolves inside the composed Base root (including
//! usrmerge absolute symlinks like `/lib64 -> /usr/lib64` or `/bin -> usr/bin`)
//! without ever escaping to the host filesystem.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use crate::error::{Result, SandboxError};

pub const EM_X86_64: u16 = 62;
pub const EM_AARCH64: u16 = 183;

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const PT_INTERP: u32 = 3;
const MAX_SYMLINK_DEPTH: usize = 16;
const MAX_PHDRS: usize = 128;
const MAX_INTERP_BYTES: usize = 4096;
const MAX_TOOLCHAIN_BIN_SCAN: usize = 64;

/// Expected ELF `e_machine` for the current Linux host, if supported.
pub fn host_elf_machine() -> Option<u16> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(EM_X86_64)
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some(EM_AARCH64)
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    {
        None
    }
}

/// Human-readable name for common Linux ELF machine types.
pub fn elf_machine_name(machine: u16) -> &'static str {
    match machine {
        EM_X86_64 => "x86_64",
        EM_AARCH64 => "aarch64",
        _ => "unsupported",
    }
}

/// Parsed minimal metadata from an ELF64 executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfInspect {
    pub machine: u16,
    pub interp: Option<String>,
}

/// Inspect a file if it starts with the ELF magic header.
///
/// Returns `Ok(None)` for non-ELF files (e.g. `#!` scripts). Returns `Err` for
/// truncated, unsupported-class, or corrupt ELF headers.
pub fn inspect_elf(path: &Path) -> Result<Option<ElfInspect>> {
    let mut file = File::open(path).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot open executable {} for ELF inspection: {error}",
            path.display()
        ))
    })?;
    let mut ehdr = [0u8; 64];
    let n = file.read(&mut ehdr).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot read header of {} for ELF inspection: {error}",
            path.display()
        ))
    })?;
    let Some(magic) = ehdr.get(..4) else {
        return Ok(None);
    };
    if n < 4 || magic != ELF_MAGIC {
        return Ok(None);
    }
    if n < 64 {
        return Err(SandboxError::Prepare(format!(
            "truncated ELF header in {} ({n} bytes)",
            path.display()
        )));
    }
    if ehdr[4] != ELFCLASS64 || ehdr[5] != ELFDATA2LSB {
        return Err(SandboxError::Prepare(format!(
            "unsupported ELF class/endianness ({}/{}) in {}",
            ehdr[4],
            ehdr[5],
            path.display()
        )));
    }

    let machine = read_le_u16(&ehdr, 18, path)?;
    let phoff = read_le_u64(&ehdr, 32, path)?;
    let phentsize = usize::from(read_le_u16(&ehdr, 54, path)?);
    let phnum = usize::from(read_le_u16(&ehdr, 56, path)?);

    if phnum > MAX_PHDRS {
        return Err(SandboxError::Prepare(format!(
            "ELF {} declares {phnum} program headers, exceeding bounded limit {MAX_PHDRS}",
            path.display()
        )));
    }

    let mut interp = None;
    if phnum > 0 {
        if phentsize < 56 {
            return Err(SandboxError::Prepare(format!(
                "invalid ELF64 program header size {phentsize} in {}",
                path.display()
            )));
        }
        for idx in 0..phnum {
            let offset = phoff
                .checked_add((idx as u64).saturating_mul(phentsize as u64))
                .ok_or_else(|| {
                    SandboxError::Prepare(format!(
                        "ELF program header offset overflow in {}",
                        path.display()
                    ))
                })?;
            file.seek(SeekFrom::Start(offset)).map_err(|error| {
                SandboxError::Prepare(format!(
                    "cannot seek ELF program header {idx} in {}: {error}",
                    path.display()
                ))
            })?;
            let mut phdr = [0u8; 56];
            file.read_exact(&mut phdr).map_err(|error| {
                SandboxError::Prepare(format!(
                    "truncated ELF program header {idx} in {}: {error}",
                    path.display()
                ))
            })?;
            let p_type = read_le_u32(&phdr, 0, path)?;
            if p_type == PT_INTERP {
                let p_offset = read_le_u64(&phdr, 8, path)?;
                let p_filesz = read_le_u64(&phdr, 32, path)?;
                let filesz = usize::try_from(p_filesz).map_err(|_| {
                    SandboxError::Prepare(format!(
                        "invalid PT_INTERP size {p_filesz} in {}",
                        path.display()
                    ))
                })?;
                if filesz == 0 || filesz > MAX_INTERP_BYTES {
                    return Err(SandboxError::Prepare(format!(
                        "invalid PT_INTERP size {p_filesz} in {}",
                        path.display()
                    )));
                }
                file.seek(SeekFrom::Start(p_offset)).map_err(|error| {
                    SandboxError::Prepare(format!(
                        "cannot seek PT_INTERP in {}: {error}",
                        path.display()
                    ))
                })?;
                let mut buf = vec![0u8; filesz];
                file.read_exact(&mut buf).map_err(|error| {
                    SandboxError::Prepare(format!(
                        "truncated PT_INTERP in {}: {error}",
                        path.display()
                    ))
                })?;
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                let interp_slice = buf.get(..end).unwrap_or(&buf);
                let interp_str = std::str::from_utf8(interp_slice).map_err(|_| {
                    SandboxError::Prepare(format!("non-UTF-8 PT_INTERP in {}", path.display()))
                })?;
                if interp_str.is_empty() || !interp_str.starts_with('/') {
                    return Err(SandboxError::Prepare(format!(
                        "invalid PT_INTERP {:?} in {}",
                        interp_str,
                        path.display()
                    )));
                }
                interp = Some(interp_str.to_string());
                break;
            }
        }
    }

    Ok(Some(ElfInspect { machine, interp }))
}

fn read_le_u16(bytes: &[u8], offset: usize, path: &Path) -> Result<u16> {
    let slice = bytes
        .get(offset..offset + 2)
        .and_then(|s| <[u8; 2]>::try_from(s).ok())
        .ok_or_else(|| {
            SandboxError::Prepare(format!("truncated ELF field in {}", path.display()))
        })?;
    Ok(u16::from_le_bytes(slice))
}

fn read_le_u32(bytes: &[u8], offset: usize, path: &Path) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
        .ok_or_else(|| {
            SandboxError::Prepare(format!("truncated ELF field in {}", path.display()))
        })?;
    Ok(u32::from_le_bytes(slice))
}

fn read_le_u64(bytes: &[u8], offset: usize, path: &Path) -> Result<u64> {
    let slice = bytes
        .get(offset..offset + 8)
        .and_then(|s| <[u8; 8]>::try_from(s).ok())
        .ok_or_else(|| {
            SandboxError::Prepare(format!("truncated ELF field in {}", path.display()))
        })?;
    Ok(u64::from_le_bytes(slice))
}

/// Resolve an in-sandbox path strictly inside `root`, following relative and
/// absolute symlinks as jailed to `root` (matching Linux chroot/pivot_root
/// semantics for usrmerge links such as `/bin -> usr/bin` or
/// `/lib64 -> /usr/lib64`). Never escapes `root`.
pub fn resolve_path_in_root(root: &Path, in_root: &Path) -> Result<PathBuf> {
    let mut current = normalize_jailed(in_root);
    let mut depth = 0usize;

    loop {
        if depth > MAX_SYMLINK_DEPTH {
            return Err(SandboxError::Prepare(format!(
                "symlink depth exceeded while resolving /{} inside {}",
                current.display(),
                root.display()
            )));
        }

        let components: Vec<_> = current.components().collect();
        let mut prefix = PathBuf::new();
        let mut followed_symlink = false;

        for (idx, comp) in components.iter().enumerate() {
            let Component::Normal(seg) = comp else {
                continue;
            };
            prefix.push(seg);
            let candidate = root.join(&prefix);
            let meta = std::fs::symlink_metadata(&candidate).map_err(|error| {
                SandboxError::Prepare(format!(
                    "required path /{} does not exist in Base root {}: {error}",
                    prefix.display(),
                    root.display()
                ))
            })?;
            if meta.file_type().is_symlink() {
                let link_target = std::fs::read_link(&candidate).map_err(|error| {
                    SandboxError::Prepare(format!(
                        "cannot read symlink /{} in Base root {}: {error}",
                        prefix.display(),
                        root.display()
                    ))
                })?;
                let mut next = if link_target.is_absolute() {
                    normalize_jailed(&link_target)
                } else {
                    let mut base_parent = prefix.clone();
                    base_parent.pop();
                    base_parent.push(&link_target);
                    normalize_jailed(&base_parent)
                };
                if let Some(tail) = components.get(idx + 1..) {
                    for rest in tail {
                        if let Component::Normal(rest_seg) = rest {
                            next.push(rest_seg);
                        }
                    }
                }
                current = normalize_jailed(&next);
                depth += 1;
                followed_symlink = true;
                break;
            }
        }

        if !followed_symlink {
            let resolved = root.join(&prefix);
            let meta = std::fs::symlink_metadata(&resolved).map_err(|error| {
                SandboxError::Prepare(format!(
                    "required path /{} does not exist in Base root {}: {error}",
                    prefix.display(),
                    root.display()
                ))
            })?;
            if !meta.is_file() {
                return Err(SandboxError::Prepare(format!(
                    "required path /{} in Base root {} is not a regular file",
                    prefix.display(),
                    root.display()
                )));
            }
            return Ok(resolved);
        }
    }
}

fn normalize_jailed(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

/// Validate one executable file against `base_root` and optional expected
/// `e_machine`.
///
/// - If the file is ELF64, validates `e_machine` (if `expected_machine` is
///   `Some`) and verifies its `PT_INTERP` loader resolves to a regular file
///   inside `base_root`.
/// - If the file is a `#!` script, verifies its interpreter resolves inside
///   `base_root`.
/// - Returns the observed `e_machine` if the file was ELF64.
pub fn validate_executable_in_root(
    base_root: &Path,
    binary_host_path: &Path,
    display_label: &str,
    expected_machine: Option<u16>,
) -> Result<Option<u16>> {
    if let Some(elf) = inspect_elf(binary_host_path)? {
        if let Some(expected) = expected_machine {
            if elf.machine != expected {
                return Err(SandboxError::Prepare(format!(
                    "ABI mismatch for {display_label}: ELF machine {} ({}) does not match expected {} ({})",
                    elf_machine_name(elf.machine),
                    elf.machine,
                    elf_machine_name(expected),
                    expected
                )));
            }
        }
        if let Some(interp) = &elf.interp {
            resolve_path_in_root(base_root, Path::new(interp)).map_err(|error| {
                SandboxError::Prepare(format!(
                    "missing dynamic loader {interp} required by {display_label}: {error}"
                ))
            })?;
        }
        return Ok(Some(elf.machine));
    }

    // Check `#!` script interpreter if present.
    let mut file = File::open(binary_host_path).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot open executable {display_label} ({}): {error}",
            binary_host_path.display()
        ))
    })?;
    let mut line = [0u8; 256];
    let n = file.read(&mut line).unwrap_or(0);
    if let Some(rest) = line.get(..n).and_then(|s| s.strip_prefix(b"#!")) {
        let end = rest
            .iter()
            .position(|&b| b == b'\n' || b == b'\r')
            .unwrap_or(rest.len());
        if let Some(shebang_bytes) = rest.get(..end) {
            if let Ok(shebang) = std::str::from_utf8(shebang_bytes) {
                if let Some(interp) = shebang.split_whitespace().next() {
                    if interp.starts_with('/') {
                        resolve_path_in_root(base_root, Path::new(interp)).map_err(|error| {
                            SandboxError::Prepare(format!(
                                "missing script interpreter {interp} required by {display_label}: {error}"
                            ))
                        })?;
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Validate ELF executables in a toolchain's `path_prepend` directory against
/// `base_root` (when image-root) and expected `e_machine`.
pub fn validate_toolchain_executables(
    base_root: &Path,
    toolchain_target: &Path,
    executable_dir: &Path,
    expected_machine: Option<u16>,
) -> Result<()> {
    let entries = std::fs::read_dir(executable_dir).map_err(|error| {
        SandboxError::Prepare(format!(
            "cannot inspect toolchain executable directory {} for {}: {error}",
            executable_dir.display(),
            toolchain_target.display()
        ))
    })?;

    let mut scanned = 0usize;
    for entry in entries {
        if scanned >= MAX_TOOLCHAIN_BIN_SCAN {
            break;
        }
        let entry = entry.map_err(|error| {
            SandboxError::Prepare(format!(
                "cannot read toolchain directory entry under {}: {error}",
                executable_dir.display()
            ))
        })?;
        let path = entry.path();
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        scanned += 1;
        let label = format!(
            "{}/{}",
            toolchain_target.display(),
            entry.file_name().to_string_lossy()
        );
        validate_executable_in_root(base_root, &path, &label, expected_machine)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn synthetic_elf64(machine: u16, interp: Option<&str>) -> Vec<u8> {
        let has_interp = interp.is_some();
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(&ELF_MAGIC);
        buf[4] = ELFCLASS64;
        buf[5] = ELFDATA2LSB;
        buf[6] = 1; // EV_CURRENT
        buf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        buf[18..20].copy_from_slice(&machine.to_le_bytes());
        buf[20..24].copy_from_slice(&1u32.to_le_bytes());
        if let Some(interp_str) = interp {
            let phoff: u64 = 64;
            let phentsize: u16 = 56;
            let phnum: u16 = 1;
            let interp_bytes = [interp_str.as_bytes(), &[0u8]].concat();
            let interp_off: u64 = phoff + phentsize as u64;
            buf[32..40].copy_from_slice(&phoff.to_le_bytes());
            buf[54..56].copy_from_slice(&phentsize.to_le_bytes());
            buf[56..58].copy_from_slice(&phnum.to_le_bytes());

            let mut phdr = vec![0u8; 56];
            phdr[0..4].copy_from_slice(&PT_INTERP.to_le_bytes());
            phdr[8..16].copy_from_slice(&interp_off.to_le_bytes());
            phdr[32..40].copy_from_slice(&(interp_bytes.len() as u64).to_le_bytes());
            buf.extend_from_slice(&phdr);
            buf.extend_from_slice(&interp_bytes);
        } else if !has_interp {
            buf[32..40].copy_from_slice(&0u64.to_le_bytes());
            buf[54..56].copy_from_slice(&56u16.to_le_bytes());
            buf[56..58].copy_from_slice(&0u16.to_le_bytes());
        }
        buf
    }

    #[test]
    fn validates_usrmerge_symlinked_dynamic_loader_and_static_elf() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("usr/lib/x86_64-linux-gnu")).unwrap();
        std::fs::write(
            root.join("usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2"),
            b"loader",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("usr/lib64")).unwrap();
        symlink(
            "/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
            root.join("usr/lib64/ld-linux-x86-64.so.2"),
        )
        .unwrap();
        symlink("usr/lib64", root.join("lib64")).unwrap();

        let dyn_bin = root.join("dyn_tool");
        std::fs::write(
            &dyn_bin,
            synthetic_elf64(EM_X86_64, Some("/lib64/ld-linux-x86-64.so.2")),
        )
        .unwrap();
        let machine =
            validate_executable_in_root(root, &dyn_bin, "/opt/tool/bin/dyn_tool", Some(EM_X86_64))
                .expect("dynamic ELF with usrmerge loader must pass");
        assert_eq!(machine, Some(EM_X86_64));

        let static_bin = root.join("static_tool");
        std::fs::write(&static_bin, synthetic_elf64(EM_X86_64, None)).unwrap();
        let machine = validate_executable_in_root(
            root,
            &static_bin,
            "/opt/tool/bin/static_tool",
            Some(EM_X86_64),
        )
        .expect("static ELF without PT_INTERP must pass");
        assert_eq!(machine, Some(EM_X86_64));
    }

    #[test]
    fn missing_dynamic_loader_and_arch_mismatch_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let tool_dir = dir.path().join("tool/bin");
        std::fs::create_dir_all(&tool_dir).unwrap();

        let missing_loader = tool_dir.join("musl_tool");
        std::fs::write(
            &missing_loader,
            synthetic_elf64(EM_X86_64, Some("/lib/ld-musl-x86_64.so.1")),
        )
        .unwrap();
        std::fs::set_permissions(&missing_loader, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = validate_toolchain_executables(
            root,
            Path::new("/opt/tool"),
            &tool_dir,
            Some(EM_X86_64),
        )
        .expect_err("missing loader must fail closed");
        assert!(
            err.to_string().contains("ld-musl-x86_64.so.1"),
            "error must name missing loader: {err}"
        );

        let wrong_arch = dir.path().join("arm64_tool");
        std::fs::write(&wrong_arch, synthetic_elf64(EM_AARCH64, None)).unwrap();
        let err = validate_executable_in_root(
            root,
            &wrong_arch,
            "/opt/tool/bin/arm64_tool",
            Some(EM_X86_64),
        )
        .expect_err("wrong ELF arch must fail closed");
        assert!(
            err.to_string().contains("ABI mismatch"),
            "error must report ABI mismatch: {err}"
        );
    }

    #[test]
    fn symlink_escape_stays_jailed_to_base_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("base");
        std::fs::create_dir_all(&root).unwrap();
        // Outside file that an unjailed resolver would find.
        std::fs::write(dir.path().join("host_secret"), b"secret").unwrap();
        symlink("../../host_secret", root.join("escape")).unwrap();

        let err = resolve_path_in_root(&root, Path::new("/escape"))
            .expect_err("escaped symlink must stay jailed to base root and fail");
        assert!(
            err.to_string().contains("host_secret"),
            "jailed resolution must fail looking inside base root: {err}"
        );
    }
}
