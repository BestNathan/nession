---
title: "Coding Agent Runtime integration standard"
description: "Standard Coding Agent operations, authorized persistent history and Session control fences"
topic: engineering
categories: ["architecture", "protocol", "agent", "session", "ownership", "integration"]
status: verified
created_at: 2026-12-04T02:39:34Z
updated_at: 2026-12-16T13:48:08Z
sources: ["https://github.com/BestNathan/nession/issues/5093", "https://github.com/BestNathan/nession/issues/5094", "https://github.com/BestNathan/nession/blob/3dd1a2c04dbcbe039a1ab8586658a7219fcf1a7e/docs/architecture/coding-agent.md"]
---

# Coding Agent Runtime integration standard

## Decision

The owning Nession Agent composes the shared Coding Agent service through a
registry of adapter IDs and display names. Registration and listing read
metadata. Each adapter implements the standard operations and reports
Unsupported for an operation it cannot perform. Provider product versions and
capability declarations have no role in admission.

Session incarnation, process instance and a verified conversation binding
fence control. The existing mutation lane and adapter writer boundary own
admission. A literal PTY write establishes dispatch. Acceptance needs native
provider evidence. An uncertain write requires reconciliation before a new
submission.

## History and transport

The owning Agent resolves a durable storage namespace from a default profile,
a Session context, or an authorized opaque scope ID. History can outlive the
runtime and service process. The adapter reads authoritative provider records
and supplies native identities, stable pagination and completeness.

WebSocket and MCP use the same service. The Protocol Kernel versions the
registry and history wire contracts separately from provider software. Version
1 remains readable through transport projections. The current v2 contracts
address history without a Runtime.

- [MCP access layer](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md)
  records tool ownership and Protocol Kernel compatibility.
- [Native Antigravity CLI extension](native-antigravity-cli-extension-and-transcript-contract.md)
  describes the independent AGY integration.

## Codex native discovery and history

The implementation is recorded in [PR #5402](https://github.com/BestNathan/nession/pull/5402).
The native Case receipts are tracked in the owning Issue.

Codex uses the executable and storage configuration inherited by a new
window in the addressed native Session. The provider registers independently
of installed CLI versions and reports launch failures at the operation.

Status observes live pane membership and native process start identity.
A manually started TUI can be visible with unknown activity and an unbound
conversation. The same surviving process remains observable across service
recreation. A replacement process receives a new runtime reference. Native
control requires an endpoint and exact thread the Agent can verify.

Managed terminal and remote control use the same private App Server and
native Thread. An identity-fenced Session claim preserves managed writer
ownership across Agent recreation. Submit requires a verified idle Thread. Terminal input can
race the native RPC readiness observation. Cancellation is observed through
native state, and exit preserves the original Session and Codex storage.

The owning Agent authorizes an opaque storage scope for the Codex home.
Native rollout inventory and ordered messages can be read independently of
the executable, Session and App Server. Resume names an exact stored native
conversation and verifies the restored identity. Unknown or incomplete
rollout data remains explicit. Managed Sandbox launch and native attachment
to a user-owned TUI require further execution and authority evidence.

## Evidence and limits

The provider contract and initial transport evidence are tracked in
[#5093](https://github.com/BestNathan/nession/issues/5093). The Codex implementation
and current verification are tracked in [#5094](https://github.com/BestNathan/nession/issues/5094) and the
[exact-source Coding Agent architecture](https://github.com/BestNathan/nession/blob/3dd1a2c04dbcbe039a1ab8586658a7219fcf1a7e/docs/architecture/coding-agent.md).
Claude and AGY retain their existing contracts. [#4949](https://github.com/BestNathan/nession/issues/4949)
and [#4950](https://github.com/BestNathan/nession/issues/4950) retain the original
delivery evidence.
