---
name: nession-claude
description: How the Claude capability reaches an MCP client — extension-contributed Tools that always name their owning Agent, how to discover them, why Tool schemas are authoritative, the stable success and error shape, and how to read this Skill bundle over skills/list, skills/get and resources/read.
---

# MCP surface

This capability is **not a separate MCP server**. Its Tools and this Skill ride the
one Nession MCP endpoint at `POST /mcp` (`DEFAULT_PATH` in
`crates/nession-mcp/src/protocol.rs`), beside the seventeen baseline Tools, under the
same protocol, authentication, deadlines and result shape.

## Hosting modes

| Mode | What happens to a `nession_claude_*` call |
|---|---|
| Agent-embedded | the Agent executes it in its own catalog and refuses any other `agent_id` |
| Server-embedded | the Server brokers it over `agent.mcp.tool.call` to exactly the named Agent |
| Standalone, Server routing (default) | same, after the Server registry confirms that Agent is online |
| Standalone, explicit direct-Agent | the one configured Agent's P2P endpoint; another `agent_id` is refused, never redirected |

Authentication: every request carries `Authorization: Bearer <token>` unless the
standalone host explicitly opted into `?token=`. Missing, malformed or wrong
credentials get `401` with `WWW-Authenticate: Bearer` and no diagnostic body. The
inbound token is verified by the hosting endpoint and never forwarded to a backend;
no Tool schema, argument, result or log carries a token.

Two protocol revisions are claimed: `2026-07-28` (stateless; every request declares
version, client identity and capabilities in `_meta`) and `2025-03-26` (legacy
`initialize` handshake plus `Mcp-Session-Id`).

## Tools are contributed, and they name their owner

The provider is `claude-code` (`crates/nession-claude-code/src/tools/mod.rs`). It
contributes exactly six Tools, each one flat file named after the Tool:

| Tool | Argument fields it accepts |
|---|---|
| `nession_claude_status` | `agent_id`, `session_id` |
| `nession_claude_enter` | `agent_id`, `session_id`, `mode`, `conversation_id` |
| `nession_claude_submit` | `agent_id`, `session_id`, `conversation_id`, `prompt` |
| `nession_claude_list_conversations` | `agent_id`, `session_id`, `cursor`, `limit` |
| `nession_claude_get_conversation` | `agent_id`, `session_id`, `conversation_id`, `cursor`, `limit` |
| `nession_claude_get_transcript` | `agent_id`, `session_id`, `conversation_id`, `transcript_id`, `cursor`, `limit`, `record_ref`, `offset`, `chunk_limit` |

**Every one of them names its owning Agent**, and that is what makes a contributed
Tool routable at all: a Tool whose argument schema cannot carry `agent_id` is refused
by the catalog. On a routing host the first check is exactly that — an empty or
missing value is refused with `` `agent_id` must name the Agent that owns this Tool``.
There is no implicit "the host running MCP" fallback anywhere on this surface.

## Discovering them

1. `tools/list` — filter for `nession_claude_*`. Read each Tool's
   `description`, `inputSchema` and `outputSchema`. The result carries
   `_meta["nession/catalogRevision"]`, `ttlMs` and `cacheScope: private`; the
   revision changes only on an explicit manifest or host change, so a cached list is
   not stale merely because time passed.
2. An offline Agent keeps its Tools listed. Call and read the refusal rather than
   concluding the capability was removed.
3. A `nession_claude_*` Tool you invent is answered as `unknown tool \`<name>\`` — an
   argument-level refusal, not a transport failure.

**Tool schemas are authoritative.** Each input type is declared with
`deny_unknown_fields`, so `additionalProperties` is `false`: an extra key is an
`invalid_argument` refusal, not something to ignore. Optional fields are genuinely
optional (`#[serde(default)]`) and required ones are listed in `required`. Do not
assume an argument exists because it would be reasonable, and do not assume a Tool
exists because this document mentions it — the advertised schema is the contract, and
it is the same contract in every hosting mode.

## Result shape

- **Success** — a `tools/call` result with `isError` unset, one text content block
  holding the reply as pretty JSON, **and** the same value as MCP
  `structuredContent` conforming to the declared `outputSchema`.
- **A tool-level failure or business refusal** — `isError: true` and
  **no** `structuredContent` (the output schema describes success only, and an error
  must not masquerade as a conforming success):

```json
{ "error": { "kind": "unavailable", "message": "…" } }
```

`kind` is one of `invalid_argument`, `not_found`, `unavailable`, `timeout`,
`conflict`, `backend` (`crates/nession-mcp/src/error.rs`), and the spelling is stable
across hosting modes.

Note the split: a control Tool's own honest answer (`status: refused`, `state:
not_found`, `observation: unknown`) is a **successful** reply shaped by the output
schema, whereas a refusal to act at all is the `isError` shape above. Branch on the
typed field you asked about, not on transport success.

## Reading this bundle itself

The Skills extension is declared only when a bundle is actually published, and then
Resources is declared with it, because a published Skill's files are served by
`resources/read`. A `2025-03-26` peer is not told this endpoint serves either.

```text
skills/list  →  find the entry whose URIs are skill://nession-claude/…
skills/get   →  the same entry for that URI: frontmatter plus every file
resources/read  →  the exact bytes of one advertised URI
```

- The entry URI is `skill://nession-claude/SKILL.md`. Start there.
- Every file URI has the form `skill://nession-claude/references/<name>.md`. A
  sibling reference named in these files (for example
  `references/troubleshooting.md`) is read as
  `skill://nession-claude/references/troubleshooting.md`.
- `resources/list` also enumerates the same URIs, each advertised as
  `text/markdown`.
- Each entry carries a `sha256:<64 lowercase hex>` digest and a byte size derived
  from the packaged bytes at build time, so you can prove the text you read is the
  text the manifest advertised. `resources/directory/read` is deliberately **not**
  declared — the manifests are static and `SKILL.md` routes its references directly.
- Both listings are paged (default 32 entries) with an opaque `next_cursor` bound to
  the catalog revision, plus `ttlMs` and `cacheScope: private`. `_meta` may carry
  `nession/catalogRevision` and, when a root was withheld, `nession/skillExclusions`.

A digest is an **integrity** claim, not source trust and not permission to execute
what you read. A host or client decides whether to load a Skill at all; Nession never
installs or activates anything in your client as a side effect of a read.

## Read next

- `references/skills.md` for what this endpoint publishes and what it never will.
- `references/lifecycle.md` for registration and which layer owns each transition.
- `references/capability-boundaries.md` for the boundary of this capability.

## Provenance and version scope

Read in this repository: `crates/nession-mcp/src/{service.rs,protocol.rs,provider.rs,registry.rs,error.rs,skills.rs,catalog.rs,skill_assets.rs,lib.rs}`,
`crates/nession-claude-code/src/tools/mod.rs` and each `crates/nession-claude-code/src/tools/nession_claude_*.rs`,
`crates/nession-claude-code/src/skill_assets.rs`, `crates/nession-server/src/server/extension_tools.rs`,
`docs/architecture/mcp.md`, `docs/architecture/claude-code-mcp.md`.

Workspace version 1.1.0 (`Cargo.toml`); latest release tag `v1.1.0`. The advertised
Tool set, the published Skill roots and the protocol revisions are what a live
endpoint reports; verify them with `tools/list` and `skills/list` against the build
you are actually talking to.
