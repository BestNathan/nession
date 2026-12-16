---
title: "Coding Agent Runtime integration standard"
description: "Standard Coding Agent operations, authorized persistent history and Session control fences"
topic: engineering
categories: ["architecture", "protocol", "agent", "session", "ownership", "integration"]
status: verified
created_at: 2026-12-04T02:39:34Z
updated_at: 2026-12-16T09:07:10Z
sources: ["https://github.com/BestNathan/nession/issues/5093", "https://github.com/BestNathan/nession/blob/71adc999ae98e92c2c2723cc02a6aa850c321398/docs/architecture/coding-agent.md"]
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

## Evidence and limits

The current architecture and implementation are tracked in
[#5093](https://github.com/BestNathan/nession/issues/5093). The isolated fixture
uses authorized test storage and exercises the same service over direct and
relayed WebSocket and the existing MCP routes. The concrete Codex storage
authority and native discovery belong to
[#5094](https://github.com/BestNathan/nession/issues/5094). Claude and AGY keep
their existing contracts. [#4949](https://github.com/BestNathan/nession/issues/4949)
and [#4950](https://github.com/BestNathan/nession/issues/4950) retain the original
delivery evidence.
