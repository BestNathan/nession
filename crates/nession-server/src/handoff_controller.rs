//! Trusted, per-revision Handoff Controller (#5169).
//!
//! A replacement Server pod may start beside the serving writer under a
//! RollingUpdate with `maxSurge=1, maxUnavailable=0`. Its Agent ingress binds
//! immediately and forwards to whichever instance the durable writer journal
//! names, but its own writer stays closed until the incumbent positively
//! releases. This process is the deployment-side half of that protocol:
//!
//! 1. read the pinned config and the current journal generation;
//! 2. prove the candidate's Agent ingress can reach the *serving* writer
//!    (TCP + TLS with a pinned CA and name), and that the packaged front door
//!    answers on its pinned address;
//! 3. publish one generation-bound request;
//! 4. wait, bounded, for the incumbent to release and the candidate to claim.
//!
//! The controller never writes the owner journal. A timeout before release
//! retracts the exact request it published, leaving the incumbent Active; a
//! timeout after release leaves the journal untouched because only the named
//! successor may claim it. It never forces a takeover of an unfenced writer.
//!
//! The command is a `postStart` hook of the Server container, so it shares the
//! candidate pod's network namespace (the ingress address is loopback) and
//! runs beside the Server process. Every outcome that leaves the journal
//! authoritative is a successful hook; only an invalid or blocked deployment
//! exits non-zero.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nession_common::config::ServerConfig;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::{info, warn};
use uuid::Uuid;

use crate::runtime_handoff::{self, read_ownership, withdraw_request, HandoffRequest, Ownership};

const CONTROLLER_FILE: &str = ".runtime-handoff-controller-v1.json";
const POLL: Duration = Duration::from_millis(250);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 900;
const MAX_RECORD_BYTES: u64 = 4096;

/// Pinned deployment identity of the candidate pod.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ControllerRecord {
    pod_uid: String,
    revision: String,
    instance: Uuid,
    peer: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<Uuid>,
    outcome: ControllerOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ControllerOutcome {
    /// The pinned inputs and the observed journal generation were recorded.
    Started,
    /// The candidate owns the writer and its front door answered.
    Completed,
    /// The candidate is active but the front-door probe did not answer before
    /// the deadline. The journal is authoritative; readiness reports the truth.
    ActiveUnverified,
    /// The incumbent still owned the writer when the deadline expired; the
    /// exact request was retracted and the incumbent continues serving.
    AbortedWriterActive,
    /// A release is committed but the claim was not observed before the
    /// deadline. The journal is untouched; the candidate Server keeps trying.
    CommittedUnconfirmed,
    /// A deployment state this candidate must not change (invalid inputs, a
    /// third-party writer, or a release nominating another successor).
    Blocked,
}

#[derive(Debug, Clone)]
struct ControllerArgs {
    config_path: PathBuf,
    timeout: Duration,
    ingress_ca: PathBuf,
    ingress_server_name: String,
    front_door: Option<SocketAddr>,
    pod_uid: String,
    revision: String,
}

