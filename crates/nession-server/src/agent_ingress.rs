//! A TLS-transparent Agent ingress bound to the cooperative writer journal.
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use nession_common::config::{AgentIngressConfig, RuntimeHandoffConfig, ServerConfig};
use nession_common::readiness::Readiness;
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::image::builds::BuildRootBusy;
use crate::runtime_handoff::{read_ownership, Ownership};
use crate::server::WebSocketServer;

/// Transparent transport to the sole active writer, with a separately
/// configured listener for Agent traffic. The end-to-end Server TLS
/// connection is owned by the Agent and runtime, not terminated here.
#[derive(Clone)]
pub(crate) struct AgentIngress {
    root: PathBuf,
    own: Uuid,
    backend: SocketAddr,
    peer: Uuid,
    peer_backend: SocketAddr,
}

impl AgentIngress {
    pub(crate) async fn new(
        config: &ServerConfig,
        handoff: &RuntimeHandoffConfig,
        ingress: &AgentIngressConfig,
    ) -> Result<Self> {
        anyhow::ensure!(
            !config.tls_cert_path.is_empty()
                && !config.tls_key_path.is_empty()
                && !config.auth_token.is_empty(),
            "cooperative Agent ingress requires TLS and a Server token"
        );
        let mut backend: SocketAddr = config
            .listen_address
            .parse()
            .context("invalid local Server backend")?;
        anyhow::ensure!(
            backend.port() != 0 && backend.port() != ingress.listen.port(),
            "Agent ingress and Server runtime require distinct fixed ports"
        );
        if backend.ip().is_unspecified() {
            backend.set_ip(match backend.ip() {
                std::net::IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                std::net::IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            });
        }
        let own = Uuid::parse_str(&handoff.instance).context("invalid local instance ID")?;
        let peer = Uuid::parse_str(&ingress.peer_instance).context("invalid peer instance ID")?;
        anyhow::ensure!(
            own != peer && !own.is_nil() && !peer.is_nil(),
            "invalid cooperative Agent ingress peer"
        );
        // Resolve the pinned peer backend once, before binding the listener.
        // A stable Service name is the deployment's routing pin; an address
        // that does not resolve fails startup instead of silently dropping
        // reconnects later.
        let peer_backend = tokio::net::lookup_host(ingress.peer_backend.trim())
            .await
            .with_context(|| {
                format!(
                    "resolve cooperative Agent ingress peer backend {:?}",
                    ingress.peer_backend
                )
            })?
            .next()
            .context("cooperative Agent ingress peer backend resolved to no address")?;
        anyhow::ensure!(
            peer_backend.port() != 0 && !peer_backend.ip().is_unspecified(),
            "invalid cooperative Agent ingress peer backend"
        );
        Ok(Self {
            root: PathBuf::from(&config.image_build_dir),
            own,
            backend,
            peer,
            peer_backend,
        })
    }

    fn current(&self) -> Result<Option<Ownership>> {
        read_ownership(&self.root)
    }

    fn destination(&self) -> Result<Option<SocketAddr>> {
        Ok(match self.current()? {
            Some(Ownership::Active { instance, .. }) if instance == self.own => Some(self.backend),
            Some(Ownership::Active { instance, .. }) if instance == self.peer => {
                Some(self.peer_backend)
            }
            // A committed release outlives the winner's writer startup. Until
            // the successor serves locally, keep forwarding to it so a client
            // that reconnects through the retiring ingress is not dropped.
            Some(Ownership::Released { successor, .. }) if successor == self.own => {
                Some(self.backend)
            }
            Some(Ownership::Released { successor, .. }) if successor == self.peer => {
                Some(self.peer_backend)
            }
            _ => None,
        })
    }

