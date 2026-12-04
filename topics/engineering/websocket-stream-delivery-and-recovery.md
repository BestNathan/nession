---
title: "WebSocket stream delivery and recovery"
description: "Stream-domain classification independent of protocol category: reliable ordered input, recoverable sequenced output, latest-state coalescence, per-stream windows, and session resource fences that reject stale input"
topic: engineering
categories: ["architecture", "websocket", "streaming", "terminal", "runtime", "recovery"]
status: candidate
created_at: 2026-11-24T12:47:00Z
updated_at: 2026-12-04T14:24:16Z
sources: ["https://github.com/BestNathan/nession/issues/4435", "https://github.com/BestNathan/nession/blob/ead4ef4cda05317b068661f439407763b4eafb25/docs/architecture/websocket-runtime.md", "https://github.com/BestNathan/nession/blob/6ee47ebac993847172ea1918f9daf125330dc4bf/crates/nession-agent/src/session/registry.rs", "https://github.com/BestNathan/nession/blob/6ee47ebac993847172ea1918f9daf125330dc4bf/crates/nession-agent/src/session/terminal/state.rs", "https://github.com/BestNathan/nession/blob/5deabd416c5db22c2b024c4d05f8c6cb67cc09cb/docs/architecture/websocket-runtime.md", "https://github.com/BestNathan/nession/blob/5deabd416c5db22c2b024c4d05f8c6cb67cc09cb/docs/design/design-system/patterns/connection-status.md"]
---

# WebSocket stream delivery and recovery

## Decision

Real-time data is classified by its **delivery contract**, independently of the
Protocol Kernel category:

| Stream class | Contract |
|---|---|
| reliable ordered input | loss-intolerant, ordered, never silently dropped, never blindly replayed (terminal keystrokes, resize) |
| recoverable sequenced output | gaps are detected and recovered through the provider's existing sequence/checkpoint and replay path (terminal bytes, logs) |
| latest-state | the newest value for one compatible incarnation/key replaces older pending values; a value from a different incarnation resyncs instead of merging |

Per-stream admission has its own finite frame/byte window and per-runtime
budget, separate from general request permits. A slow subscriber is isolated;
overflow is an explicit refusal or connection recovery using the existing
sequence/ACK semantics, not a silent truncation. Stream bookkeeping such as the
terminal input ACK is flow control for its exchange and shares the reply's
ordering, so a client reading in order never sees the previous cursor.

The **Session owner** (the Agent's `SessionRegistry`) remains the only writable
Session owner. Kill/create, control-lease transfer, sandbox/pane transition and
resize ordering are resource fences: stale epoch/generation/lease input is
refused at admission and re-checked around the backend write, and a replacement
Session never inherits the old stream's input.

The Relay is a forwarding adapter: it does not synthesize the Agent's
subscriber generation, stream epoch, control generation or frontier. Input
batching and order are preserved; output and progress are forwarded unchanged;
a forged Server receipt from the Agent is dropped.

### Browser Session route recovery

The browser owns candidate selection and the foreground deadline. Current Agent
inventory gives candidates their identity, and current-network observations can
rank untried routes. A healthy P2P or Relay retains its subscription across
ranking changes. Explicit P2P selects a pinned address and explicit Relay uses
the Server route.

An Agent must advertise safe auth-only preparation before Auto can race
addresses. The prepared sockets carry no terminal or file operations. One
winner commits the Session. For Relay the browser waits for Agent-origin proof
on the physical Server connection that sent the begin. An ambiguous commit
keeps later commits fenced until the original peer confirms retirement. The
Session's existing bootstrap, replay and parser proof establish usable output
and the current control lease governs input.

The [Session route implementation and acceptance record][session-route-issue]
track exact-source proof. The controlled timing fixture measures confirmed
attach and verified parser output separately. Browser rendering and input use
source-aligned Staging Cases. Production latency has no measurement in this
record.

[session-route-issue]: https://github.com/BestNathan/nession/issues/4991

## Evidence

- Approved design and Success Criteria: [Issue #4435](https://github.com/BestNathan/nession/issues/4435).
- Prior stream contract remains authoritative for epoch/sequence/ACK/replay and
  the terminal parser progress path; see
  [Terminal parser progress and exception reconciliation](../terminal/terminal-parser-progress-and-exception-reconciliation.md).
- Current delivered code (before this classification package merged): Agent
  terminal state/replay in `session/terminal/state.rs`, lease/epoch admission
  in `session/registry.rs`, and the browser `StreamReconciler` cursor.

## Related knowledge

- [Nession WebSocket runtime architecture and message dispatch](nession-websocket-runtime-architecture-and-message-dispatch.md)
- [WebSocket execution budgets and backpressure](websocket-execution-budgets-and-backpressure.md)
- [WebSocket runtime observability and reliability](websocket-runtime-observability-and-reliability.md)
- [Terminal parser progress and exception reconciliation](../terminal/terminal-parser-progress-and-exception-reconciliation.md)
- [Session Activity ownership](session-activity-ownership.md)

## Limits / when to revisit

- This article records the **approved target** for stream classification; the
  implementation package was still in review when it was written. Treat the
  current code and its tests as the delivered behavior until the target lands.
- There is no universal replay database and no blanket lossy queue. A provider
  that cannot replay must not be described as recoverable output.
