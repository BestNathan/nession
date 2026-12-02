//! Bounded in-flight coalescing for identical Git reads (#4456).
//!
//! A burst of identical reads — the same target, execution context, unit,
//! version and parameters — is one repository question, so the Agent answers it
//! once and lets the callers share the answer. This is **not** a cache: nothing
//! survives the flight, so the next request re-reads the live repository. It is
//! the difference between "two clients refreshed at once" costing one status
//! scan or two.
//!
//! ## Identity
//!
//! The caller supplies the key. It must include everything that makes two reads
//! non-identical: the resolved working directory, the environment fingerprint
//! (credential scope included), the unit, its contract version and the
//! normalized parameters. The coalescer treats the key as opaque and never
//! shares an answer across two keys.
//!
//! ## Lifetime
//!
//! The registry holds a `WeakShared`: the producer's future runs while any
//! caller (including a later duplicate) is awaiting it. If every caller
//! disconnects, the future is dropped and its Git permits are released; the
//! dead weak entry is either pruned or replaced by the next producer. A flight
//! can therefore never be revived long after it started, and no result is
//! persisted.
//!
//! The registry is bounded. At the bound, a new key runs uncoalesced rather
//! than evicting a flight another caller is waiting on.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::{BoxFuture, Shared, WeakShared};
use futures_util::FutureExt;
use serde_json::Value;

use crate::telemetry::{GitLayer, GitTelemetry, NoopTelemetry};

/// The maximum number of concurrent in-flight read groups.
pub const MAX_IN_FLIGHT_READS: usize = 128;

pub struct ReadCoalescer {
    flights: Mutex<HashMap<String, WeakShared<BoxFuture<'static, Value>>>>,
    joined: AtomicU64,
    /// Observation hook for the Agent-layer coalescing metric (#4459).
    telemetry: Mutex<Arc<dyn GitTelemetry>>,
}

impl Default for ReadCoalescer {
    fn default() -> Self {
        Self {
            flights: Mutex::new(HashMap::new()),
            joined: AtomicU64::new(0),
            telemetry: Mutex::new(Arc::new(NoopTelemetry)),
        }
    }
}

enum Role {
    Join(Shared<BoxFuture<'static, Value>>),
    Produce {
        shared: Shared<BoxFuture<'static, Value>>,
        tracked: bool,
    },
}

impl ReadCoalescer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach the Agent's metric adapter (#4459).
    pub fn set_telemetry(&self, telemetry: Arc<dyn GitTelemetry>) {
        *self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = telemetry;
    }

