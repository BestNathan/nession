---
title: "CLI connection profiles and credential ownership"
description: "Installation-owned client profiles: profile-name credential accounts, a read-only reserved probe, verified writes under the client-store lock, configured-vs-verified offline status, and non-migrating legacy probe recovery"
topic: engineering
categories: ["architecture", "cli", "security", "storage", "ownership"]
status: verified
created_at: 2026-11-30T14:47:07Z
updated_at: 2026-11-30T14:47:07Z
sources: ["https://github.com/BestNathan/nession/issues/4791", "https://github.com/BestNathan/nession/pull/4792", "https://github.com/BestNathan/nession/blob/e6d6db53268abdc4572ace5796151a57e1ba5bbd/docs/architecture/cli-connection-profiles.md", "https://github.com/BestNathan/nession/blob/e6d6db53268abdc4572ace5796151a57e1ba5bbd/crates/nession-cli/src/profile/credential.rs", "https://github.com/BestNathan/nession/blob/e6d6db53268abdc4572ace5796151a57e1ba5bbd/crates/nession-cli/src/profile/store.rs"]
---

# CLI connection profiles and credential ownership

## Decision

A CLI **connection profile** is an installation-owned client connection
context: a named Server endpoint plus its credential policy. It is not an
Agent, Project, Session or release. Profile metadata lives in
`<installation home>/client-config.toml` (0600, no secrets); credential bytes
live in an independent store — the OS credential store (macOS Keychain,
Windows Credential Manager, Linux Secret Service) when available, otherwise a
private `client-credentials/<name>.toml` file (0600 in a 0700 directory). A
secret never appears in the profile TOML, argv, output, logs, errors, backups
or release archives.

- **Account identity is the profile name.** OS-store operations use service
  `nession-cli` and account = the requested profile's own name. The reserved
  account `__nession_availability_probe__` is a read-only capability probe; it
  cannot be a profile name (profile names start with a letter or digit) and is
  never a write or delete target for profile operations. The probe namespace
  and profile accounts are disjoint.
- **Writes are verified before publication.** `credential set` selects a
  backend by capability, writes only the profile's account, reads that account
  back and compares the endpoint-bound record, then publishes
  `credential_ref`/`credential_backend`. The operation holds the client-store
  `flock` across the write, verification, metadata publish and any deferred
  byte deletion, so concurrent `credential set`, `profile set`,
  `credential clear` and `profile remove` cannot publish a stale or
  cross-owned record. A write, readback or metadata failure restores the
  previous credential state (or the unset state); a backend switch removes the
  old profile-owned record only after the new one is verified and published.
- **Offline status is configured, not verified.** `profile list`, `current`
  and `show` read metadata only. They make no Server connection, do not query
  or prompt the credential backend, and display
  `configured (<backend>; unverified)` for a recorded reference. Resolution and
  `profile test` prove actual presence and distinguish unset, missing,
  inaccessible, malformed and endpoint-mismatched credentials.
- **Legacy probe state is never migrated implicitly.** A credential written to
  the reserved probe account by a pre-fix build is never read as a profile
  credential, copied, or reassigned by endpoint; several profiles may share an
  endpoint and the last write may have overwritten earlier ones. Repair each
  affected profile explicitly with `profile credential set <name>`.
  `profile credential cleanup-legacy-probe` inspects only the reserved entry
  and reports affected keychain profiles; `--yes` deletes only that reserved
  account. It never edits profile metadata, selection or other credentials,
  and it never runs automatically.
- **Upgrade/release ownership is unchanged.** Client metadata, its lock and
  both credential backends are installation-owned live state retained across
  upgrades; release archives never receive a copy. A credential-identity
  repair is explicit profile reconfiguration, not an upgrade migration.

## Context and evidence

The pre-fix implementation returned the probe backend from backend selection,
so `credential set` stored the real token under the shared probe account while
`get`/`delete` addressed the profile name; offline `show`/`list` described the
metadata as stored. #4791 records the defect and #4792 delivers the correction
(merged to staging at `e6d6db532`):

- deterministic fake-store traces for explicit keychain and `auto`: exact
  profile-account set/get/delete, probe never written, distinct canaries for
  two profiles, rotation/clear isolation;
- injected write, partial-write-after-mutation, readback and metadata failures,
  external endpoint changes, cross-backend rollback and old-record delete
  failure;
- CLI subprocess tests for exact-canary authentication, missing/malformed/
  mismatched fail-closed resolution, offline `configured (...; unverified)`
  status and rotation/clear preservation;
- an opt-in native macOS smoke that creates an isolated temporary keychain and
  synthetic canaries, proves a separate CLI process reads the intended account,
  and restores the original default keychain. Mock traces are never claimed as
  native proof.

## Limits / when to revisit

- The native macOS Keychain smoke is `#[ignore]` and manually invoked; it is
  not wired into a CI job. Automated evidence is the deterministic contract and
  subprocess suite.
- The supported install/release targets are Linux and macOS. Mutation
  coordination uses the Unix advisory `flock`; Windows credential-store support
  exists at the keyring level but has no supported install lane and no
  multi-process mutation lock.
- `keyring` reports some absent or locked session stores as `NoStorageAccess`.
  `auto` treats that state as the documented private-file fallback and prints a
  note; other backend failures are surfaced rather than downgraded.
- Legacy tokens cannot be recovered unambiguously; users must re-enter them.
  The reserved entry is deleted only by the explicit confirmed cleanup.

Related knowledge:

- [Nession CLI release versioning and single-active daemons](nession-cli-release-versioning-and-single-active-daemons.md) — installation-owned client context retained across upgrades and archive dispatch.
- [Endpoint-owned Server and Agent tokens](endpoint-owned-server-and-agent-tokens.md) — daemon/endpoint credentials are a separate identity from client profiles.
- [Nession runtime directories and daemon process state ownership](nession-runtime-directories-and-daemon-process-state-ownership.md) — the shared runtime state boundary that client profiles do not enter.