#[derive(Clone)]
struct Warmup {
    address: SocketAddr,
    front_door: Option<SocketAddr>,
    server_name: ServerName<'static>,
    connector: TlsConnector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Serve,
    Publish(Uuid),
    Wait,
    WaitForClaim,
    Blocked(&'static str),
}

/// Parse a `--handoff-controller` invocation. Flags win over the environment
/// so the deployment can keep one pinned env block for both processes.
fn parse_args(args: &[String], env: impl Fn(&str) -> Option<String>) -> Result<ControllerArgs> {
    let mut config_path = env("NESSON_HANDOFF_CONFIG").map(PathBuf::from);
    let mut timeout_secs = env("NESSON_HANDOFF_TIMEOUT_SECS");
    let mut ingress_ca = env("NESSON_HANDOFF_INGRESS_CA").map(PathBuf::from);
    let mut ingress_server_name = env("NESSON_HANDOFF_INGRESS_SERVER_NAME");
    let mut front_door = env("NESSON_HANDOFF_FRONT_DOOR");
    let mut pod_uid = env("NESSON_HANDOFF_POD_UID");
    let mut revision = env("NESSON_HANDOFF_REVISION");

    let mut index = 0;
    while let Some(flag) = args.get(index) {
        let value = args
            .get(index + 1)
            .with_context(|| format!("{flag} requires a value"))?
            .clone();
        match flag.as_str() {
            "--config" => config_path = Some(PathBuf::from(value)),
            "--timeout-secs" => timeout_secs = Some(value),
            "--ingress-ca" => ingress_ca = Some(PathBuf::from(value)),
            "--ingress-server-name" => ingress_server_name = Some(value),
            "--front-door" => front_door = Some(value),
            "--pod-uid" => pod_uid = Some(value),
            "--revision" => revision = Some(value),
            other => anyhow::bail!("unknown --handoff-controller option {other}"),
        }
        index += 2;
    }

    let timeout_secs = match timeout_secs.as_deref() {
        Some(raw) => raw.parse::<u64>().with_context(|| {
            format!("NESSON_HANDOFF_TIMEOUT_SECS must be a number in [1, {MAX_TIMEOUT_SECS}]")
        })?,
        None => DEFAULT_TIMEOUT_SECS,
    };
    anyhow::ensure!(
        (1..=MAX_TIMEOUT_SECS).contains(&timeout_secs),
        "handoff timeout must be in [1, {MAX_TIMEOUT_SECS}] seconds"
    );
    let config_path = config_path.unwrap_or_else(|| PathBuf::from("config.toml"));
    let ingress_ca = ingress_ca
        .context("handoff controller requires --ingress-ca or NESSON_HANDOFF_INGRESS_CA")?;
    let ingress_server_name = required(ingress_server_name, "NESSON_HANDOFF_INGRESS_SERVER_NAME")?;
    let front_door = match front_door {
        Some(raw) => {
            let address: SocketAddr = raw
                .trim()
                .parse()
                .with_context(|| format!("invalid handoff front door {raw:?}"))?;
            anyhow::ensure!(
                address.port() != 0 && !address.ip().is_unspecified(),
                "invalid handoff front door"
            );
            Some(address)
        }
        None => None,
    };
    let pod_uid = required(pod_uid, "NESSON_HANDOFF_POD_UID")?;
    let revision = required(revision, "NESSON_HANDOFF_REVISION")?;
    validate_identity(&pod_uid, "pod UID")?;
    validate_identity(&revision, "revision")?;
    Ok(ControllerArgs {
        config_path,
        timeout: Duration::from_secs(timeout_secs),
        ingress_ca,
        ingress_server_name,
        front_door,
        pod_uid,
        revision,
    })
}

fn required(value: Option<String>, name: &str) -> Result<String> {
    let value = value.with_context(|| format!("handoff controller requires {name}"))?;
    anyhow::ensure!(
        !value.trim().is_empty(),
        "handoff controller requires a non-empty {name}"
    );
    Ok(value)
}

/// The record and log are the only places these appear; reject a value that
/// is not a bounded deployment token so a malformed manifest cannot smuggle
/// arbitrary text into the shared journal directory.
fn validate_identity(value: &str, name: &str) -> Result<()> {
    anyhow::ensure!(
        value.len() <= 128
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')),
        "{name} must be 1..=128 ASCII letters, digits, '-', '_', '.' or ':'"
    );
    Ok(())
}

/// Wait briefly for the entrypoint to render `config.toml`; `postStart` and
/// the entrypoint start in parallel in the same container.
async fn wait_for_config(path: &Path, deadline: Instant) -> Result<ServerConfig> {
    loop {
        match load_config(path) {
            Ok(config) => return Ok(config),
            Err(error) if Instant::now() < deadline => {
                tracing::debug!(
                    "handoff controller is waiting for {}: {error:#}",
                    path.display()
                );
            }
            Err(error) => return Err(error),
        }
        tokio::time::sleep(POLL).await;
    }
}

fn load_config(path: &Path) -> Result<ServerConfig> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read Server config {}", path.display()))?;
    let mut config: ServerConfig =
        toml::from_str(&text).with_context(|| format!("parse Server config {}", path.display()))?;
    config.apply_env_overrides()?;
    config.validate()?;
    Ok(config)
}