    fn telemetry(&self) -> Arc<dyn GitTelemetry> {
        Arc::clone(
            &self
                .telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Run `work` once for `key` while the flight is current, and share its
    /// answer with every caller that arrives during it.
    pub async fn coalesce<F, Fut>(&self, key: String, work: F) -> Value
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Value> + Send + 'static,
    {
        let role = {
            let mut flights = self
                .flights
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match flights.get(&key).and_then(WeakShared::upgrade) {
                Some(shared) => Role::Join(shared),
                None => {
                    // The work future is constructed but not polled while the
                    // lock is held; this reserves the key atomically so two
                    // producers cannot both start.
                    let shared = work().boxed().shared();
                    if flights.len() >= MAX_IN_FLIGHT_READS {
                        flights.retain(|_, weak| weak.upgrade().is_some());
                    }
                    let tracked = match shared.downgrade() {
                        Some(weak) if flights.len() < MAX_IN_FLIGHT_READS => {
                            flights.insert(key.clone(), weak);
                            true
                        }
                        _ => false,
                    };
                    Role::Produce { shared, tracked }
                }
            }
        };

        match role {
            Role::Join(shared) => {
                self.joined.fetch_add(1, Ordering::Relaxed);
                self.telemetry().query_coalesced(GitLayer::Agent);
                shared.await
            }
            Role::Produce { shared, tracked } => {
                let value = shared.await;
                if tracked {
                    let mut flights = self
                        .flights
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    flights.remove(&key);
                }
                value
            }
        }
    }

    /// How many callers have joined an in-flight read instead of executing.
    pub fn joined(&self) -> u64 {
        self.joined.load(Ordering::Relaxed)
    }

    /// How many read groups are currently in flight.
    pub fn in_flight(&self) -> usize {
        let mut flights = self
            .flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        flights.retain(|_, weak| weak.upgrade().is_some());
        flights.len()
    }
}

/// A canonical JSON spelling for coalescing keys.
///
/// `serde_json::Map` may preserve insertion order depending on features, and
/// two clients can spell the same object with different key order. Sorting keys
/// recursively makes "identical parameters" independent of that spelling.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort_unstable();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    let name = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string());
                    format!("{name}:{}", canonical_json(&object[key]))
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let fields: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", fields.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use tokio::sync::Barrier;

    fn json(value: &str) -> Value {
        serde_json::from_str(value).unwrap()
    }

    #[tokio::test]
    async fn concurrent_callers_of_one_key_share_one_execution() {
        let coalescer = Arc::new(ReadCoalescer::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(9));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let coalescer = Arc::clone(&coalescer);
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                coalescer
                    .coalesce("same-key".to_string(), move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        json("{\"answer\":1}")
                    })
                    .await
            }));
        }
        barrier.wait().await;
        for task in tasks {
            assert_eq!(task.await.unwrap()["answer"], 1);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(coalescer.joined(), 7);
        assert_eq!(coalescer.in_flight(), 0);
    }

    #[tokio::test]
    async fn different_keys_never_share_an_answer() {
        let coalescer = Arc::new(ReadCoalescer::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let first = coalescer.clone();
        let second = coalescer.clone();
        let first_calls = Arc::clone(&calls);
        let second_calls = Arc::clone(&calls);
        let a = tokio::spawn(async move {
            first
                .coalesce("a".to_string(), move || async move {
                    first_calls.fetch_add(1, Ordering::SeqCst);
                    json("{\"key\":\"a\"}")
                })
                .await
        });
        let b = tokio::spawn(async move {
            second
                .coalesce("b".to_string(), move || async move {
                    second_calls.fetch_add(1, Ordering::SeqCst);
                    json("{\"key\":\"b\"}")
                })
                .await
        });
        assert_eq!(a.await.unwrap()["key"], "a");
        assert_eq!(b.await.unwrap()["key"], "b");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_finished_flight_is_not_a_cache() {
        let coalescer = ReadCoalescer::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let first_calls = Arc::clone(&calls);
        let first = coalescer
            .coalesce("key".to_string(), move || async move {
                first_calls.fetch_add(1, Ordering::SeqCst);
                json("{\"n\":1}")
            })
            .await;
        let second_calls = Arc::clone(&calls);
        let second = coalescer
            .coalesce("key".to_string(), move || async move {
                second_calls.fetch_add(1, Ordering::SeqCst);
                json("{\"n\":2}")
            })
            .await;
        assert_eq!(first["n"], 1);
        assert_eq!(second["n"], 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_cancelled_flight_is_not_revived_for_a_later_caller() {
        let coalescer = Arc::new(ReadCoalescer::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let producer = {
            let coalescer = Arc::clone(&coalescer);
            tokio::spawn(async move {
                coalescer
                    .coalesce("key".to_string(), move || async move {
                        let _ = started_tx.send(());
                        // Long enough that the test can cancel the only caller.
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        json("{\"stale\":true}")
                    })
                    .await
            })
        };
        started_rx.await.unwrap();
        producer.abort();
        let _ = producer.await;

        let calls = Arc::new(AtomicUsize::new(0));
        let fresh_calls = Arc::clone(&calls);
        let fresh = coalescer
            .coalesce("key".to_string(), move || async move {
                fresh_calls.fetch_add(1, Ordering::SeqCst);
                json("{\"stale\":false}")
            })
            .await;
        assert_eq!(fresh["stale"], false);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[derive(Default)]
    struct CaptureCoalescing {
        layers: std::sync::Mutex<Vec<GitLayer>>,
    }

    impl GitTelemetry for CaptureCoalescing {
        fn query_coalesced(&self, layer: GitLayer) {
            self.layers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(layer);
        }
    }

    #[tokio::test]
    async fn a_joined_read_is_reported_as_an_agent_layer_coalescence() {
        let capture = Arc::new(CaptureCoalescing::default());
        let coalescer = Arc::new(ReadCoalescer::new());
        coalescer.set_telemetry(capture.clone());
        let first = {
            let coalescer = Arc::clone(&coalescer);
            tokio::spawn(async move {
                coalescer
                    .coalesce("key".to_string(), move || async move {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        json("{\"ok\":true}")
                    })
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        let second = coalescer
            .coalesce("key".to_string(), || async { json("{}") })
            .await;
        assert_eq!(second["ok"], true);
        let _ = first.await.expect("producer joins");
        assert_eq!(
            *capture
                .layers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![GitLayer::Agent]
        );
    }

    #[test]
    fn canonical_json_is_independent_of_object_key_order() {
        assert_eq!(
            canonical_json(&json("{\"b\":2,\"a\":{\"d\":4,\"c\":3}}")),
            canonical_json(&json("{\"a\":{\"c\":3,\"d\":4},\"b\":2}"))
        );
        assert_ne!(
            canonical_json(&json("{\"a\":1}")),
            canonical_json(&json("{\"a\":2}"))
        );
    }
}
