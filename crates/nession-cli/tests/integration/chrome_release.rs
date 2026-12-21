//! Install real stored ZIPs through the CLI using an isolated profile and runtime.
use anyhow::Context;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn fixture(root: &Path, payload: &str) -> anyhow::Result<String> {
    let channels: Value = serde_json::from_str(include_str!(
        "../../../nession-chrome-bridge/assets/identities.json"
    ))?;
    let release = channels.get("release").context("missing release channel")?;
    let name = format!("nession-chrome-extension-{VERSION}.zip");
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    let manifest =
        json!({"manifest_version":3,"key":release["public_key"],"version":"0.1.0"}).to_string();
    for file in [
        "manifest.json",
        "background.js",
        "popup.js",
        "popup.css",
        "popup.html",
    ] {
        zip.start_file(file, options)?;
        zip.write_all(if file == "manifest.json" {
            manifest.as_bytes()
        } else {
            payload.as_bytes()
        })?;
    }
    let bytes = zip.finish()?.into_inner();
    let metadata = serde_json::to_vec(&json!({
        "schema":1,"tag":format!("v{VERSION}"),"commit":"1".repeat(40),"extension_version":"0.1.0",
        "extension_id":release["id"],"compatible_nession":VERSION,"archive":name,"size":bytes.len(),
        "sha256":format!("{:x}",Sha256::digest(&bytes))
    }))?;
    fs::write(root.join(name), bytes)?;
    fs::write(root.join("chrome-extension-release.json"), &metadata)?;
    Ok(format!("{:x}", Sha256::digest(metadata)))
}

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nession"));
    command
        .env("HOME", root)
        .env("NESSION_HOME", root.join("nession"))
        .env("NESSION_RUNTIME_DIR", root.join("runtime"))
        .env("NESSION_NO_UPDATE_CHECK", "1")
        .args(["chrome", "--chrome-data-dir"])
        .arg(root.join("profile"));
    command
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn concurrent_install_upgrade_failed_upgrade_and_rollback_preserve_one_load_path() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let install = |action: &str, pin: &str| {
        let mut cmd = cli(dir);
        cmd.arg(action)
            .arg("--bundle-dir")
            .arg(dir)
            .arg("--metadata-sha256")
            .arg(pin);
        cmd
    };
    let pin = fixture(dir, "first").expect("first fixture");
    let concurrent = std::thread::scope(|s| {
        let first = s.spawn(|| install("install", &pin).output().unwrap());
        let second = install("install", &pin).output().unwrap();
        [first.join().unwrap(), second]
    });
    let [first, second] = concurrent.map(success);
    let load = |text: &str| {
        text.lines()
            .find_map(|s| s.strip_prefix("Load unpacked: "))
            .unwrap()
            .to_owned()
    };
    let path = load(&first);
    assert_eq!(path, load(&second));
    let background = Path::new(&path).join("background.js");
    assert_eq!(fs::read_to_string(&background).unwrap(), "first");
    let next = fixture(dir, "second").expect("second fixture");
    assert!(!install("install", &next).output().unwrap().status.success());
    success(install("upgrade", &next).output().unwrap());
    assert_eq!(fs::read_to_string(&background).unwrap(), "second");
    fs::write(
        dir.join(format!("nession-chrome-extension-{VERSION}.zip")),
        b"invalid",
    )
    .unwrap();
    assert!(!install("upgrade", &next).output().unwrap().status.success());
    assert_eq!(fs::read_to_string(&background).unwrap(), "second");
    success(cli(dir).arg("rollback").output().unwrap());
    assert_eq!(fs::read_to_string(&background).unwrap(), "first");
    assert!(success(cli(dir).arg("status").output().unwrap()).contains(&path));
    let preferences = dir.join("profile/Preferences");
    fs::write(&preferences, b"fixture").unwrap();
    success(cli(dir).arg("uninstall").output().unwrap());
    assert!(!background.exists());
    assert_eq!(fs::read(preferences).unwrap(), b"fixture");
}
