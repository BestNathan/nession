# Coding Agent Runtime integration standard implementation plan

> Execute the approved design in dependency order. Run each targeted regression before and after implementing its behavior.

The change delivers the provider-neutral runtime domain and its public integration seams under [#4949](https://github.com/BestNathan/nession/issues/4949). The [approved design](../specs/2026-12-04-coding-agent-runtime-standard-design.md) owns expected behavior. The existing Nession Agent, Protocol Kernel, MCP catalog and Session runtime remain the execution boundaries.

## 1. Domain, provider registry and query semantics

- [x] Add the `crates/nession-coding-agent` workspace member, common types in `src/model.rs`, an async provider contract in `src/provider.rs`, service queries in `src/service.rs` and history rules in `src/history.rs`. Use typed, separate Session, runtime and conversation references. Give provider observations explicit capability implementation, availability, binding and freshness states.
- [x] In `crates/nession-coding-agent/tests/contract.rs` first exercise two providers and reject a duplicate registration. Return the correct provider's observations without falling back when a capability is unsupported. Verify inactive history with missing timestamps, tied timestamps, filtered continuation, changed generation, and partial pages.
- [x] Run `cargo test -p nession-coding-agent --test contract` after each fixture and its implementation. Require exact page ordering and a typed stale-cursor result.

## 2. Mutation admission and terminal fixture

- [ ] Add guarded mutation methods to `src/service.rs` and bounded replay receipts in `src/replay.rs`. Obtain the Agent-owned Session admission before resolving current target evidence. Preserve and replay the same typed result for an identical in-flight or received request. A conflicting ID refuses before dispatch. Record an indeterminate attempt where a side effect may have occurred.
- [ ] Add terminal adapter configuration and action validation in `src/terminal.rs`. Compose literal Session input using the existing `SessionInputAction` contract. Connect only through the Agent's `crates/nession-agent/src/session/scoped_input.rs` and process discovery and capture owners.
- [ ] In `tests/contract.rs`, use a deterministic Session and provider port to count writes. Check stale scope/incarnation/runtime/conversation, startup, busy or dirty composer, competing writer, literal metacharacters and rejected control bytes, partial delivery, cancel, and preserving the shell on exit. Assert no invented history or accepted prompt after a PTY-only receipt.

## 3. Protocol Units and Agent dispatch

- [x] Add one `crates/nession-coding-agent/src/protocol/<unit>/v1.rs` per common operation. Declare exactly one descriptor per unit and version. Use top-level `session` for guarded mutations. Add the eight pairs of request/reply types to `crates/nession-protocol-codegen/src/catalog.rs` and prove registry coverage in `src/tests.rs` there.
- [x] Add the manifest-resolving Web transport plugin in `web/src/capabilities/coding-agent/CodingAgentPlugin.ts` and compose it in `web/src/app/useAppConnection.ts`. Its test verifies both dispatch on the advertised version and refusal on an older manifest.
- [x] Use `operation_request_id` for the caller’s replay ID and preserve the relay’s internal `request_id`.
- [ ] Wire the service instance in `crates/nession-agent/src/runtime.rs`. Adapt authorization and dispatch for relayed calls in `src/connection/server_client.rs` and direct calls in `src/server/websocket.rs`. Both paths must pass authenticated scope and reach the same admission and receipts; both verify that a foreign Agent or stale generation fails before provider dispatch. Reuse the existing Server relay, including the Agent registration generation.
- [ ] Run `just codegen` and `./gates/run protocol-integrity protocol-json-contract protocol-codegen-drift rust-test-route-contract`.

## 4. MCP Tool catalog and route parity

- [ ] Add one typed ToolHandler file per operation under `crates/nession-coding-agent/src/tools/` and contribute descriptors through `McpToolProvider`. Compose the provider in `crates/nession-agent/src/runtime.rs` using the same service instance as the protocol extension. Use the existing explicit owner argument and the canonical source-pinned catalog generated in `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`.
- [ ] Test structured results, output schema, older manifests, wrong Agent, offline route and stale registration across the embedded and standalone entry points. Assert that a transport timeout or late result neither duplicates the side effect nor claims success without evidence.

## 5. Exact-source evidence and delivery

- [ ] Put the SC-07 and SC-08 Cases in `e2e/acceptance/cases/4949/SC-07/` and `e2e/acceptance/cases/4949/SC-08/`. Use isolated CI for cross-route protocol/TUI tests. Record receipt identity, generation, write count and delivered/accepted distinction.
- [ ] Coordinate the SC-05 and SC-09 cases with [#4950](https://github.com/BestNathan/nession/issues/4950). The approved real native runtime must prove the same Thread across the TUI, App Server and common contract. Keep the staging acceptance pending until those receipts exist. Observe Claude and AGY regression results against the applicable code revisions.
- [ ] Run the relevant Rust, protocol, and routing Gates, then push the verified branch and submit the issue-linked PR to staging. Use merge-commit policy and the existing acceptance and promotion workflows.