fn warmup(
    ingress: &nession_common::config::AgentIngressConfig,
    args: &ControllerArgs,
) -> Result<Warmup> {
    let pem = std::fs::read(&args.ingress_ca)
        .with_context(|| format!("read ingress CA {}", args.ingress_ca.display()))?;
    let mut roots = RootCertStore::empty();
    let mut certificates = 0;
    for certificate in rustls_pemfile::certs(&mut pem.as_slice()) {
        roots
            .add(certificate.context("decode ingress CA certificate")?)
            .context("add ingress CA certificate")?;
        certificates += 1;
    }
    anyhow::ensure!(certificates > 0, "ingress CA file contains no certificate");
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = ServerName::try_from(args.ingress_server_name.clone())
        .with_context(|| format!("invalid ingress server name {:?}", args.ingress_server_name))?;
    let address = loopback(ingress.listen);
    Ok(Warmup {
        address,
        front_door: args.front_door,
        server_name,
        connector: TlsConnector::from(Arc::new(config)),
    })
}

fn loopback(address: SocketAddr) -> SocketAddr {
    let ip = match address.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, address.port())
}

impl Warmup {
    /// One front-door probe: TCP to the candidate ingress, then a verified TLS
    /// handshake with the CA-pinned name. Until the release, the ingress
    /// forwards the connection to the *incumbent* Server, so success proves
    /// the candidate can serve the active writer before it asks for the
    /// writer itself.
    async fn handshake(&self, address: SocketAddr, what: &str) -> Result<()> {
        let tcp = tokio::time::timeout(PROBE_TIMEOUT, TcpStream::connect(address))
            .await
            .with_context(|| format!("connect {what} timed out"))?
            .with_context(|| format!("connect {what}"))?;
        tcp.set_nodelay(true).ok();
        let tls = tokio::time::timeout(
            PROBE_TIMEOUT,
            self.connector.connect(self.server_name.clone(), tcp),
        )
        .await
        .with_context(|| format!("TLS handshake with {what} timed out"))?
        .with_context(|| format!("TLS handshake with {what}"))?;
        let mut tls = tls;
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut tls).await;
        Ok(())
    }

    async fn probe_once(&self) -> Result<()> {
        self.handshake(self.address, "candidate Agent ingress")
            .await?;
        // The packaged front door is a separate process. A candidate whose
        // nginx cannot bind or serve must not be allowed to trigger a release,
        // even though its Rust ingress already forwards correctly.
        if let Some(front_door) = self.front_door {
            self.handshake(front_door, "candidate front door").await?;
        }
        Ok(())
    }

    async fn probe_until(&self, deadline: Instant) -> Result<()> {
        loop {
            match self.probe_once().await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if Instant::now() >= deadline {
                        return Err(error);
                    }
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// The single decision table for one journal observation.
fn next_step(
    current: Option<&Ownership>,
    own: Uuid,
    peer: Uuid,
    published: Option<&HandoffRequest>,
    bootstrap: bool,
) -> Step {
    match current {
        Some(Ownership::Active { instance, .. }) if *instance == own => Step::Serve,
        Some(Ownership::Active {
            instance,
            generation,
        }) if *instance == peer => match published {
            Some(request)
                if request.from == peer
                    && request.generation == *generation
                    && request.to == own =>
            {
                Step::Wait
            }
            _ => Step::Publish(*generation),
        },
        Some(Ownership::Active { .. }) => {
            Step::Blocked("the Server writer belongs to a third instance")
        }
        Some(Ownership::Released { successor, .. }) if *successor == own => Step::WaitForClaim,
        Some(Ownership::Released { .. }) => {
            Step::Blocked("the Server journal names another successor")
        }
        None if bootstrap => Step::WaitForClaim,
        None => Step::Blocked("no cooperative Server writer journal exists"),
    }
}

struct Recorder<'a> {
    root: &'a Path,
    pod_uid: &'a str,
    revision: &'a str,
    instance: Uuid,
    peer: Uuid,
}

impl Recorder<'_> {
    fn record(
        &self,
        outcome: ControllerOutcome,
        generation: Option<Uuid>,
        detail: Option<String>,
    ) -> Result<()> {
        let record = ControllerRecord {
            pod_uid: self.pod_uid.to_string(),
            revision: self.revision.to_string(),
            instance: self.instance,
            peer: self.peer,
            generation,
            outcome,
            detail,
        };
        runtime_handoff::publish_record(self.root, CONTROLLER_FILE, &record, MAX_RECORD_BYTES)
            .context("record handoff controller outcome")
    }
}

/// Run the controller from the arguments after `--handoff-controller`.
pub async fn run_from_args(args: &[String]) -> Result<()> {
    let args = parse_args(args, |name| std::env::var(name).ok())?;
    run(args).await
}

