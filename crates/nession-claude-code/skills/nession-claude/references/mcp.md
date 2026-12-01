---
name: nession-claude
description: How the Claude capability reaches an MCP client — extension-contributed Tools, per-Agent contract compatibility across mixed Agent versions, optional Agent location and bounded resource search/listing with typed coverage, how to discover them, why Tool schemas are authoritative, the stable success and error shape, and how to read this Skill bundle over skills/list, skills/get and resources/read.
---

# MCP surface

This capability is **not a separate MCP server**. Its Tools and this Skill ride the
one Nession MCP endpoint at `POST /mcp` (`DEFAULT_PATH` in
`crates/nession-mcp/src/protocol.rs`), beside the seventeen baseline Tools, under the
same protocol, authentication, deadlines and result shape.

## Hosting modes

| Mode | What happens to a `nession_claude_*` call |
|---|---|
| Agent-embedded | a named Agent must be this Agent (control always; a foreign read is routed through the configured Server when one exists). Without `agent_id`, reads use the Server connection to search the cluster; a standalone Agent reports that cluster discovery is unavailable rather than pretending it is the cluster |
| Server-embedded | a named Agent is brokered over `agent.mcp.tool.call` to exactly that Agent; an Agent-less read is a bounded Server fan-out and merge |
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
contributes exactly five Tools, each one flat file named after the Tool:

| Tool | Argument fields it accepts |
|---|---|
| `nession_claude_status` | `agent_id`, `session_id` |
| `nession_claude_enter` | `agent_id`, `session_id`, `mode`, `conversation_id` |
| `nession_claude_submit` | `agent_id`, `session_id`, `conversation_id`, `prompt` |
| `nession_claude_list_conversations` | optional `agent_id`, optional `session_id`, optional `cwd`, `cursor`, `limit` |
| `nession_claude_get_conversation` | optional `agent_id`, one of `conversation_id` / `session_id` (legacy both allowed), `cursor`, `limit` |

The raw transcript Tool is gone. Calling it now returns an ordinary unknown-tool
error on the current build; a new Server also refuses to route it for an old
Agent that still announces it, so it never reappears through a mixed-version
cluster.

### Compatibility between Agent versions

The public definition of each Tool is chosen by the capability owner's
source-pinned contract inventory, not by which Agent registered first and not by
an Agent's software version. Every Agent target is evaluated per Tool:

| Target state | Meaning | Call result |
|---|---|---|
| `compatible` | the target advertises the exact approved semantic contract | executed on that target |
| `incompatible` | same name, changed input, output or routing | `kind: unsupported`, `reason: tool_contract_incompatible`; nothing is executed |
| `not_advertised` | the target does not claim that Tool | `kind: unsupported`, `reason: tool_not_advertised` |
| `manifest_unvalidated` | no readable/validated manifest for that target | `kind: unsupported`, `reason: manifest_unvalidated` |
| `retired` / `unapproved` | the name was retired by its owner, or a foreign owner claims it | `kind: unsupported`; never routed |

Compatibility is semantic: a description-only edit is still compatible, while a
new optional argument, a changed output field or a changed routing is not. An
upgraded Agent therefore keeps unchanged Tools usable next to an older Agent;
only the changed Tools are refused, and only on the older target. Target that
Agent explicitly after upgrading it — never infer compatibility from a version
string, and never expect a cluster-wide minimum version to gate a Tool.
Reconnecting, upgrading and downgrading re-evaluate the same identity in place;
a Server restart is not required.

## Selectors and Agent location

- `get_conversation` requires exactly one selector (the legacy both-ids form is
  accepted for existing clients): `conversation_id` reads that persisted
  conversation with no Session/cwd/binding; `session_id` reads the Session's
  current conversation as verified live status reports it. On a legacy both-ids
  call, `conversation_id` selects and `session_id` is only a deprecated hint.
- `list_conversations` has no mandatory selector. Without `session_id` it lists
  authorized provider conversations; `cwd` is only a filter. With `session_id`
  it is the documented Session-filtered compatibility view.
- `agent_id` is optional on the read Tools. A named Agent is the only Agent the
  call may use. Without one, a routing host fans out to at most 32 Agents (online
  first; offline/degraded Agents count as unavailable coverage, not absence),
  with 8 concurrent calls, 5 s each and a 15 s total, and reports `coverage`.
  `coverage.agents` carries one typed row per candidate (`searched`,
  `unsupported`, `unavailable` or `error` with a bounded reason);
  `coverage.complete` is true only when every candidate actually answered, and
  `searched_agents`/`unavailable_agents` remain the compatible projection
  (`unsupported`/`error` count as unavailable there, never as searched). A
  canonical `agent_id:session_name` routes directly without redundant
  `agent_id`; a bare Session name is searched across Agents.
- No matches with `complete: true` is an authoritative `state: not_found`. No
  matches with a gap is `state: unavailable` plus `coverage` and a detail
  sentence — never a global absence. A target that cannot serve the Tool is
  `unsupported`, which is a coverage gap, not a missing conversation, and an
  explicitly named incompatible Agent is a Tool error rather than a fan-out.
- There is no implicit "the host running MCP" fallback. A host that cannot
  discover the cluster says so.

## Discovering them

1. `tools/list` — filter for `nession_claude_*`. Read each Tool's
   `description`, `inputSchema` and `outputSchema`. The result carries
   `_meta["nession/catalogRevision"]`, `ttlMs` and `cacheScope: private`; the
   revision changes only on an explicit manifest or host change, so a cached list is
   not stale merely because time passed.
2. An offline Agent keeps its Tools listed, and a Tool whose target contract
   changed is still discoverable: call and read the typed refusal rather than
   concluding the capability was removed. `tools/list` reports the canonical
   definition regardless of which Agent registered first.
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
`conflict`, `unsupported`, `backend` (`crates/nession-mcp/src/error.rs`), and the
spelling is stable across hosting modes. An `unsupported` error also carries a
stable `reason` (`tool_contract_incompatible`, `tool_not_advertised`,
`manifest_unvalidated`, `tool_retired`, `tool_not_approved`): the target was
confirmed unable to serve the approved contract, so retrying the same target
without upgrading it cannot succeed. Offline/timeout, invalid arguments,
authorization failure, unknown Agent and an owner's successful
`state: not_found` are different answers — do not collapse them into "absent".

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

Read in this repository: `crates/nession-mcp/src/{service.rs,protocol.rs,provider.rs,distributed.rs,registry.rs,error.rs,skills.rs,catalog.rs,canonical.rs,skill_assets.rs,lib.rs}`,
`crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`,
`crates/nession-protocol/src/contracts/mcp/v1.rs`,
`crates/nession-claude-code/src/tools/mod.rs` and each `crates/nession-claude-code/src/tools/nession_claude_*.rs`,
`crates/nession-claude-code/src/skill_assets.rs`, `crates/nession-server/src/server/extension_tools.rs`,
`docs/architecture/mcp.md`, `docs/architecture/claude-code-mcp.md`.

Workspace version 1.2.0 (`Cargo.toml`); latest release tag `v1.2.0`. The advertised
Tool set, the published Skill roots and the protocol revisions are what a live
endpoint reports; verify them with `tools/list` and `skills/list` against the build
you are actually talking to.