    async fn serve(self, listener: TcpListener) -> Result<()> {
        let mut streams = tokio::task::JoinSet::new();
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(512));
        loop {
            tokio::select! {
                _ = streams.join_next(), if !streams.is_empty() => {}
                accepted = listener.accept() => {
                    let (mut client, _) = accepted.context("accept cooperative Agent ingress")?;
                    let Ok(permit) = permits.clone().try_acquire_owned() else {
                        continue;
                    };
                    // The shared journal is read for each new connection. There is
                    // no retry after dispatch and existing sockets never move.
                    let ingress = self.clone();
                    streams.spawn(async move {
                        let _permit = permit;
                        let destination = tokio::task::spawn_blocking(move || ingress.destination()).await;
                        let Ok(Ok(Some(destination))) = destination else { return; };
                        if let Ok(Ok(mut runtime)) = tokio::time::timeout(
                            Duration::from_secs(3), TcpStream::connect(destination)
                        ).await {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut runtime).await;
                        }
                    });
                }
            }
        }
    }

    async fn run_writers(
        &self,
        config: ServerConfig,
        ready: Readiness,
        stop: &CancellationToken,
        bootstrap: bool,
    ) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Ok(()),
                _ = tick.tick() => {}
            }
            let root = self.root.clone();
            let current = tokio::task::spawn_blocking(move || read_ownership(&root))
                .await
                .context("read Server writer journal task")??;
            match current {
                None if bootstrap => {}
                Some(Ownership::Released { successor, .. }) if successor == self.own => {}
                _ => continue,
            }
            let mut server = match WebSocketServer::open(config.clone()).await {
                Ok(server) => server,
                Err(error) if error.is::<BuildRootBusy>() => continue,
                Err(error) => return Err(error),
            };
            server
                .run_until(ready.clone(), async {
                    stop.cancelled().await;
                    Ok(())
                })
                .await?;
        }
    }

    pub(crate) async fn run(
        &self,
        config: ServerConfig,
        ready: Readiness,
        shutdown: impl std::future::Future<Output = Result<()>>,
    ) -> Result<()> {
        let options = config
            .runtime_handoff
            .as_ref()
            .context("missing runtime handoff configuration")?;
        let ingress = options
            .agent_ingress
            .as_ref()
            .context("missing cooperative Agent ingress")?;
        let listener = TcpListener::bind(ingress.listen)
            .await
            .context("bind cooperative Agent ingress")?;
        let stop = CancellationToken::new();
        let writers = self.run_writers(config.clone(), ready, &stop, options.bootstrap);
        let forwarding = self.clone().serve(listener);
        tokio::pin!(writers, forwarding, shutdown);
        tokio::select! {
            result = &mut writers => result,
            result = &mut forwarding => {
                stop.cancel();
                writers.await?;
                result
            }
            result = &mut shutdown => {
                stop.cancel();
                writers.await?;
                result
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::BuildStore;
    use crate::runtime_handoff::{RouteSnapshot, RuntimeHandoff};
    #[tokio::test]
    async fn both_agent_ingresses_follow_only_the_durable_writer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let test_store = BuildStore::open(dir.path(), 4096).unwrap();
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let first_backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second_backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first_address = first_backend.local_addr().unwrap();
        let second_address = second_backend.local_addr().unwrap();
        for (backend, marker) in [(first_backend, 1), (second_backend, 2)] {
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = backend.accept().await {
                    let mut data = [0];
                    stream.read_exact(&mut data).await.unwrap();
                    stream.write_all(&[marker, data[0]]).await.unwrap();
                }
            });
        }
        let ingress_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ingress_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = ingress_a.local_addr().unwrap();
        let addr_b = ingress_b.local_addr().unwrap();
        let journal = dir.path().to_path_buf();
        let gateway_a = tokio::spawn(
            AgentIngress {
                root: journal.clone(),
                own: first,
                backend: first_address,
                peer: second,
                peer_backend: second_address,
            }
            .serve(ingress_a),
        );
        let gateway_b = tokio::spawn(
            AgentIngress {
                root: journal,
                own: second,
                backend: second_address,
                peer: first,
                peer_backend: first_address,
            }
            .serve(ingress_b),
        );
        let exchange = |address| async move {
            let mut stream = TcpStream::connect(address).await.unwrap();
            let _ = stream.write_all(&[42]).await;
            let mut data = Vec::new();
            let _ = stream.read_to_end(&mut data).await;
            data
        };
        let owner = RuntimeHandoff::claim(
            &test_store,
            Some(&RuntimeHandoffConfig {
                instance: first.to_string(),
                bootstrap: true,
                agent_ingress: None,
            }),
        )
        .unwrap()
        .unwrap();
        for address in [addr_a, addr_b] {
            assert_eq!(exchange(address).await, [1, 42]);
        }
        owner
            .release(&test_store, second, RouteSnapshot::default())
            .unwrap();
        // The release names the successor, so both ingresses keep serving:
        // the retiring one forwards to the nominated backend until the
        // successor's writer is open, and the successor already owns the route.
        for address in [addr_a, addr_b] {
            assert_eq!(exchange(address).await, [2, 42]);
        }
        RuntimeHandoff::claim(
            &test_store,
            Some(&RuntimeHandoffConfig {
                instance: second.to_string(),
                bootstrap: false,
                agent_ingress: None,
            }),
        )
        .unwrap()
        .unwrap();
        for address in [addr_a, addr_b] {
            assert_eq!(exchange(address).await, [2, 42]);
        }
        gateway_a.abort();
        gateway_b.abort();
    }
}
