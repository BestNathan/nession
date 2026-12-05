# Codex Provider Implementation Plan

> **For agentic workers:** Use the existing Nession development, acceptance and verification workflows. Steps use checkboxes for tracking.

**Goal:** Deliver the native Codex flow described in the approved #4950 scope with busy preflight and unchanged common wire contracts.

**Architecture:** Add a provider-owned native App Server adapter. The Agent implements its Session host port with the existing tmux SDK and observed Session context.

**Tech Stack:** Rust, Tokio, Unix-domain WebSocket, Codex 0.173.0, Nession Case runner.

---

- [ ] Start with tests for mapping native active and waiting status to Conflict and for a failed or unknown status refusing writes. Exercise exact native identifiers and an idle submission that returns one native turn receipt.
- [ ] Implement bounded JSON-RPC for `initialize`, `thread/loaded/list`, `thread/read`, `thread/turns/list`, `turn/start` and `turn/interrupt`. Separate failures before a write from ambiguous timeouts after it.
- [ ] Implement the provider lifecycle and typed projections in `crates/nession-codex`. A new TUI binds one native loaded Thread; an explicit resume must match a verified conversation. Closing the TUI preserves the existing shell and managed server.
- [ ] Implement the Agent-side launch and observation port in `crates/nession-agent`. Reuse the Session Manager's private tmux SDK, verify window ownership and reject unproven Sandbox contexts. Register the provider once in Agent runtime composition.
- [ ] Run provider tests, focused Agent and workspace compile checks, Protocol Kernel and applicable quality Gates. Run an isolated staging Case with the real version-pinned binary and loopback model. Keep the atomic concurrent-writer criterion pending where the observation-only preflight cannot prove it.
