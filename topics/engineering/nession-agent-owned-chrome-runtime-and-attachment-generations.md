---
title: "Nession Agent-owned Chrome runtime and attachment generations"
description: "Managed Chrome profile ownership, opaque Agent-scoped generations and the authorized external attachment boundary"
topic: engineering
categories: ["architecture", "browser", "agent", "lifecycle", "ownership"]
status: candidate
created_at: 2026-12-16T12:56:12Z
updated_at: 2026-12-16T12:56:12Z
sources: ["https://github.com/BestNathan/nession/issues/5307", "https://github.com/BestNathan/nession/pull/5397", "https://github.com/BestNathan/nession/blob/5da328e853ac8fb36128fd5d2379c5320e454f84/docs/architecture/chrome-runtime.md"]
---

# Nession Agent-owned Chrome runtime and attachment generations

## Decision

Chrome belongs to the Agent as a contextual capability. One durable Agent-scoped
Chrome ID represents each managed instance or explicitly paired external
profile. A new launch or attachment receives a new instance generation.
Lifecycle mutations and adapter inventory updates are fenced by that
generation. Opaque tab handles belong to the authorized inventory of a single
external attachment. Replacing or detaching an attachment withdraws its
inventory.

## Managed process and profile ownership

The host allocates the Chrome extension’s private storage. Managed Chrome
uses a configured browser executable, an independent profile and a private
DevTools pipe with the browser sandbox enabled. Persistent profiles survive
stop. Ephemeral profiles are cleaned after confirmed exit. A live child
handle supplies signal authority. An unverifiable recovered launch blocks
restart or purge. External disconnect withdraws local authorization while the
user’s Chrome remains open.

## Evidence and limits

PR #5397 pins the runtime and protocol source. A disposable macOS fixture
started two sandboxed Chrome processes and confirmed process separation,
persistent profile retention and ephemeral cleanup. The approved Linux
sandbox and trusted acceptance receipts remain pending. The pairing transport,
local approval and Chrome popup belong to #5308.

Related knowledge:

- [Nession runtime directories and daemon process state ownership](nession-runtime-directories-and-daemon-process-state-ownership.md) describes the Agent installation’s process-state boundary.
