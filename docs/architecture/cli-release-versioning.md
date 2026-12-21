# CLI release versioning and single-active daemons

Nession keeps multiple installed releases but runs at most one Agent and one
Server. There is deliberately **no `version use`**, no working-directory
override and no per-project version file. Version selection is a property of
one command; the installation's **Current** release changes only through
`install`/`update` (#3173).

## Three version concepts

| Concept | Meaning |
| --- | --- |
| **Current** | The release in the managed install directory. It runs a command when no selector is given. |
| **Selected** | The release named by `nession +<version> …` or `NESSION_VERSION=<version>` for this command only. Selecting never changes Current. |
| **Running** | The release recorded by the live Agent/Server process in the shared OS runtime identity. It may differ from Current. |

A release is a coherent unit: `nession`, `nession-agent` and `nession-server`
plus that release's configuration and durable state. Binaries are never mixed
from different releases.

**The installation is the stable unit; a release is replaceable (#4592).**
`NESSION_HOME`, both TOML configs, the Agent identity/credentials and the
compatible durable state belong to the *installation*, not to one release.
Upgrading Current retains them in place; an archive receives independent
copies. The installation's **client connection context** (#4682) —
`client-config.toml`, its mutation lock and the private credential fallback —
is likewise installation-owned: it is retained in place and **never** copied
into an archive (see [Installation client context](#installation-client-context)).
The superseded rule "the new Current starts with built-in defaults"
(#3173/#3232) no longer holds — single-active, archive isolation and
transaction recovery do.

## Chrome extension distribution

Releases that include the Chrome extension ship a platform-independent ZIP and
a machine-readable receipt alongside the native binaries. The draft becomes
public after the publisher checks the complete asset inventory against GitHub
digests. Older releases retain their original inventory. The native messaging
compatibility policy requires the exact Nession release version. See the
[extension download and registration contract](../../extensions/chrome/README.md).

## Layout

```text
<NESSION_HOME>/
  (managed install dir, e.g. ~/.local/bin)   # Current binaries
  agent-config.toml                           # installation configuration (retained)
  server-config.toml
  client-config.toml                          # installation client context (#4682,
  client-config.lock                          #  retained, never archived)
  client-credentials/                         # private credential fallback (0700)
  agent/                                      # installation durable state (retained)
  server/
  versions/
    <semver>/
      bin/nession  bin/nession-agent  bin/nession-server
      manifest.json                           # snapshot coverage record
      agent-config.toml  server-config.toml   # independent copies
      agent/  server/                         # bounded snapshot subset
```

The managed install directory is the directory of the running CLI unless
`NESSION_INSTALL_DIR` overrides it (used by `scripts/install.sh` and isolated
tests). Archived releases live under `<NESSION_HOME>/versions/<semver>/` and run
with `NESSION_HOME=<that version home>`. Process state is **not** versioned: PID
files and readiness markers stay in the shared OS runtime directory from
`docs/architecture/runtime-directories.md` (#3155), so every release observes
the same live process.

## Install and archive

`nession install <version>`, `nession update [--version <version>]` and
`scripts/install.sh --version <version>` use the Rust installer and the same
SemVer ordering.

- **target == Current**: idempotent no-op. An explicit CLI invocation can
  resolve this locally. A shell bootstrap may first need to obtain its installer.
- **target < Current**: install only into `versions/<target>/`. Current, its
  configuration/state and every other archive are unchanged. Reinstalling a
  complete archive is a no-op; an existing archive's configuration and data are
  never overwritten.
- **target > Current**: download and SHA256-verify the release, then run the
  retention transaction below. Current keeps both configs, the Agent identity
  and the compatible durable state at their existing paths; the archive gets
  independent copies. New config fields resolve through the **target** binary's
  defaults; a config the target cannot losslessly parse and validate refuses
  the upgrade before any mutation. No identity is ever auto-minted by an
  upgrade.

Versions are strict SemVer; a leading `v` is accepted and normalized. Invalid
or unavailable releases are rejected before mutation.

### Retention transaction and recovery

A release archive is assembled in a private `versions/.stage-*` directory and
published by **one atomic rename**. A final `versions/<semver>` directory is
therefore always complete; `versions::is_complete_archive` requires all three
binaries before any archive is listed or reused (#3232 F4).

Preflight (before any mutation) inventories the durable state and fails closed
on: active mount points under the home, symlinks escaping the home,
insufficient space for the independent snapshot, a target that does not
advertise the upgrade contract, or a target that cannot parse/validate the
retained configs. The config proof is the **target binary's own** hidden probe
`nession --upgrade-config-check <agent|server> <path>` run on staged copies —
pure (no writes, no identity minting) and sanitized (parse failures report a
location, never config values).

The snapshot is a bounded subset, never a rename of Current: both configs are
byte-copied; the Agent identity, sessions, Claude/ENV bindings and Server ENV
records are copied; the Agent's durable inbound credential (`agent-config.token`,
owned by `nession-agent/src/token.rs`, #3440) is captured privately; the Server
DB is captured through the SQLite backup API (WAL accounted for);
content-addressed stores (image blobs, EROFS) are **referenced, not copied**;
caches, logs and runtime files are omitted; the installation client context
(#4682) is recognized, retained in place and never archived; unknown top-level
entries are preserved in place and recorded as unproven coverage. Every archive
carries `manifest.json` recording binary digests, config coverage, per-entry
state digests, references, typed coverage, external dependencies and whether the
snapshot is state-complete. A failed DB backup is a recorded `missing` gap,
never a fake complete snapshot.

#### Typed manifest coverage (schema 2, #4660)

`manifest.json` schema 2 replaces the flat gap list with typed `coverage`
entries so intentional omission is never mistaken for missing required state.
Each entry records a path/category, a component (`agent`/`server`/`shared`) and
one class:

| Class | Meaning | Blocks historical execution? |
| --- | --- | --- |
| `captured` | independent copy captured and digest-verified | no |
| `not_applicable` | component/data absent by design (e.g. no Server DB on an Agent-only install) | no |
| `excluded` | policy exclusion: logs/runtime, reproducible build workspace, regenerable zsh caches (`.zcompdump*`, `*.zwc`), redundant config backups (`<config>.bak*`), installation-owned client context (`client-config.toml`/`.lock`, `client-credentials/`, #4682) — retained in place | no |
| `referenced` | content-addressed store referenced in place | only when **nonempty** (needs pin/retention or verified independent ownership; never assumed safe). An empty store is safe. |
| `missing` | a required capture failed (e.g. the SQLite backup) | yes, for its component |
| `unknown` | unknown durable root / unproven ownership (incl. user history/config) | yes |

Ownership is classified by proven provenance, not by directory existence: the
Agent token is a known non-regenerable credential (captured privately, never
exposed in diagnostics); a `<config>.bak*` sibling is a redundant backup of a
captured config (excluded, retained); `.zcompdump*`/`*.zwc` are regenerable
(excluded). User history (`.zsh_history`) and shell config (`.zshrc`, …) are
**not** regenerable and stay `unknown`. A genuinely unknown root stays `unknown`
and fails closed.

**Schema-1 compatibility:** legacy archives (no typed `coverage`) are classified
conservatively from their recorded `state_complete` flag and dependencies. They
are never rewritten and never silently promoted to proven; ambiguous legacy
state remains blocked.

Every mutating phase is recorded in `<NESSION_HOME>/.install-transaction.json`
(schema 2, mode 0600) before it starts. The journal names the release homes,
the exact old/new binary SHA256 digests, the config **preimage fingerprints**
and the transaction PID. Current's config/state are never moved, so recovery
verifies preimages instead of restoring anything. Phases:

```text
staging -> snapshot -> archive-committed -> binary-swap -> committed
```

Recovery runs before any command reads Current (including `version list`) and
under the lifecycle lock, so an active install is skipped rather than raced:

- `staging`: remove the staging directory; Current was untouched.
- `snapshot` / `archive-committed`: verify the config preimages, restore all
  three binaries from the archive (or staging before the rename), remove the
  uncommitted archive.
- `binary-swap`: commit forward **only** when all three installed binaries
  match the journal's new digests **and** the published archive carries its
  manifest — three binary digests alone never decide a commit. Anything mixed
  is rolled back from the archive.
- A changed config preimage is an external writer: recovery fails closed and
  never overwrites the user's writes. An unreadable journal, an unknown schema
  or a missing archive copy is **fail-stop**: the journal is retained and every
  later command reports the exact repair instead of starting a half-installed
  release. Recovery errors are never swallowed.

Schema-1 journals (the superseded move-based transaction) keep their own
compatible recovery owner: moved entries are restored to Current by the old
algorithm, or the recovery refuses with precise instructions. They are never
guessed by the schema-2 path.

### Verified target-owned handoff

The Current CLI resolves and verifies a newer release, then invokes its staged
CLI. The handoff pins the installation directory, home, runtime scope, effective
UID, Current version and binary digests. The target rehashes the supplied local
archive, verifies that its staged CLI matches the running installer, and checks
Current again under the shared lifecycle lock. The parent streams the target's
output and forwards cancellation and exit status. The v1 upgrade probe remains
available for retention compatibility. Target-owned apply requires
`--install-handoff-contract` and its versioned journal and result capabilities.

The official shell bootstrap detects the platform and downloads the release
archive once. After verifying its SHA256 against the release checksum list, it
extracts only the CLI to a private directory and invokes the verified target.
The target resolves the explicit `--dir` or `NESSION_INSTALL_DIR` override, or
discovers a single managed binary directory on PATH. Multiple candidates require
an explicit selection. Fresh installation also uses Rust publication, with a
schema-3 journal for no-clobber publication and recovery of the selected
binaries. Automatic privilege escalation has been removed. Run under the
account that owns the chosen installation and durable home.

The supported in-place upgrade floor starts at V2-capable installations
advertising `nession-install-handoff-v2`. Pre-v2 historical installations
(including `1.0.1`, `1.3.0`, `1.4.2`, or any CLI lacking
`nession-install-handoff-v2`) are out of scope for in-place migration: the
installer refuses them fail-closed (`outcome=unchanged result=failed`) without
invoking any legacy mutator or modifying binaries, config, identity,
credentials, archives, or running processes. Operators on pre-v2 releases stop
any running services and perform a clean reinstall. Fresh installation into an
empty directory remains supported. A target without the handoff capability
yields a compatibility diagnostic. Same-version operations keep Current
unchanged. The Current installer owns archive-only operations.

The installer streams progress and prints one `nession-install-result-v1` line.
`outcome` describes Current's binary state, `result` describes the operation,
`from` and `to` carry Current-before and target where known, and `coverage`
describes an archive independently. A dry run or prompt cancellation adds an
`operation` field. The shell relays the installer's receipt and exit status
directly. An interrupted supported journal can be reconciled by running the
same installer again or running `nession version list` from that installation.
An unknown schema or unresolved recovery leaves the journal in place.

### Lifecycle handoff for service-aware replacement

The installer acquires the canonical lifecycle lock and observes each role with
`discovery::observe_installation`. Lifecycle owns installation-scoped
observation, legacy lock exclusion, exact-instance signals and startup
readiness. The installer owns service intent and file publication.

| Lifecycle operation | Required proof |
| --- | --- |
| Resolve scope and acquire maintenance | One canonical installation anchor for binaries, durable home, runtime and effective owner. A bounded exclusive guard covers supported Current, archived and legacy lifecycle writers, including transitional locks during runtime migration. An unsupported historical writer that can race the transaction blocks replacement. |
| Observe and revalidate | Read-only observations for Agent and Server distinguish verified absence, an exact owned instance, foreign or ambiguous instances, and unknown inspection. An owned result identifies the actual running release, configuration scope and supervisor. A missing record requires reconciliation inside the lifecycle owner. |
| Quiesce | The guard stays held. The lifecycle owner revalidates the exact instance before a bounded graceful stop and proves exit and listener release. Managed instances use the verified supervisor through its maintenance path, preserving enablement and preventing respawn during publication. |
| Restore and verify | A narrow authorization lets the installer start the recorded topology under the existing guard without a second lock acquisition. The lifecycle owner verifies the new instance, expected release, local serving and uniqueness. Remote registration degradation is separate from local readiness. |
| Recover | A restart reference and any supervisor maintenance state needed after a crash have a versioned, nonsecret representation. Replay takes a fresh observation before another operation. Persisted PIDs alone carry no authority. |

The installer owns the scope of consent and the journal for service intent.
It records the original topology and the restart references before stopping
any role. Revalidation under the guard must confirm the agreed stop scope.
When both roles run, quiesce Agent before Server and restore Server before
Agent. The transport interruption ends through normal reconnection to the
existing tmux session.

Existing schema-1, schema-2 and schema-3 readers keep their current semantics.
A service transaction needs a separate versioned journal contract so a legacy
reader cannot interpret a provisional binary publication as a completed
service-aware upgrade. In the service schema, persist stop and start intent
before the corresponding side effects, record verified progress per role, and
commit only after the preserved topology passes local readiness. Recovery
reacquires the guard, reconciles process and supervisor state and checks
rollback preimages. If the candidate may have accepted writes and a compatible
rollback is unproved, retain those writes and the journal and report blocked
recovery.

The integration supports direct CLI daemons that recorded a file-based restart
recipe. The receipt binds the process instance, owned config digest, runtime
state path and loopback listener. Agent receipts also bind the resolved tmux
socket. The installer refuses a historical process without such a receipt, an
environment or CLI configuration override, or an unproven scope. For
a running Server, the default installation database must have an independently
verified archive preimage before candidate activation.

Pre-v2 historical releases (such as `1.0.1`, `1.3.0`, and `1.4.2`) do not
advertise `nession-install-handoff-v2` and do not record `#5086` instance
identity, loaded-config digests, launch `PATH`, or effective tmux sockets.
In-place migration of pre-v2 installations (stopped or active) is out of scope:
the V2 installer refuses them fail-closed with zero mutation so the operator
can stop any running services and perform a clean reinstall.

Managed maintenance covers systemd user Agent and Server roles with the
matching stock unit, explicitly pinned installation home and runtime, and a
file-based restart receipt for a config-backed credential. Both releases must
advertise the affected role's manager activation capability
(`manager=systemd-user-v1`, `manager=systemd-server-v1`, or on macOS
`manager=launchd-agent-v1`). The installer requires the Server's default
installation-owned database and a fixed loopback listener without external
TLS files. The installer pins the user bus, loaded unit definition and its
effective command, enablement, and original invocation. The generated unit
restricts shutdown to its main process without forced escalation so the
manager does not terminate tmux or its descendants. Existing control-group
kill policies are refused. It checks the manager's MainPID against the
canonical process instance. Only the manager issues stop and start. The
installer keeps the lifecycle lock, lends its descriptors to the exact new
manager process, and commits after that invocation serves on the owned
listener. The unit definition and enablement are preserved. Unknown job
generations and drop-ins remain refused.

On macOS, managed maintenance covers the Agent role through the generated
launchd LaunchAgent when the plist is unaliased and byte-identical to the
expected generated definition with explicit installation home and runtime,
the owning unprivileged user's `gui/<uid>` or `user/<uid>` domain reports one
active registered job without sibling disagreement, enablement is default or
enabled, and launchd reports the recorded canonical PID. The installer pins
the domain, plist digest, enablement and invocation; both releases must
advertise `manager=launchd-agent-v1`. Only the manager stops and starts the
job (`bootout` then `bootstrap` in that domain), and the plist definition and
enablement are preserved. Launchd Server maintenance is unsupported, and
aliased or non-generated plists, conflicting domains, disabled, foreign or
ambiguous registrations remain refused before signals or mutation.

For a user-managed Server registration, the maintainer supplies
$HOME/.config/systemd/user/nession-server.service (or its XDG config equivalent)
before using the installer. Its contents follow this stock definition after
substituting the installation's absolute paths. The installer leaves the file
and its enablement in place.

```ini
[Unit]
Description=Nession Server (boot autostart)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart="/path/bin/nession" "server" "start" "--config" "/path/home/server-config.toml" "--foreground" "--pid-file" "/path/runtime/server.pid"
Restart=on-failure
RestartSec=5
KillMode=process
SendSIGKILL=no
TimeoutStopSec=10s
Environment="NESION_MANAGED_SERVER=1"
Environment="NESSION_HOME=/path/home"
Environment="NESSION_RUNTIME_DIR=/path/runtime"

[Install]
WantedBy=default.target
```


The service journal uses schema 4 for direct roles and schema 5 when it carries a manager binding. `install` and `update` reconcile it under
the maintenance guard when invoked against its installation. Before candidate
activation, recovery can restore verified old binaries and restore only the
roles that exited. Once the journal permits candidate startup, durable writes
are possible. Recovery commits forward only after all expected roles have
verified readiness and the binary digests match. A partial or unverified
candidate topology can resume forward when each missing role still has a
durable stopped step and no start attempt. Recovery validates the whole
topology before issuing another start. A missing role with a previous start
intent or an unverified listener keeps the candidate binaries and journal
in place for operator reconciliation. A recovered commit emits
`outcome=committed operation=recovery`. The failure receipt reports the
operation's phase independently of its rollback or recovery verdict.
`--no-restart` refuses pending service recovery. An installer child uses inherited lock descriptors
and a journal-bound startup attempt, with the verified installer process as
parent.

### Recovery for already-affected installations

Installations whose configuration/identity was moved by the superseded
transaction recover through two bounded commands:

- `nession version inspect <version>` — read-only: binary availability,
  snapshot coverage, historical runtime eligibility, and a non-secret recovery
  plan (entry names and statuses only, never contents).
- `nession version recover <version>` — copies **only missing** config/identity
  entries from the explicitly selected, provenance-verified archive back into
  Current. It refuses while an Agent/Server is live or the lifecycle lock is
  busy; any entry that exists at Current with different bytes is a conflict
  that refuses the whole run (nothing is copied); identical entries are
  skipped, so re-running is idempotent. Business data (Server DB, sessions,
  workspaces) is never auto-restored here — use the owner's backup/restore path
  with explicit reconciliation.

In-flight transaction rollback is automatic; intentional rollback after a
commit is this explicit operator recovery. Post-commit writes are never
discarded automatically.

### Archived server paths

`config server init` persists the *generated* absolute defaults for `db_path`,
`image_blob_dir` and `image_build_dir`. Only the **archive's copy** of the
server config is rewritten, and only for paths whose data was actually
captured as an independent snapshot (#4592 coverage honesty):

- a generated default whose data was captured moves to the archived home's
  default, so an archived Server opens `versions/<old>/server/...`;
- a generated default whose data was **not** captured (a failed DB backup, a
  referenced-not-copied CAS store) stays verbatim and is recorded as an
  external dependency — the archive must not claim a copy it does not have;
- explicit absolute paths outside the Current home are the operator's external
  declaration and stay verbatim (also recorded as dependencies);
- a relative, empty, or Current-home path that is not a generated default
  cannot be proven safe, so the archive is refused with an actionable
  diagnostic instead of silently sharing Current's live data;
- an unreadable or non-string field also refuses the archive.

Current's own config is never rewritten by the upgrade.

The [service-aware installer requirement](https://github.com/BestNathan/nession/issues/5178)
uses preserve-running as the default. See the lifecycle handoff above for
recipe eligibility and recovery limits. Archive-only publication has no
service effects.

### Upgrade transport policy

All three upgrade entries share one bounded transfer policy
(`update/policy.rs`): connect 10s, metadata 30s, asset no-progress 60s, total
transfer 30min, lifecycle-lock wait 30s, initial attempt + 3 retries with
jittered exponential backoff. CLI flags override validated env overrides,
which override the defaults; out-of-range values are refused. A valid
`Retry-After` is honored only inside the remaining budget. Metadata and the
background check never inherit the long download budget.

Downloads stream into a private partial with bounded memory; a strong
validator (weak ETags are rejected) binds `Range`/`If-Range` resume to the
exact URL, and a changed validator, wrong `Content-Range` or 416 restarts
safely from zero. Truncation, tampering or a SHA256 mismatch discards the
artifact — Current stays complete. SIGINT/SIGTERM cancel cooperatively at safe
boundaries; SIGKILL leaves the journal for the next invocation's recovery.
Progress reports phase, bytes (monotonic, resume-aware, no fake percentages
for unknown lengths) and elapsed time; failures report phase, category,
retryability, Current state and the next action, with credentials and signed
URLs redacted. The executable contract lives in
`update/{policy,progress,download,github}.rs` and `lifecycle/lock.rs`.

## Selection

```text
nession +0.35.0 sessions list              # highest priority
NESSION_VERSION=0.35.0 nession agent status
nession version list                       # Current / Archived / Running
nession version inspect 0.35.0             # read-only archive diagnostics
nession version recover 0.35.0             # explicit missing-entry recovery
nession --version                          # Current CLI release
```

Precedence is `+<version>` > `NESSION_VERSION` > Current. The dispatcher runs
before command parsing, resolves the selected version and `exec`s
`versions/<version>/bin/nession` with `NESSION_HOME=<version home>`. It marks
the child so an archived CLI cannot re-dispatch, and disables the background
update check for that child. `version` and `install`/`update` always run on
Current; `install`/`update` reject a non-Current selector instead of silently
writing into an archived home.

### Historical state-coverage gate

Binary availability, snapshot coverage and safe historical runtime eligibility
are three different facts (#4592 §5). Before `exec`, the Current dispatcher
refuses **data-touching** commands (agent/server start/restart/stop and service
registration, sessions create/attach/kill, config init/set) on an archive
whose independent state ownership is unproven: a binary-only or legacy archive
without `manifest.json`, or a manifest recording missing/unknown state, unsafe
nonempty references or external dependencies.

**Admission is per component (#4660).** Agent and Server assess their own
required state plus shared dependencies independently: `agent`/`sessions`/
`config agent` commands gate on Agent coverage, `server`/`config server` on
Server coverage. A safe unrelated exclusion (Server logs/build, an empty CAS,
an absent Server DB on an Agent-only install) never blocks an otherwise proven
component. A nonempty referenced store, a missing required capture, an unknown
root or an external dependency blocks the affected component (unknown shared
state blocks both). The existing historical runtime gate, peer-version check,
single-active, tmux/workspace/external-path safety and identity/auth consistency
are all preserved. Read-only inspection (`status`, `logs`, `list`, `show`,
`agents list`) stays available on every complete archive. The gate applies to
legacy versions too; the supported entrypoint is the Current dispatcher —
arbitrary direct invocation of old binaries is not sandboxed. Existing archives
remain untouched and inspectable; there is no automatic DB downgrade and no
implicit promotion of a historical release.

### Shared lifecycle contract

Before dispatching `agent|server start|restart|status|stop` to an archived
release, the dispatcher probes
`<archive>/bin/nession --lifecycle-contract`. A contract-aware release prints
`nession-lifecycle-v2 <its compiled release>`; the probe must report both the
token and the release named by the archive directory. A release that predates
the shared lock, PID identity and single-active gate — or a mislabeled archive —
is refused with a migration hint rather than executed blindly (#3232 F2). The
probe is a normal child process, so a refusal leaves the caller free to print
the diagnostic. Other archived commands are unaffected.

The update-check cache is keyed by the writing release; a cache produced by a
different installed version is ignored. Nothing in selection changes Current.

### Read-only log selection

`nession +<version> agent|server logs` follows the same selection rule but is
read-only. A selected release reads its own `<version home>/…/logs`; a release
that predates the logs command is read directly by the Current CLI, which
exits with a diagnostic and never substitutes Current's history. Logs reads
skip install-transaction recovery and the background update check, and report
a pending recovery journal instead of mutating anything. See
[cli-logs.md](cli-logs.md).

### Installation client context

The client connection store (#4682) is installation-owned live state, distinct
from both the daemon configs and the archive's snapshotted state. Upgrade,
failed/interrupt-recovered upgrade and archive-only install preserve the
selection, metadata bytes and credential references; the transaction never
moves or copies them, and `version recover` never restores them (they are not
archive entries). A credential-identity repair is not an upgrade migration:
stored profile credentials are preserved in place, never copied out of the
reserved availability-probe entry or reassigned by endpoint, and only the
explicit profile commands (`credential set`/`clear`, `profile set`/`remove`,
and `cleanup-legacy-probe`) change credential state (see
[cli-connection-profiles.md](cli-connection-profiles.md) and #4791). The full profile contract lives in
[cli-connection-profiles.md](cli-connection-profiles.md).

Archived dispatch rebinds `NESSION_HOME` to the version home, so an archive
does not see the installation's client store by default. The dispatcher
bridges that gap without mixing the two ownerships:

- It probes `<archive>/bin/nession --client-profile-contract`. A profile-aware
  release prints `nession-client-profile-v1 <release>` and receives
  `NESSION_CLIENT_HOME=<installation home>` (captured before the rebind). The
  archive consumes the client context **read-only** after schema validation:
  remote commands resolve the live selection/credential, while every client
  mutation and the first-use bootstrap are refused on the dispatched archive.
- A release without the contract keeps legacy explicit URL/env behavior. The
  dispatcher refuses — with actionable version/explicit-target guidance — any
  `profile` command, a `--profile` flag, `NESSION_PROFILE`, or an implicit
  remote invocation while a live client store exists, so a selected profile is
  never silently reinterpreted as localhost. An explicit `--server-url`
  flag/env invocation still dispatches normally.
- An unknown client-store schema is refused read-only; credentials are never
  duplicated into archives, and the lifecycle/state-coverage gates above are
  unchanged.

## Lifecycle: start is idempotent, restart replaces

`start` reports a verified instance without replacing it. `restart`
validates the replacement config, checks the intended listener, stops the
verified process, and waits for replacement readiness in background mode. An
unresolved peer or a peer on an incompatible release blocks a new start.
[Runtime directories](runtime-directories.md) owns the path, record, and lock
contract.

The [installer handoff](#lifecycle-handoff-for-service-aware-replacement)
uses the same lifecycle owner for upgrades.

## State and protocol compatibility

The installation retains its configuration, identity and compatible durable
state across upgrades; the archive holds independent copies, never the moved
originals. The Server DB schema evolves through the Server's own migrations at
startup — there is no implicit database downgrade. An archived release
selected later uses its own snapshotted configuration/state through its version
home (only when the coverage gate proves it safe), while process discovery
still uses the shared runtime directory.

Protocol compatibility between different releases remains owned by the Protocol
Unit / Contract Version / Manifest Resolver (#678/#963). A matching release
number is not a substitute for protocol negotiation.

## Service managers

Generated systemd user units and launchd LaunchAgents still run the Current
install path with the resolved `--pid-file` and `NESSION_RUNTIME_DIR` from
#3155. An archived release is selectable for CLI commands, not installed as the
service.

**The manager is the lifecycle owner of a registered Agent (#3232 F5).** When
the unit/plist targets the state file this invocation resolved, the CLI
consults the manager before acting:

- `start` reports an already-running managed Agent as an idempotent success; it
  refuses to create an unmanaged process when only the registration exists;
- `restart` and `stop` are refused with the manager command, because
  `Restart=on-failure` / `KeepAlive` would otherwise race the CLI and could
  revive the manager's snapshotted (possibly older) binary;
- a different explicit state file must still identify its own process; a
  managed candidate in the same installation can block direct mutation.

The generated unit/plist marks its **direct child** with
`NESION_MANAGED_AGENT=1`. The guard honors that marker only when the process's
parent is the service manager (systemd/launchd), because tmux Sessions started
by the Agent inherit the variable. Without that distinction the manager's own
foreground start would be refused, or an interactive shell inside a Session
could bypass the ownership guard.

`nession agent uninstall-service` returns the Agent to CLI-managed operation
for future starts and names the manager stop command when a job is still
running. Cross-release switching is done by installing the target as Current
and re-running `install-service` from it.

## Limits / when to revisit

- A native boot-time service-manager proof needs a real, isolated systemd or
  launchd runtime. SC-05 stays Pending when the approved runner cannot provide
  an isolated user/manager lane; a generated unit/plist fixture is not
  evidence.
- Releases older than the shared lifecycle contract can still be archived and
  run read-only commands, but cross-release lifecycle commands are refused
  (see **Shared lifecycle contract**) and data-touching commands additionally
  require proven state coverage (see **Historical state-coverage gate**). This
  is the supported compatibility boundary, not an assumption that old binaries
  behave like new ones.
- Selecting the same version as the running entry binary executes the entry
  binary (the equivalence is by release, not by archive path). `version list`
  still shows an otherwise-identical archive.
- tmux Sessions live on the Agent's tmux socket under the stable home and
  survive an upgrade; their instance metadata is retained at Current and
  snapshotted into the archive. A Session is reattached only when instance and
  execution ownership are compatible; an incompatible owner blocks recovery
  explicitly rather than recreating or silently taking over the Session.
  Stopping the Agent (the upgrade preflight) is the operator's explicit
  boundary; the upgrade never restarts a process implicitly.
- No `lifecycle.lock`-based multi-instance or grouped Agent/Server switching is
  defined here.

Implementation owners: `crates/nession-cli/src/versions/mod.rs`,
`crates/nession-cli/src/update/{install,transaction,release_config,snapshot,policy,progress,download,github,config_check}.rs`,
`crates/nession-cli/src/lifecycle/{lock,release,pid_file,terminate}.rs`,
`crates/nession-cli/src/commands/install.rs`,
`crates/nession-cli/src/commands/version/`,
`crates/nession-cli/src/commands/{agent,server}/`,
`crates/nession-cli/src/service/mod.rs`, and `scripts/install.sh`. The
installation client context (#4682) is owned by
`crates/nession-cli/src/profile/`, `crates/nession-cli/src/connection/mod.rs`
and `crates/nession-common/src/paths.rs`; see
[cli-connection-profiles.md](cli-connection-profiles.md).

### Chrome bundle lifecycle

`nession chrome install` selects the extension using the invoking CLI release
and checks the discovered running Agent. The Chrome native messaging
registration retains the exact CLI executable and runtime socket. Managed
bundles use a stable per-registration load directory under `NESSION_HOME`.
An explicit upgrade switches the current and previous generations under a
user-level lock. See [Chrome extension installation](../../extensions/chrome/README.md#install-and-manage-a-released-bundle)
for offline verification and rollback.
