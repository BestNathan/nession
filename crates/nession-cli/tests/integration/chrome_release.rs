//! Install real stored ZIPs through the CLI using an isolated profile and runtime.
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn fixture(root: &Path, payload: &str) -> anyhow::Result<String> {
    fixture_with_extension_version(root, payload, VERSION)
}

fn fixture_with_extension_version(
    root: &Path,
    payload: &str,
    extension_version: &str,
) -> anyhow::Result<String> {
    let release = nession_chrome_bridge::installation::identity(false)?;
    let name = format!("nession-chrome-extension-{VERSION}.zip");
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    let manifest = json!({
        "manifest_version": 3,
        "key": release.public_key(),
        "version": extension_version
    })
    .to_string();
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
        "schema":1,"tag":format!("v{VERSION}"),"commit":"1".repeat(40),"extension_version":extension_version,
        "extension_id":release.id,"compatible_nession":VERSION,"archive":name,"size":bytes.len(),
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod hot_reload_5872 {
    use super::*;
    use anyhow::Context;
    use nession_chrome::manager::ChromeManager;
    use nession_chrome_bridge::endpoint::Endpoint;
    use nession_common::extension::ExtensionContext;
    use serde_json::Value;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::time::timeout;
    use uuid::Uuid;

    async fn send_frame(stream: &mut UnixStream, value: &Value) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(value)?;
        let header = u32::try_from(bytes.len())?.to_ne_bytes();
        stream.write_all(&header).await?;
        stream.write_all(&bytes).await?;
        Ok(())
    }

    async fn recv_frame(stream: &mut UnixStream) -> anyhow::Result<Value> {
        let mut header = [0_u8; 4];
        stream.read_exact(&mut header).await?;
        let size = u32::from_ne_bytes(header) as usize;
        let mut bytes = vec![0_u8; size];
        stream.read_exact(&mut bytes).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn pair_and_attach_raw(
        socket: &Path,
        alias: &str,
        extension_version: &str,
        supports_extension_reload: bool,
    ) -> anyhow::Result<(UnixStream, Uuid, String, Uuid)> {
        let nonce = nession_chrome_bridge::local::approve(socket).await?;
        let mut stream = UnixStream::connect(socket).await?;
        let profile_id = Uuid::new_v4();
        send_frame(
            &mut stream,
            &json!({
                "type": "pair",
                "profile_id": profile_id,
                "expected_agent_id": "fixture-agent",
                "nonce": nonce,
                "alias": alias,
            }),
        )
        .await?;
        let paired = recv_frame(&mut stream).await?;
        anyhow::ensure!(
            paired.get("type").and_then(Value::as_str) == Some("paired"),
            "unexpected pair reply: {paired}"
        );
        let credential = paired
            .get("credential")
            .and_then(Value::as_str)
            .context("missing credential in pair reply")?
            .to_owned();
        send_frame(
            &mut stream,
            &json!({
                "type": "attach",
                "profile_id": profile_id,
                "expected_agent_id": "fixture-agent",
                "credential": credential,
                "remote_control_supported": true,
                "remote_control_enabled": true,
                "chrome_permissions_ready": true,
                "bridge_protocol_version": nession_chrome::auth::BRIDGE_PROTOCOL_VERSION,
                "compatible_nession": VERSION,
                "extension_version": extension_version,
                "supports_extension_reload": supports_extension_reload,
            }),
        )
        .await?;
        let attached = recv_frame(&mut stream).await?;
        anyhow::ensure!(
            attached.get("type").and_then(Value::as_str) == Some("attached"),
            "unexpected attach reply: {attached}"
        );
        let generation = Uuid::parse_str(
            attached
                .get("generation")
                .and_then(Value::as_str)
                .context("missing generation in attach reply")?,
        )?;
        Ok((stream, profile_id, credential, generation))
    }

    #[test]
    fn upgrade_and_rollback_gracefully_fallback_when_offline_or_no_reload() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let pin1 = fixture(dir, "v1").unwrap();
        let out = success(
            cli(dir)
                .args(["install", "--bundle-dir"])
                .arg(dir)
                .args(["--metadata-sha256", &pin1])
                .output()
                .unwrap(),
        );
        let load = out
            .lines()
            .find_map(|s| s.strip_prefix("Load unpacked: "))
            .unwrap()
            .to_owned();
        let bg = Path::new(&load).join("background.js");

        // Offline Agent: upgrade exits 0, swaps disk, prints offline + chrome://extensions.
        let pin2 = fixture_with_extension_version(dir, "v2", &format!("{VERSION}.1")).unwrap();
        let upgrade_offline = success(
            cli(dir)
                .args(["upgrade", "--bundle-dir"])
                .arg(dir)
                .args(["--metadata-sha256", &pin2])
                .output()
                .unwrap(),
        );
        assert_eq!(fs::read_to_string(&bg).unwrap(), "v2");
        assert!(upgrade_offline.contains("offline"), "{upgrade_offline}");
        assert!(
            upgrade_offline.contains("chrome://extensions"),
            "{upgrade_offline}"
        );

        // --no-reload on rollback exits 0, swaps disk, prints --no-reload + chrome://extensions.
        let rollback_no_reload =
            success(cli(dir).args(["rollback", "--no-reload"]).output().unwrap());
        assert_eq!(fs::read_to_string(&bg).unwrap(), "v1");
        assert!(
            rollback_no_reload.contains("--no-reload"),
            "{rollback_no_reload}"
        );
        assert!(
            rollback_no_reload.contains("chrome://extensions"),
            "{rollback_no_reload}"
        );

        // --no-reload on upgrade exits 0, swaps disk, prints --no-reload + chrome://extensions.
        let upgrade_no_reload = success(
            cli(dir)
                .args(["upgrade", "--no-reload", "--bundle-dir"])
                .arg(dir)
                .args(["--metadata-sha256", &pin2])
                .output()
                .unwrap(),
        );
        assert_eq!(fs::read_to_string(&bg).unwrap(), "v2");
        assert!(
            upgrade_no_reload.contains("--no-reload"),
            "{upgrade_no_reload}"
        );
        assert!(
            upgrade_no_reload.contains("chrome://extensions"),
            "{upgrade_no_reload}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upgrade_and_rollback_handle_no_reload_legacy_pending_and_reloaded_profiles() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        let runtime = dir.join("runtime");
        let agent_data = dir.join("agent-data");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(&agent_data).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&agent_data, fs::Permissions::from_mode(0o700)).unwrap();
        let socket = runtime.join("chrome-native.sock");
        let manager = ChromeManager::open(
            "fixture-agent".into(),
            ExtensionContext::new("chrome", agent_data),
            None,
        )
        .await
        .unwrap();
        let endpoint = Endpoint::start(&socket, Arc::clone(&manager), Some("Fixture Agent"))
            .await
            .unwrap();

        let run_cli = |args: Vec<String>| {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || {
                let mut cmd = cli(&dir);
                cmd.args(args);
                success(cmd.output().unwrap())
            })
        };

        let b1 = dir.join("bundle1");
        let b2 = dir.join("bundle2");
        fs::create_dir_all(&b1).unwrap();
        fs::create_dir_all(&b2).unwrap();
        let pin1 = fixture(&b1, "v1").unwrap();
        let v2_ext = format!("{VERSION}.1");
        let pin2 = fixture_with_extension_version(&b2, "v2", &v2_ext).unwrap();
        run_cli(vec![
            "install".into(),
            "--bundle-dir".into(),
            b1.display().to_string(),
            "--metadata-sha256".into(),
            pin1.clone(),
        ])
        .await
        .unwrap();

        // 1. Live legacy profile only: exits 0 immediately, reports unsupported, stays connected.
        let (mut legacy, _, _, legacy_gen) = pair_and_attach_raw(&socket, "Legacy", VERSION, false)
            .await
            .unwrap();
        let out = run_cli(vec![
            "upgrade".into(),
            "--bundle-dir".into(),
            b2.display().to_string(),
            "--metadata-sha256".into(),
            pin2.clone(),
        ])
        .await
        .unwrap();
        assert!(out.contains("unsupported"), "{out}");
        assert!(out.contains("chrome://extensions"), "{out}");
        // Verify legacy profile received no push frame and stays alive.
        send_frame(
            &mut legacy,
            &json!({ "type": "inventory", "generation": legacy_gen, "tabs": [] }),
        )
        .await
        .unwrap();
        let ack = timeout(Duration::from_secs(2), recv_frame(&mut legacy))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            ack.get("type").and_then(Value::as_str),
            Some("ack"),
            "{ack}"
        );
        drop(legacy);
        for _ in 0..20 {
            if nession_chrome_bridge::local::installation_details(&socket)
                .await
                .unwrap()
                .connected_profiles
                == 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // 2. Live reload-capable profile with --no-reload: receives NO ReloadExtension frame.
        let (mut modern, profile_id, credential, _old_gen) =
            pair_and_attach_raw(&socket, "Modern", &v2_ext, true)
                .await
                .unwrap();
        let out = run_cli(vec!["rollback".into(), "--no-reload".into()])
            .await
            .unwrap();
        assert!(out.contains("--no-reload"), "{out}");
        assert!(out.contains("chrome://extensions"), "{out}");
        assert!(
            timeout(Duration::from_millis(200), recv_frame(&mut modern))
                .await
                .is_err(),
            "rollback --no-reload must not push reload_extension"
        );

        // 3. Reload-capable profile that reconnects on target_version -> reports reloaded.
        let socket_clone = socket.clone();
        let target_version = v2_ext.clone();
        let responder = tokio::spawn(async move {
            let msg = timeout(Duration::from_secs(4), recv_frame(&mut modern))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                msg.get("type").and_then(Value::as_str),
                Some("reload_extension"),
                "{msg}"
            );
            assert_eq!(
                msg.get("target_version").and_then(Value::as_str),
                Some(target_version.as_str())
            );
            drop(modern);
            let mut reconnected = UnixStream::connect(&socket_clone).await.unwrap();
            send_frame(
                &mut reconnected,
                &json!({
                    "type": "attach",
                    "profile_id": profile_id,
                    "expected_agent_id": "fixture-agent",
                    "credential": credential,
                    "remote_control_supported": true,
                    "remote_control_enabled": true,
                    "chrome_permissions_ready": true,
                    "bridge_protocol_version": nession_chrome::auth::BRIDGE_PROTOCOL_VERSION,
                    "compatible_nession": VERSION,
                    "extension_version": target_version,
                    "supports_extension_reload": true,
                }),
            )
            .await
            .unwrap();
            let attached = recv_frame(&mut reconnected).await.unwrap();
            assert_eq!(
                attached.get("type").and_then(Value::as_str),
                Some("attached"),
                "{attached}"
            );
            reconnected
        });
        let out = run_cli(vec![
            "upgrade".into(),
            "--bundle-dir".into(),
            b2.display().to_string(),
            "--metadata-sha256".into(),
            pin2,
        ])
        .await
        .unwrap();
        assert!(
            out.contains(&format!(
                "Hot-reload: reloaded 1 Chrome profile(s) to {v2_ext}."
            )),
            "{out}"
        );
        let mut live_modern = responder.await.unwrap();

        // 4. Reload-capable profile that ignores reload -> times out gracefully with pending + exit 0.
        let out = run_cli(vec!["rollback".into()]).await.unwrap();
        assert!(out.contains("pending"), "{out}");
        assert!(out.contains("chrome://extensions"), "{out}");
        let pushed = timeout(Duration::from_secs(2), recv_frame(&mut live_modern))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            pushed.get("type").and_then(Value::as_str),
            Some("reload_extension"),
            "{pushed}"
        );
        assert_eq!(
            pushed.get("target_version").and_then(Value::as_str),
            Some(VERSION)
        );

        drop(live_modern);
        endpoint.shutdown().await;
    }
}
