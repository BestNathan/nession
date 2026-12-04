---
title: "Coding Agent Runtime integration standard"
description: "Approved #4949 design for the Session-scoped Coding Agent service, provider-neutral Protocol Units and MCP Tools, and terminal adapter evidence boundaries"
topic: engineering
categories: ["architecture", "protocol", "agent", "session", "ownership", "integration"]
status: verified
created_at: 2026-12-04T02:39:34Z
updated_at: 2026-12-04T02:39:34Z
sources: ["https://github.com/BestNathan/nession/issues/4949", "https://github.com/BestNathan/nession/blob/dd97750d86e56f753c12abe17a717fe008ec0fd0/docs/superpowers/specs/2026-12-04-coding-agent-runtime-standard-design.md", "https://github.com/BestNathan/nession/issues/4950"]
---

# Coding Agent Runtime integration standard

## Decision

The #4949 design gives the owning Nession Agent one Coding Agent Service and a
provider-neutral Rust contract. WebSocket and MCP translate requests into that
same service through existing authorized routes. Provider adapters supply
native observations and actions. Session lifecycle, capture, and control leases
stay with the existing Session runtime.

The contract separates the Agent and Session, the Session incarnation, the
provider runtime instance, and the provider-scoped conversation. The top-level
`session` field keys mutation admission. The Agent verifies target identity,
readiness, and writer ownership before a side effect. A PTY write can prove
input dispatch. Provider evidence is required for acceptance, and conversation
readback can establish observed progress or completion.

## Context and evidence

The [reviewed design](https://github.com/BestNathan/nession/blob/dd97750d86e56f753c12abe17a717fe008ec0fd0/docs/superpowers/specs/2026-12-04-coding-agent-runtime-standard-design.md) records eight operations and
the evidence matrix. The terminal conformance fixture uses literal input and
the existing capture capability. Structured history is unsupported in that
fixture. Providers with authorized history can expose inactive conversations,
stable paging, and partial or unknown completeness.

- [MCP access layer](nession-mcp-access-layer-semantic-tool-ownership-and-protocol-versions.md)
  describes the owning Agent's Tool contributions and per-target compatibility.
- [Native Antigravity CLI extension](native-antigravity-cli-extension-and-transcript-contract.md)
  records the independent AGY integration used as a design reference.

## Limits and when to revisit

This article records the approved design. Implementation and acceptance are
tracked in [#4949](https://github.com/BestNathan/nession/issues/4949). [#4950](https://github.com/BestNathan/nession/issues/4950)
owns native Codex integration and the isolated TUI/App Server proof. Claude and
AGY keep their existing contracts for this phase. ACP is optional adapter
technology. Runtime evidence is still pending.
