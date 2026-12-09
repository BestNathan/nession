//! Cooperative handoff between two real Server processes (#5169).
//!
//! The incumbent owns a shared build root, a SQLite database and the durable
//! writer journal. The candidate starts beside it, binds its Agent ingress,
//! and waits. The controller proves the candidate front door reaches the
//! incumbent through that ingress, publishes the generation-bound request,
//! and observes the release/claim. Only then does the test kill the incumbent
//! and prove the candidate still serves.
//!
//! Both processes run with isolated homes, ports and TLS material under one
//! temporary directory. No production path, token or Session is involved.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

const STARTUP: Duration = Duration::from_secs(30);

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_nession-server")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind a free port")
        .local_addr()
        .expect("free port address")
        .port()
}

struct Instance {
    instance: Uuid,
    listen: u16,
    ingress: u16,
    config: PathBuf,
}

struct Topology {
    _root: tempfile::TempDir,
    a: Instance,
    b: Instance,
    db: PathBuf,
    build: PathBuf,
    blob: PathBuf,
    home: PathBuf,
    ca_pem: PathBuf,
    server_pem: PathBuf,
    server_key: PathBuf,
}

/// A CA plus leaf generated per test, never committed PEM material. The leaf
/// covers the loopback name and address both Server processes use.
fn write_tls_identity(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let ca_key = rcgen::KeyPair::generate().expect("generate the test CA key");
    let mut ca_params =
        rcgen::CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list");
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "nession handoff test CA");
    let ca = ca_params
        .self_signed(&ca_key)
        .expect("self-sign the test CA");
    let leaf_key = rcgen::KeyPair::generate().expect("generate the test leaf key");
    let mut leaf_params =
        rcgen::CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .expect("valid SAN");
    leaf_params
        .extended_key_usages
        .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
    let leaf = leaf_params
        .signed_by(&leaf_key, &ca, &ca_key)
        .expect("sign the test leaf");
    let ca_pem = root.join("handoff-ca.pem");
    let server_pem = root.join("handoff-server.pem");
    let server_key = root.join("handoff-server.key");
    fs::write(&ca_pem, ca.pem()).expect("write the test CA");
    // The Server sends its chain; the controller trusts the CA only.
    fs::write(&server_pem, format!("{}{}", leaf.pem(), ca.pem())).expect("write the test leaf");
    fs::write(&server_key, leaf_key.serialize_pem()).expect("write the test key");
    (ca_pem, server_pem, server_key)
}

impl Topology {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("isolated handoff root");
        let db = root.path().join("nession.db");
        let build = root.path().join("build");
        let blob = root.path().join("blob");
        let home = root.path().join("home");
        let (ca_pem, server_pem, server_key) = write_tls_identity(root.path());
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&build).expect("build root");
        fs::create_dir_all(&blob).expect("blob root");
        let a = Instance {
            instance: Uuid::from_u128(0x5169_0000_0000_0001),
            listen: free_port(),
            ingress: free_port(),
            config: root.path().join("a.toml"),
        };
        let b = Instance {
            instance: Uuid::from_u128(0x5169_0000_0000_0002),
            listen: free_port(),
            ingress: free_port(),
            config: root.path().join("b.toml"),
        };
        let topology = Self {
            _root: root,
            a,
            b,
            db,
            build,
            blob,
            home,
            ca_pem,
            server_pem,
            server_key,
        };
        topology.write_config(&topology.a, &topology.b, true);
        topology.write_config(&topology.b, &topology.a, false);
        topology
    }

    fn write_config(&self, own: &Instance, peer: &Instance, bootstrap: bool) {
        let config = format!(
            "listen_address = \"127.0.0.1:{}\"\n\
             auth_token = \"handoff-test-token\"\n\
             tls_cert_path = \"{}\"\n\
             tls_key_path = \"{}\"\n\
             db_path = \"{}\"\n\
             image_blob_dir = \"{}\"\n\
             image_build_dir = \"{}\"\n\
             image_gc_interval_secs = 0\n\
             \n\
             [runtime_handoff]\n\
             instance = \"{}\"\n\
             bootstrap = {bootstrap}\n\
             \n\
             [runtime_handoff.agent_ingress]\n\
             listen = \"127.0.0.1:{}\"\n\
             peer_instance = \"{}\"\n\
             peer_backend = \"127.0.0.1:{}\"\n",
            own.listen,
            self.server_pem.display(),
            self.server_key.display(),
            self.db.display(),
            self.blob.display(),
            self.build.display(),
            own.instance,
            own.ingress,
            peer.instance,
            peer.listen,
        );
        fs::write(&own.config, config).expect("write Server config");
    }

    fn spawn(&self, instance: &Instance) -> ServerProcess {
        let child = Command::new(binary())
            .arg(&instance.config)
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
            )
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("NESSON_HOME", self.home.join(".nession"))
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the Server binary");
        ServerProcess { child }
    }
}