async fn run(args: ControllerArgs) -> Result<()> {
    let started = Instant::now();
    let deadline = started + args.timeout;
    let config = wait_for_config(&args.config_path, deadline).await?;
    let handoff = config
        .runtime_handoff
        .as_ref()
        .context("handoff controller requires [runtime_handoff]")?;
    let ingress = handoff
        .agent_ingress
        .as_ref()
        .context("handoff controller requires [runtime_handoff.agent_ingress]")?;
    anyhow::ensure!(
        !config.tls_cert_path.is_empty()
            && !config.tls_key_path.is_empty()
            && !config.auth_token.is_empty(),
        "cooperative handoff requires Server TLS and a Server token"
    );
    let own = Uuid::parse_str(&handoff.instance).context("invalid Server instance ID")?;
    let peer = Uuid::parse_str(&ingress.peer_instance).context("invalid peer instance ID")?;
    anyhow::ensure!(
        !own.is_nil() && !peer.is_nil() && own != peer,
        "invalid cooperative handoff instance pair"
    );
    let root = PathBuf::from(&config.image_build_dir);
    let warmup = warmup(ingress, &args)?;
    let recorder = Recorder {
        root: &root,
        pod_uid: &args.pod_uid,
        revision: &args.revision,
        instance: own,
        peer,
    };

    let mut published: Option<HandoffRequest> = None;
    let mut started_recorded = false;
    loop {
        if !root.is_dir() {
            if Instant::now() >= deadline {
                recorder.record(
                    ControllerOutcome::Blocked,
                    None,
                    Some(format!("build root {} does not exist", root.display())),
                )?;
                anyhow::bail!("handoff build root {} does not exist", root.display());
            }
            tokio::time::sleep(POLL).await;
            continue;
        }
        let current = read_ownership(&root).context("read Server writer journal")?;
        if matches!(
            current.as_ref(),
            Some(Ownership::Released { successor, .. }) if *successor == own
        ) {
            // The release already names this instance; a request left by an
            // earlier controller attempt can no longer be acted on.
            if let Some(previous) = published.take() {
                let _ = withdraw_request(&root, &previous);
            }
        }
        if !started_recorded {
            let generation = match &current {
                Some(Ownership::Active { generation, .. }) => Some(*generation),
                _ => None,
            };
            recorder.record(ControllerOutcome::Started, generation, None)?;
            started_recorded = true;
        }
        match next_step(
            current.as_ref(),
            own,
            peer,
            published.as_ref(),
            handoff.bootstrap,
        ) {
            Step::Serve => {
                return finish_serving(&recorder, &warmup, current.as_ref(), deadline).await;
            }
            Step::Publish(generation) => {
                if let Some(previous) = published.take() {
                    // A new owner generation superseded the request. Retract
                    // only our exact record; the owner ignores the rest.
                    let _ = withdraw_request(&root, &previous);
                }
                match warmup.probe_until(deadline).await {
                    Ok(()) => {}
                    Err(error) => {
                        // The journal may have moved while the probe retried
                        // (for example another controller's request released
                        // the incumbent). Re-observe before calling it an
                        // abort; dropping a committed release from the record
                        // would be a lie.
                        let still_pending = matches!(
                            read_ownership(&root).context("read Server writer journal")?,
                            Some(Ownership::Active {
                                instance,
                                generation: current,
                            }) if instance == peer && current == generation
                        );
                        if !still_pending {
                            continue;
                        }
                        recorder.record(
                            ControllerOutcome::AbortedWriterActive,
                            Some(generation),
                            Some(format!("candidate front door did not answer: {error:#}")),
                        )?;
                        warn!(
                            "handoff aborted before request: candidate front door did not answer: {error:#}"
                        );
                        return Ok(());
                    }
                }
                let request = HandoffRequest {
                    from: peer,
                    generation,
                    to: own,
                };
                runtime_handoff::publish_request(&root, &request)
                    .context("publish generation-bound handoff request")?;
                info!(
                    instance = %own,
                    peer = %peer,
                    %generation,
                    "published cooperative handoff request"
                );
                published = Some(request);
            }
            Step::Wait => {
                if Instant::now() >= deadline {
                    return finish_waiting(&recorder, &root, published.as_ref()).await;
                }
            }
            Step::WaitForClaim => {
                if Instant::now() >= deadline {
                    let detail = match current.as_ref() {
                        Some(Ownership::Released { successor, .. }) if *successor == own => {
                            "release is committed; the candidate Server has not claimed yet"
                        }
                        None => "bootstrap candidate has not claimed yet",
                        _ => "candidate has not claimed yet",
                    };
                    recorder.record(
                        ControllerOutcome::CommittedUnconfirmed,
                        None,
                        Some(detail.to_string()),
                    )?;
                    warn!("handoff not confirmed before deadline: {detail}");
                    return Ok(());
                }
            }
            Step::Blocked(reason) => {
                if let Some(request) = published.take() {
                    let _ = withdraw_request(&root, &request);
                }
                recorder.record(ControllerOutcome::Blocked, None, Some(reason.to_string()))?;
                anyhow::bail!("handoff controller blocked: {reason}");
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn finish_serving(
    recorder: &Recorder<'_>,
    warmup: &Warmup,
    current: Option<&Ownership>,
    deadline: Instant,
) -> Result<()> {
    let generation = match current {
        Some(Ownership::Active { generation, .. }) => Some(*generation),
        _ => None,
    };
    match warmup.probe_until(deadline).await {
        Ok(()) => {
            recorder.record(ControllerOutcome::Completed, generation, None)?;
            info!("handoff complete: candidate owns the writer and its front door answered");
        }
        Err(error) => {
            // Never exit non-zero once the journal names this instance: only a
            // positive release lets this identity claim again. The readiness
            // probe is the truthful report.
            recorder.record(
                ControllerOutcome::ActiveUnverified,
                generation,
                Some(format!("{error:#}")),
            )?;
            warn!("candidate owns the writer but its front door did not answer: {error:#}");
        }
    }
    Ok(())
}

async fn finish_waiting(
    recorder: &Recorder<'_>,
    root: &Path,
    published: Option<&HandoffRequest>,
) -> Result<()> {
    // Re-read at the deadline rather than trusting the observation that led
    // here: the incumbent may have released between that read and now, and a
    // committed release must never be reported as a retracted abort.
    let current = read_ownership(root).context("read Server writer journal")?;
    if let Some(request) = published {
        let still_owned_by_peer = matches!(
            current.as_ref(),
            Some(Ownership::Active { instance, generation })
                if *instance == request.from && *generation == request.generation
        );
        if still_owned_by_peer {
            let withdrawn = withdraw_request(root, request)
                .context("retract the generation-bound handoff request")?;
            recorder.record(
                ControllerOutcome::AbortedWriterActive,
                Some(request.generation),
                Some(format!(
                    "deadline reached before release; request {}",
                    if withdrawn {
                        "retracted"
                    } else {
                        "already changed"
                    }
                )),
            )?;
            warn!("handoff aborted before release; the incumbent keeps the writer");
            return Ok(());
        }
    }
    recorder.record(
        ControllerOutcome::CommittedUnconfirmed,
        None,
        Some("the journal left the incumbent before the deadline".to_string()),
    )?;
    warn!("handoff is committed or taken over; the journal stays authoritative");
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::fs;
    use std::net::TcpListener;

    use crate::image::BuildStore;
    use crate::runtime_handoff::{read_request, RouteSnapshot, RuntimeHandoff};
    use nession_common::config::RuntimeHandoffConfig;

    fn config(instance: &str, bootstrap: bool) -> RuntimeHandoffConfig {
        RuntimeHandoffConfig {
            instance: instance.to_string(),
            bootstrap,
            agent_ingress: None,
        }
    }

    fn active(instance: Uuid, generation: Uuid) -> Ownership {
        Ownership::Active {
            instance,
            generation,
        }
    }

    fn released(successor: Uuid) -> Ownership {
        Ownership::Released {
            successor,
            routes: RouteSnapshot::default(),
        }
    }

    #[test]
    fn a_candidate_waits_for_its_own_generation_bound_request_and_claim() {
        let own = Uuid::from_u128(2);
        let peer = Uuid::from_u128(1);
        let generation = Uuid::from_u128(11);
        let request = HandoffRequest {
            from: peer,
            generation,
            to: own,
        };
        assert_eq!(
            next_step(Some(&active(peer, generation)), own, peer, None, false),
            Step::Publish(generation)
        );
        assert_eq!(
            next_step(
                Some(&active(peer, generation)),
                own,
                peer,
                Some(&request),
                false
            ),
            Step::Wait
        );
        assert_eq!(
            next_step(
                Some(&active(peer, Uuid::from_u128(12))),
                own,
                peer,
                Some(&request),
                false
            ),
            Step::Publish(Uuid::from_u128(12))
        );
        assert_eq!(
            next_step(Some(&released(own)), own, peer, Some(&request), false),
            Step::WaitForClaim
        );
        assert_eq!(
            next_step(
                Some(&active(own, generation)),
                own,
                peer,
                Some(&request),
                false
            ),
            Step::Serve
        );
    }

    #[test]
    fn a_candidate_never_takes_over_a_third_writer_or_another_successor() {
        let own = Uuid::from_u128(2);
        let peer = Uuid::from_u128(1);
        let third = Uuid::from_u128(3);
        assert!(matches!(
            next_step(
                Some(&active(third, Uuid::from_u128(9))),
                own,
                peer,
                None,
                false
            ),
            Step::Blocked(_)
        ));
        assert!(matches!(
            next_step(Some(&released(third)), own, peer, None, false),
            Step::Blocked(_)
        ));
        assert!(matches!(
            next_step(None, own, peer, None, false),
            Step::Blocked(_)
        ));
        assert_eq!(next_step(None, own, peer, None, true), Step::WaitForClaim);
    }

    #[test]
    fn a_retracted_request_leaves_the_incumbent_active() {
        let dir = tempfile::tempdir().unwrap();
        let store = BuildStore::open(dir.path(), 4096).unwrap();
        let peer = Uuid::from_u128(1);
        let own = Uuid::from_u128(2);
        let owner = RuntimeHandoff::claim(&store, Some(&config(&peer.to_string(), true)))
            .unwrap()
            .unwrap();
        let request = HandoffRequest {
            from: peer,
            generation: owner.generation,
            to: own,
        };
        runtime_handoff::publish_request(dir.path(), &request).unwrap();
        assert_eq!(read_request(dir.path()).unwrap(), Some(request.clone()));
        assert!(withdraw_request(dir.path(), &request).unwrap());
        assert_eq!(read_request(dir.path()).unwrap(), None);
        assert_eq!(
            read_ownership(dir.path()).unwrap(),
            Some(Ownership::Active {
                instance: peer,
                generation: owner.generation,
            })
        );
    }

    #[test]
    fn an_unrelated_request_is_not_retracted() {
        let dir = tempfile::tempdir().unwrap();
        let own = Uuid::from_u128(2);
        let request = HandoffRequest {
            from: Uuid::from_u128(1),
            generation: Uuid::from_u128(7),
            to: own,
        };
        runtime_handoff::publish_request(dir.path(), &request).unwrap();
        let other = HandoffRequest {
            to: Uuid::from_u128(3),
            ..request
        };
        assert!(!withdraw_request(dir.path(), &other).unwrap());
        assert!(read_request(dir.path()).unwrap().is_some());
    }

    #[test]
    fn pinned_arguments_reject_partial_or_unsafe_identity() {
        let args = vec!["--config".to_string(), "c.toml".to_string()];
        let error = parse_args(&args, |_| None).unwrap_err();
        assert!(error.to_string().contains("NESSON_HANDOFF_INGRESS_CA"));

        let error = parse_args(&args, |name| match name {
            "NESSON_HANDOFF_INGRESS_CA" => Some("/ca.pem".to_string()),
            "NESSON_HANDOFF_INGRESS_SERVER_NAME" => Some("localhost".to_string()),
            "NESSON_HANDOFF_POD_UID" => Some("../../etc/passwd".to_string()),
            "NESSON_HANDOFF_REVISION" => Some("rev".to_string()),
            "NESSON_HANDOFF_TIMEOUT_SECS" => Some("10".to_string()),
            _ => None,
        })
        .unwrap_err();
        assert!(error.to_string().contains("pod UID"));

        let error = parse_args(&args, |name| match name {
            "NESSON_HANDOFF_INGRESS_CA" => Some("/ca.pem".to_string()),
            "NESSON_HANDOFF_INGRESS_SERVER_NAME" => Some("localhost".to_string()),
            "NESSON_HANDOFF_POD_UID" => Some("2c8a0f39-7a4a-4a8a-9f6e".to_string()),
            "NESSON_HANDOFF_REVISION" => Some("rev".to_string()),
            "NESSON_HANDOFF_TIMEOUT_SECS" => Some("0".to_string()),
            _ => None,
        })
        .unwrap_err();
        assert!(error.to_string().contains("timeout"));
    }

    #[test]
    fn an_unspecified_ingress_listener_is_probed_on_loopback() {
        assert_eq!(
            loopback("0.0.0.0:18081".parse().unwrap()),
            "127.0.0.1:18081".parse().unwrap()
        );
        assert_eq!(
            loopback("[::]:18081".parse().unwrap()),
            "[::1]:18081".parse().unwrap()
        );
    }

    /// A per-test CA plus leaf; nothing here is committed PEM material.
    fn write_tls_identity(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let mut leaf_params =
            rcgen::CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])
                .unwrap();
        leaf_params
            .extended_key_usages
            .push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let ca_pem = dir.join("unit-ca.pem");
        let server_pem = dir.join("unit-server.pem");
        let server_key = dir.join("unit-server.key");
        fs::write(&ca_pem, ca.pem()).unwrap();
        fs::write(&server_pem, format!("{}{}", leaf.pem(), ca.pem())).unwrap();
        fs::write(&server_key, leaf_key.serialize_pem()).unwrap();
        (ca_pem, server_pem, server_key)
    }

    /// Answer exactly one verified TLS handshake, as the candidate Agent
    /// ingress would while it forwards to the serving writer.
    fn spawn_tls_acceptor(listener: TcpListener, cert: &Path, key: &Path) {
        let cert_pem = fs::read(cert).unwrap();
        let certs = rustls_pemfile::certs(&mut cert_pem.as_slice())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key_pem = fs::read(key).unwrap();
        let key = rustls_pemfile::private_key(&mut key_pem.as_slice())
            .unwrap()
            .unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .unwrap(),
        );
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                if let Ok(connection) = rustls::ServerConnection::new(config) {
                    let mut tls = rustls::StreamOwned::new(connection, stream);
                    let mut buffer = [0_u8; 16];
                    let _ = std::io::Read::read(&mut tls, &mut buffer);
                }
            }
        });
    }

    fn write_controller_config(
        dir: &Path,
        build: &Path,
        listen: SocketAddr,
        own: Uuid,
        peer: Uuid,
    ) -> PathBuf {
        let path = dir.join("controller.toml");
        let config = format!(
            "listen_address = \"127.0.0.1:1\"\n\
             auth_token = \"handoff-unit-token\"\n\
             tls_cert_path = \"unused.pem\"\n\
             tls_key_path = \"unused.key\"\n\
             db_path = \"{}\"\n\
             image_blob_dir = \"{}\"\n\
             image_build_dir = \"{}\"\n\
             image_gc_interval_secs = 0\n\
             \n\
             [runtime_handoff]\n\
             instance = \"{own}\"\n\
             bootstrap = false\n\
             \n\
             [runtime_handoff.agent_ingress]\n\
             listen = \"{listen}\"\n\
             peer_instance = \"{peer}\"\n\
             peer_backend = \"127.0.0.1:1\"\n",
            dir.join("controller.db").display(),
            dir.join("blob").display(),
            build.display(),
        );
        fs::write(&path, config).unwrap();
        path
    }

    fn controller_args(config: PathBuf, ca: PathBuf, timeout: Duration) -> ControllerArgs {
        ControllerArgs {
            config_path: config,
            timeout,
            ingress_ca: ca,
            ingress_server_name: "localhost".to_string(),
            front_door: None,
            pod_uid: "5169-unit-pod".to_string(),
            revision: "rev-unit".to_string(),
        }
    }

    fn claim(build: &Path, instance: Uuid) -> (BuildStore, RuntimeHandoff) {
        let store = BuildStore::open(build, 4096).unwrap();
        let owner = RuntimeHandoff::claim(&store, Some(&config(&instance.to_string(), true)))
            .unwrap()
            .unwrap();
        (store, owner)
    }

    fn read_controller_record(root: &Path) -> serde_json::Value {
        let text = fs::read_to_string(root.join(CONTROLLER_FILE)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn active_instance(root: &Path) -> Option<Uuid> {
        match read_ownership(root).unwrap()? {
            Ownership::Active { instance, .. } => Some(instance),
            _ => None,
        }
    }

    fn closed_ingress() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }

    #[tokio::test]
    async fn a_candidate_without_a_reachable_ingress_aborts_and_keeps_the_incumbent() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let peer = Uuid::from_u128(0x5169_0000_0000_3001);
        let own = Uuid::from_u128(0x5169_0000_0000_3002);
        let (_store, _owner) = claim(&build, peer);
        let (ca, _cert, _key) = write_tls_identity(dir.path());
        let config = write_controller_config(dir.path(), &build, closed_ingress(), own, peer);

        run(controller_args(config, ca, Duration::from_secs(1)))
            .await
            .unwrap();

        let record = read_controller_record(&build);
        assert_eq!(record["outcome"], "aborted_writer_active");
        assert!(
            !build.join(".runtime-handoff-request.json").exists(),
            "the candidate must not publish a request it cannot serve"
        );
        assert_eq!(active_instance(&build), Some(peer));
    }

    #[tokio::test]
    async fn a_serving_candidate_records_completed_after_its_ingress_answers() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let own = Uuid::from_u128(0x5169_0000_0000_3003);
        let peer = Uuid::from_u128(0x5169_0000_0000_3004);
        let (_store, _owner) = claim(&build, own);
        let (ca, cert, key) = write_tls_identity(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        spawn_tls_acceptor(listener, &cert, &key);
        let config = write_controller_config(dir.path(), &build, address, own, peer);

        run(controller_args(config, ca, Duration::from_secs(5)))
            .await
            .unwrap();

        assert_eq!(read_controller_record(&build)["outcome"], "completed");
    }

    #[tokio::test]
    async fn a_published_request_is_retracted_when_the_owner_never_releases() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let peer = Uuid::from_u128(0x5169_0000_0000_3010);
        let own = Uuid::from_u128(0x5169_0000_0000_3011);
        let (_store, _owner) = claim(&build, peer);
        let (ca, cert, key) = write_tls_identity(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        spawn_tls_acceptor(listener, &cert, &key);
        let config = write_controller_config(dir.path(), &build, address, own, peer);

        run(controller_args(config, ca, Duration::from_secs(1)))
            .await
            .unwrap();

        assert_eq!(
            read_controller_record(&build)["outcome"],
            "aborted_writer_active"
        );
        assert!(
            !build.join(".runtime-handoff-request.json").exists(),
            "the controller must retract the exact request it published"
        );
        assert_eq!(active_instance(&build), Some(peer));
    }

    #[tokio::test]
    async fn a_third_party_writer_blocks_the_controller() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let third = Uuid::from_u128(0x5169_0000_0000_3005);
        let own = Uuid::from_u128(0x5169_0000_0000_3006);
        let peer = Uuid::from_u128(0x5169_0000_0000_3007);
        let (_store, _owner) = claim(&build, third);
        let (ca, _cert, _key) = write_tls_identity(dir.path());
        let config = write_controller_config(dir.path(), &build, closed_ingress(), own, peer);

        let error = run(controller_args(config, ca, Duration::from_secs(1)))
            .await
            .unwrap_err();

        assert!(error.to_string().contains("third instance"), "{error:#}");
        assert_eq!(read_controller_record(&build)["outcome"], "blocked");
        assert_eq!(active_instance(&build), Some(third));
    }

    #[tokio::test]
    async fn a_committed_release_is_never_rewritten_by_the_controller() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let peer = Uuid::from_u128(0x5169_0000_0000_3008);
        let own = Uuid::from_u128(0x5169_0000_0000_3009);
        let (store, owner) = claim(&build, peer);
        owner
            .release(&store, own, RouteSnapshot::default())
            .unwrap();
        let (ca, _cert, _key) = write_tls_identity(dir.path());
        let config = write_controller_config(dir.path(), &build, closed_ingress(), own, peer);

        run(controller_args(config, ca, Duration::from_secs(1)))
            .await
            .unwrap();

        assert_eq!(
            read_controller_record(&build)["outcome"],
            "committed_unconfirmed"
        );
        assert_eq!(
            read_ownership(&build).unwrap(),
            Some(released(own)),
            "a committed release must stay authoritative"
        );
        assert!(!build.join(".runtime-handoff-request.json").exists());
    }
}
