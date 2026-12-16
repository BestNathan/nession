//! Disposable Linux probe for the native endpoint's two UID boundaries.

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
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
    use std::fs::{self, Permissions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::time::Duration;

    #[tokio::main(flavor = "current_thread")]
    pub async fn run() {
        let args: Vec<_> = std::env::args().collect();
        let mode = &args[1];
        let directory = PathBuf::from(&args[2]);
        let socket = directory.join("agent.sock");
        let uid = nix::unistd::Uid::effective().as_raw();
        if mode == "server" {
            assert_eq!(uid, 1000);
            fs::create_dir(&directory).unwrap();
            fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
            let context = directory.join("data");
            fs::create_dir(&context).unwrap();
            fs::set_permissions(&context, Permissions::from_mode(0o700)).unwrap();
            let manager = ChromeManager::open(
                "fixture-agent".into(),
                ExtensionContext::new("chrome", context),
                None,
            )
            .await
            .unwrap();
            let endpoint = Endpoint::start(&socket, manager, Some("Fixture Agent"))
                .await
                .unwrap();
            if args[3] == "kernel-peer" {
                fs::set_permissions(&directory, Permissions::from_mode(0o711)).unwrap();
                fs::set_permissions(&socket, Permissions::from_mode(0o666)).unwrap();
            }
            fs::write(directory.with_extension("ready"), "").unwrap();
            tokio::time::timeout(Duration::from_secs(25), async {
                while !directory.with_extension("done").exists() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
            endpoint.shutdown().await;
            assert!(!socket.exists());
            return;
        }

        let connection = UnixStream::connect(&socket);
        if mode == "filesystem" {
            assert_eq!(uid, 1001);
            assert_eq!(
                connection.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            println!("different-UID client 1001 denied by private socket directory");
            return;
        }
        let mut stream = connection.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let request = br#"{"type":"status"}"#;
        let mut frame = (request.len() as u32).to_ne_bytes().to_vec();
        frame.extend_from_slice(request);
        let mut header = [0; 4];
        let reply = stream
            .write_all(&frame)
            .and_then(|()| stream.read_exact(&mut header));
        if mode == "kernel-peer" {
            assert_eq!(uid, 1001);
            assert!(matches!(
                reply.unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
            ));
            println!("different-UID client 1001 could connect to widened fixture socket but endpoint closed without response");
            return;
        }
        assert_eq!(uid, 1000);
        reply.unwrap();
        let mut bytes = vec![0; u32::from_ne_bytes(header) as usize];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["agent_id"],
            "fixture-agent"
        );
        println!("same-UID client 1000 received valid fixture Agent status");
    }
}