struct ServerProcess {
    child: Child,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ServerProcess {
    fn died(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("poll Server process")
    }
}

fn journal(root: &Path) -> Option<Value> {
    let text = fs::read_to_string(root.join(".runtime-owner-v1.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn active_instance(root: &Path) -> Option<Uuid> {
    let record = journal(root)?;
    if record.get("state")?.as_str()? != "active" {
        return None;
    }
    Uuid::parse_str(record.get("instance")?.as_str()?).ok()
}

fn wait_until(timeout: Duration, label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{label} did not happen within {timeout:?}");
}

fn tls_response(topology: &Topology, address: SocketAddr, path: &str) -> String {
    let pem = fs::read(&topology.ca_pem).expect("read the test CA");
    let mut roots = rustls::RootCertStore::empty();
    for certificate in rustls_pemfile::certs(&mut pem.as_slice()) {
        roots
            .add(certificate.expect("decode the test CA"))
            .expect("trust the test CA");
    }
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let connection =
        rustls::ClientConnection::new(Arc::new(config), name).expect("TLS client connection");
    let tcp = TcpStream::connect(address).expect("connect through the ingress");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut tls = rustls::StreamOwned::new(connection, tcp);
    write!(
        tls,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .expect("write the request");
    let mut response = Vec::new();
    tls.read_to_end(&mut response).expect("read the response");
    String::from_utf8_lossy(&response).into_owned()
}

fn assert_ready(topology: &Topology, address: SocketAddr, what: &str) {
    let response = tls_response(topology, address, "/api/ready");
    assert!(
        response.starts_with("HTTP/1.1 204"),
        "{what} did not answer readiness through the ingress: {response}"
    );
}

fn run_controller(topology: &Topology, timeout_secs: u64) -> ExitStatus {
    run_controller_with(topology, timeout_secs, None)
}

fn run_controller_with(
    topology: &Topology,
    timeout_secs: u64,
    front_door: Option<u16>,
) -> ExitStatus {
    let timeout = timeout_secs.to_string();
    let pod_uid = Uuid::from_u128(0x5169_0000_0000_1002).to_string();
    let mut args = vec![
        "--handoff-controller",
        "--config",
        topology.b.config.to_str().expect("config path"),
        "--timeout-secs",
        &timeout,
        "--ingress-ca",
        topology.ca_pem.to_str().expect("CA path"),
        "--ingress-server-name",
        "localhost",
        "--pod-uid",
        &pod_uid,
        "--revision",
        "rev-b",
    ];
    let front_door = front_door.map(|port| format!("127.0.0.1:{port}"));
    if let Some(port) = &front_door {
        args.extend(["--front-door", port.as_str()]);
    }
    let mut child = Command::new(binary())
        .args(&args)
        .env_clear()
        .env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        )
        .env("HOME", &topology.home)
        .env("USERPROFILE", &topology.home)
        .env("NESSON_HOME", topology.home.join(".nession"))
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the handoff controller");
    let deadline = Instant::now() + Duration::from_secs(timeout_secs + 15);
    loop {
        if let Some(status) = child.try_wait().expect("poll the controller") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("handoff controller did not exit");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn controller_record(root: &Path) -> Value {
    let text = fs::read_to_string(root.join(".runtime-handoff-controller-v1.json"))
        .expect("read the controller record");
    serde_json::from_str(&text).expect("decode the controller record")
}

/// A TLS listener that impersonates the incumbent backend for the
/// post-publish abort test: it completes the front-door handshake but never
/// releases the journal.
fn fake_tls_writer(topology: &Topology, listen: u16) -> std::thread::JoinHandle<()> {
    let listener = TcpListener::bind(("127.0.0.1", listen)).expect("bind the fake writer");
    let cert_pem = fs::read(&topology.server_pem).expect("read the test certificate");
    let certs = rustls_pemfile::certs(&mut cert_pem.as_slice())
        .collect::<Result<Vec<_>, _>>()
        .expect("decode the test certificate");
    let key_pem = fs::read(&topology.server_key).expect("read the test key");
    let key = rustls_pemfile::private_key(&mut key_pem.as_slice())
        .expect("decode the test key")
        .expect("the test key is present");
    let config = Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("build the fake TLS server"),
    );
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let Ok(connection) = rustls::ServerConnection::new(config) else {
                return;
            };
            let mut tls = rustls::StreamOwned::new(connection, stream);
            let mut buffer = [0_u8; 32];
            let _ = tls.read(&mut buffer);
        }
    })
}

#[test]
fn a_second_real_server_takes_the_writer_and_the_retiring_ingress_keeps_forwarding() {
    let topology = Topology::new();
    let mut incumbent = topology.spawn(&topology.a);
    wait_until(STARTUP, "the incumbent to claim the writer", || {
        active_instance(&topology.build) == Some(topology.a.instance)
    });
    wait_until(STARTUP, "the incumbent ingress to bind", || {
        TcpStream::connect(("127.0.0.1", topology.a.ingress)).is_ok()
    });

    let candidate = topology.spawn(&topology.b);
    wait_until(STARTUP, "the candidate ingress to bind", || {
        TcpStream::connect(("127.0.0.1", topology.b.ingress)).is_ok()
    });

    let status = run_controller(&topology, 60);
    assert!(status.success(), "controller failed: {status}");
    assert_eq!(
        active_instance(&topology.build),
        Some(topology.b.instance),
        "the journal must name the candidate"
    );
    // Re-running the controller is idempotent: the instance is already the
    // owner, so the second run only re-proves the front door.
    let status = run_controller(&topology, 10);
    assert!(status.success(), "idempotent controller failed: {status}");
    assert_eq!(active_instance(&topology.build), Some(topology.b.instance));
    assert!(
        incumbent.died().is_none(),
        "the incumbent must stay alive as the retiring ingress"
    );
    assert_eq!(controller_record(&topology.build)["outcome"], "completed");

    // Both the new ingress and the retiring one reach the active writer.
    assert_ready(
        &topology,
        SocketAddr::from(([127, 0, 0, 1], topology.b.ingress)),
        "the candidate ingress",
    );
    assert_ready(
        &topology,
        SocketAddr::from(([127, 0, 0, 1], topology.a.ingress)),
        "the retiring ingress",
    );

    // The actual pod replacement: the incumbent disappears, the candidate
    // keeps serving from the same root.
    drop(incumbent);
    assert_ready(
        &topology,
        SocketAddr::from(([127, 0, 0, 1], topology.b.ingress)),
        "the candidate ingress after the incumbent stops",
    );
    assert_eq!(active_instance(&topology.build), Some(topology.b.instance));
    drop(candidate);
}

#[test]
fn a_candidate_that_cannot_reach_the_serving_front_door_aborts_before_any_request() {
    let topology = Topology::new();
    let _incumbent = topology.spawn(&topology.a);
    wait_until(STARTUP, "the incumbent to claim the writer", || {
        active_instance(&topology.build) == Some(topology.a.instance)
    });

    // No candidate process is started, so its ingress port stays closed.
    let status = run_controller(&topology, 3);
    assert!(
        status.success(),
        "the safe abort is a successful hook: {status}"
    );
    assert_eq!(
        active_instance(&topology.build),
        Some(topology.a.instance),
        "the incumbent keeps the writer"
    );
    assert_eq!(
        controller_record(&topology.build)["outcome"],
        "aborted_writer_active"
    );
    assert!(
        !topology
            .build
            .join(".runtime-handoff-request.json")
            .exists(),
        "an aborted handoff leaves no request behind"
    );
    assert_ready(
        &topology,
        SocketAddr::from(([127, 0, 0, 1], topology.a.ingress)),
        "the incumbent ingress after the abort",
    );
}

#[test]
fn a_broken_candidate_front_door_aborts_before_the_incumbent_releases() {
    let topology = Topology::new();
    let _incumbent = topology.spawn(&topology.a);
    wait_until(STARTUP, "the incumbent to claim the writer", || {
        active_instance(&topology.build) == Some(topology.a.instance)
    });
    let _candidate = topology.spawn(&topology.b);
    wait_until(STARTUP, "the candidate ingress to bind", || {
        TcpStream::connect(("127.0.0.1", topology.b.ingress)).is_ok()
    });
    let closed = free_port();
    let status = run_controller_with(&topology, 3, Some(closed));
    assert!(
        status.success(),
        "the front-door abort is a successful hook: {status}"
    );
    assert_eq!(
        active_instance(&topology.build),
        Some(topology.a.instance),
        "a candidate front door that cannot serve must not release the incumbent"
    );
    assert_eq!(
        controller_record(&topology.build)["outcome"],
        "aborted_writer_active"
    );
    assert!(
        !topology
            .build
            .join(".runtime-handoff-request.json")
            .exists(),
        "no request is published before the front door is proven"
    );
}

#[test]
fn a_controller_retracts_its_request_when_the_incumbent_never_releases() {
    let topology = Topology::new();
    let generation = Uuid::from_u128(0x5169_0000_0000_2001);
    fs::write(
        topology.build.join(".runtime-owner-v1.json"),
        serde_json::json!({
            "state": "active",
            "instance": topology.a.instance,
            "generation": generation,
        })
        .to_string(),
    )
    .expect("write the incumbent journal");
    let _writer = fake_tls_writer(&topology, topology.a.listen);
    let candidate = topology.spawn(&topology.b);
    wait_until(STARTUP, "the candidate ingress to bind", || {
        TcpStream::connect(("127.0.0.1", topology.b.ingress)).is_ok()
    });

    let status = run_controller(&topology, 3);
    assert!(
        status.success(),
        "a bounded abort is a successful hook: {status}"
    );
    let record = controller_record(&topology.build);
    assert_eq!(record["outcome"], "aborted_writer_active");
    let generation_text = generation.to_string();
    assert_eq!(
        record["generation"].as_str(),
        Some(generation_text.as_str())
    );
    assert_eq!(
        active_instance(&topology.build),
        Some(topology.a.instance),
        "the controller must not touch the owner journal"
    );
    assert!(
        !topology
            .build
            .join(".runtime-handoff-request.json")
            .exists(),
        "the controller must retract the exact request it published"
    );
    drop(candidate);
}

#[test]
fn a_bootstrap_candidate_claims_without_an_incumbent() {
    let topology = Topology::new();
    // The bootstrap instance is the incumbent here: there is no old writer,
    // so its own Server claims immediately and the controller only verifies
    // the front door.
    let server = topology.spawn(&topology.a);
    wait_until(STARTUP, "the bootstrap Server to claim", || {
        active_instance(&topology.build) == Some(topology.a.instance)
    });
    wait_until(STARTUP, "the bootstrap ingress to bind", || {
        TcpStream::connect(("127.0.0.1", topology.a.ingress)).is_ok()
    });

    // Point the controller at the bootstrap instance by treating its config
    // as the candidate config. Its pinned peer is the (absent) former peer.
    let mut args = Vec::new();
    args.extend(["--handoff-controller", "--config"].map(str::to_string));
    args.push(topology.a.config.to_str().expect("config path").to_string());
    let ca_path = topology.ca_pem.to_str().expect("CA path").to_string();
    args.extend(["--timeout-secs", "10", "--ingress-ca"].map(str::to_string));
    args.push(ca_path);
    args.extend(
        [
            "--ingress-server-name",
            "localhost",
            "--pod-uid",
            "5169-0000-0000-1001",
            "--revision",
            "rev-a",
        ]
        .map(str::to_string),
    );
    let status = Command::new(binary())
        .args(&args)
        .env_clear()
        .env(
            "PATH",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        )
        .env("HOME", &topology.home)
        .env("USERPROFILE", &topology.home)
        .env("NESSON_HOME", topology.home.join(".nession"))
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run the bootstrap controller");
    assert!(status.success(), "bootstrap controller failed: {status}");
    assert_eq!(controller_record(&topology.build)["outcome"], "completed");
    assert_ready(
        &topology,
        SocketAddr::from(([127, 0, 0, 1], topology.a.ingress)),
        "the bootstrap ingress",
    );
    drop(server);
}
