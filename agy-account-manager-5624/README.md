# AGY Account Manager — Discovery, Import Consent & Identity Resolution (#5624)

- **Owning Requirement:** [#5624 — Discovery-first AGY Account Manager and credential lifecycle](https://github.com/BestNathan/nession/issues/5624)
- **Related context:** `#4873` (AGY Workspace), `#5239` (Local OAuth credential persistence), `#5393` (Accounts tab baseline), `#5620` / `#5623` (Managed ACP sole native control)
- **Product surface:** Existing AGY Workspace → **Accounts** tab (no global account hub, no new top-level navigation)
- **Visual & IA baseline:** Follows `main` `web/src/capabilities/agy/components/AgyAccountsTab.tsx` (#5393), `AgyWorkspace.tsx`, `WorkspaceShell.tsx`, `WorkspacePanel.tsx`, and `docs/design/workspace.md` (`25a1038700`).

## 1. Question & product decisions to settle

1. **Explicit import consent vs automatic copy:** When discovery observes native OAuth credentials in the effective user's authorized default native root, should the default state surface the discovered account as read-only / unimported with an explicit **Import into managed store** consent step (never copying credentials merely because file storage is enabled)?
2. **Separated counts & state clarity:** Are `Discovered`, `Verified`, and `Usable (ACP)` counts clear and non-misleading when token presence is distinct from verified OAuth identity and runtime selection capability?
3. **Unknown / provisional identity handling:** When native identity verification is unavailable, is keeping a provisional record (`Identity unknown`) separate — without silent deduplication or auto-merge — understandable and actionable (alias association, manual refresh, removal)?
4. **In-use removal refusal & tombstone suppression:** Does the removal confirmation dialog truthfully block in-use/ambiguous bindings without optimistic removal, and clearly explain that removing a managed entry never deletes default native credentials?

## 2. Information Architecture (IA) ownership tree

### Web (`1180px`, `1024px`)
`WebLayout` → `Sidebar (Agents + flat Sessions)` + `ShellMain` → `WorkspacePanel` → `WorkspaceShell (Conversations | Messages | Raw | Artifacts | Accounts)` → `AgyAccountsTab`

### App (`390px`, `375px`)
`AppLayout` → `WorkspacePanel` → single `AppPageHeader (Back + AGY title)` → `WorkspaceShell` → `AgyAccountsTab`

### Current (#5393) vs Candidate (#5624) delta
- **Preserved:** Same AGY Workspace tab strip (`Conversations`, `Messages`, `Raw`, `Artifacts`, `Accounts`), Agent-scoped inventory (works without an active Session), zero credential/token solicitation, zero raw filesystem paths, Agent scope fencing.
- **Candidate additions:**
  - Header summary splits `Discovered`, `Verified`, and `Usable (ACP)` counts + last sync timestamp + discovery status.
  - Explicit **Import consent** flow for discovered default-root accounts (modal confirmation explaining local-only copy, alias assignment, default native file untouched).
  - Explicit **Identity confidence** (`Verified` vs `Identity unknown (provisional)`), provenance category (`Default native root` vs `Managed root`), separated inventory/credential/auth/usage/selection states, and alias association.
  - Watcher refresh simulation showing tombstoned/removed accounts are not resurrected without explicit re-enrollment.

## 3. Entry, states & critical paths

- **Entry:** User opens AGY Workspace on an Agent (with or without an active Session) and selects the **Accounts** tab.
- **Representative states:**
  - `discovery-ready`: Mixed discovered default-root (pending import consent), verified managed, provisional unknown-identity, and logged-out accounts.
  - `import-consent`: Focused on default-root discovered credential awaiting explicit user consent to import.
  - `unknown-identity`: Provisional record where identity resolver returned unavailable — shows why it is not auto-merged.
  - `stale-and-error`: Stale inventory banner after failed refresh + transient read error + retry recovery.
  - `in-use-removal`: Attempt to remove an account bound to an active Session → refused (`agy_account_in_use`), no optimistic deletion.
  - `agent-switch`: Switching Agent scope (`mac-studio` → `linux-dev`) fences in-flight replies and loads the target Agent's own inventory.
  - `empty-unauthorized`: Zero accounts discovered/enrolled (confirmed `0`), no unauthorized roots scanned.
- **Devices:** Web `1180`, `1024`; App `390`, `375`. Layout switches dynamically via `np:resize` on `[data-np-device]` (not `window.innerWidth`).

## 4. Fidelity classification

| Dimension | Classification | Notes |
|---|---|---|
| Account inventory & discovery events | `mock` | Deterministic synthetic fixtures (`acct_01...`, synthetic emails/labels). Zero real OAuth tokens, zero real filesystem paths. |
| Import consent & alias association | `mock` | In-browser state reducer simulating Agent-local store transitions and tombstone suppression. |
| Agent scope fencing | `mock` | Simulated Agent switch discarding stale pending requests. |
| Visual chrome & tokens | `approximation` | Standalone HTML/CSS aligned to `--nession-*` tokens and `#5393` `AgyAccountsTab.tsx`; not compiled React/shadcn bundle. |
| Backend / ACP / OS security checks | `non-goal` | Verified separately in Rust unit/integration tests and isolated runtime Cases (`SC-01`..`SC-04`). |

## 5. Verification

Run dependency-free smoke tests:
```bash
node agy-account-manager-5624/smoke.test.mjs
```

Mock smoke and browser verification prove interaction clarity only — **not** production Acceptance (`SC-05` requires approved Chromium Playwright Case against real Web UI).
