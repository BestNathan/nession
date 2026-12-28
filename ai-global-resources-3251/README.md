# AI Resource Management — #3251

Owner: https://github.com/BestNathan/nession/issues/3251
Preview: https://bestnathan.github.io/nession/prototypes/ai-global-resources-3251/index.html

## Scenario and fidelity contract (2026-12-28)
One Workspace capability, two independent domains. User opens AI from current Session and sees Skills or MCP, searches/filter sources, inspects a logical resource's actual locations, edits one instance, explicitly shares to another source and resolves conflicts. Global Skills means the authorized user's ~/.agents/skills, not cluster-wide storage. Global MCP is an optional Nession-owned definition source, not a universal client config. No Agent picker or server distribution. Project/local client scopes remain #3600 and other client extensions. #3772 shared MCP configuration UI may be reused; its connection/tool execution features are not in #3251.

Ownership: WebLayout -> Sidebar + ShellMain -> WorkspacePanel -> WorkspaceShell -> AI (master/detail); AppLayers -> WorkspacePanel/AppPageHeader -> WorkspaceShell -> AI (list then detail), single Back and persistent capability capsule; separate Terminal return Web only. Source reviewed main/staging capabilities.ts, viewBindings.ts, WorkspaceShell.tsx, main WorkspacePanel, WebLayout, AppLayers and generated Web CSS. Candidate AI capability does not exist as a shipping view; preserve existing prototype token snapshot and shared frame. Visual parity with actual production fixture is not claimed.

## Try
- Web 1180/1024, App 390/375: Skills and MCP independent search/filter; row sources, physical origin and sharing mode, detail and Add/Edit/Remove.
- Claude review-go -> Global via Symlink or Copy; Global -> Codex Native; original preserved; shared link edits disclose impact; remove a link only. Copy can be explicitly resynced; conflicting target blocks overwrite. Duplicate code-review in Global/Claude remains separate.
- MCP docs -> Codex via native config conversion, masked credentials never copied; edit only selected entry; conflict blocks overwrite. No probe/run.
- Shell Session switch clears selection/pending mutation; same authorized home sees same data. External review scenario controls App, offline, empty, unsupported or no session. Partial adapter failure distinct from empty.
- App Back detail -> list -> Terminal, no desktop sidebar or Terminal-return action in App; Escape cancels dialog. Reset replays fixture.

All resources, capabilities, contents, configuration, mutations and sharing are deterministic in-memory mocks. No API, disk, Git downloads, credentials, client execution, connection checks, runtime loading or production acceptance. Actual adapter compatibility, authorization, atomic file writes and protocol integration require PR Cases. Shared frame uses true CSS pixel sizes, not zoom. Browser evidence recorded separately after execution.
