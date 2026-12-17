//! Disposable Linux probe for the native endpoint's two UID boundaries.

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("the different-UID probe requires Linux");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod linux {
    use nession_chrome::manager::ChromeManager;
    use nession_chrome_bridge::endpoint::Endpoint;
    use nession_common::extension::ExtensionContext;
    use std::error::Error;
    use std::fs::{self, Permissions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::time::Duration;

    #[tokio::main(flavor = "current_thread")]
    pub async fn run() -> Result<(), Box<dyn Error>> {
        let mut args = std::env::args().skip(1);
        let mode = args.next().ok_or("missing probe mode")?;
        let directory = PathBuf::from(args.next().ok_or("missing probe directory")?);
        let socket = directory.join("agent.sock");
        let uid = nix::unistd::Uid::effective().as_raw();
        if mode == "server" {
            assert_eq!(uid, 1000);
            fs::create_dir(&directory)?;
            fs::set_permissions(&directory, Permissions::from_mode(0o700))?;
            let context = directory.join("data");
            fs::create_dir(&context)?;
            fs::set_permissions(&context, Permissions::from_mode(0o700))?;
            let manager = ChromeManager::open(
                "fixture-agent".into(),
                ExtensionContext::new("chrome", context),
                None,
            )
            .await
            .map_err(|fault| format!("could not open fixture Chrome manager: {fault:?}"))?;
            let endpoint = Endpoint::start(&socket, manager, Some("Fixture Agent")).await?;
            if args.next().ok_or("missing server policy")? == "kernel-peer" {
                fs::set_permissions(&directory, Permissions::from_mode(0o711))?;
                fs::set_permissions(&socket, Permissions::from_mode(0o666))?;
            }
            fs::write(directory.with_extension("ready"), "")?;
            tokio::time::timeout(Duration::from_secs(25), async {
                while !directory.with_extension("done").exists() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await?;
            endpoint.shutdown().await;
            assert!(!socket.exists());
            return Ok(());
        }

        let connection = UnixStream::connect(&socket);
        if mode == "filesystem" {
            assert_eq!(uid, 1001);
            assert!(
                matches!(connection, Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
            );
            println!("different-UID client 1001 denied by private socket directory");
            return Ok(());
        }
        let mut stream = connection?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        let request = br#"{"type":"status"}"#;
        let mut frame = u32::try_from(request.len())?.to_ne_bytes().to_vec();
        frame.extend_from_slice(request);
        let mut header = [0; 4];
        let reply = stream
            .write_all(&frame)
            .and_then(|()| stream.read_exact(&mut header));
        if mode == "kernel-peer" {
            assert_eq!(uid, 1001);
            assert!(matches!(
                reply,
                Err(error) if matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                )
            ));
            println!(
                "different-UID client 1001 could connect to widened fixture socket but endpoint closed without response"
            );
            return Ok(());
        }
        assert_eq!(uid, 1000);
        reply?;
        let length = usize::try_from(u32::from_ne_bytes(header))?;
        assert!((1..=16 * 1024).contains(&length));
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes)?;
        let status: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(
            status.get("agent_id").and_then(serde_json::Value::as_str),
            Some("fixture-agent")
        );
        println!("same-UID client 1000 received valid fixture Agent status");
        Ok(())
    }
}
