# Review-only Chrome runner proposal

This directory has no workflow entry point and grants no permissions.
The dedicated consumer would supply a CI receipt for the existing PR
Acceptance method. The trusted Acceptance workflow would keep updating
the issue through its existing agent route.

## Proposed runner

Use a fresh Ubuntu 24.04 x86_64 job on an approved runner. Before the
candidate checkout, trusted main retrieves the Chrome for Testing
151.0.7922.34 Linux archive using HTTPS. It verifies archive SHA-256
`ae8736ac28bc69278551500f219fc749575648263c43ec5990749eff43b9fcf8`
and installs its tree at `/opt/nession-ci/chrome-151.0.7922.34` with root
ownership and without group or other write access or setuid binaries.
The helper verifies the exact installed executable digest and rejects
links and mutable paths. The provisioner must verify the archive again
after copying it into root-only staging and before extraction.

On hosts where Ubuntu restricts unprivileged user namespaces through
AppArmor, the reviewed profile provides only the Chrome-specific
`userns` exception at that exact path. It follows the upstream scoped
allow-list approach for an otherwise unconfined application. It grants
neither a root helper nor a blanket exception for candidate processes.
The job must record unchanged host-wide namespace settings, successful
profile attachment to Chrome, and the actual renderer namespace and
seccomp observations. An unsupported or missing mechanism leaves the
receipt unavailable.

## Candidate handoff

The proposed workflow will be main-owned. It will resolve the repository
PR and exact candidate SHA, use read-only repository permissions, and
check out the candidate without persisting checkout credentials. Run all
candidate code as a separate `nession-chrome-ci` identity without sudo,
with no-new-privileges, an explicit environment allowlist, private home and
temporary directories, and a bounded job timeout. Neither the candidate
nor its account runs the provisioner or owns Chrome, the profile, or the
runner's checkout credentials. It must not have access to the runner
account or a host container socket.

Run `verify-inputs.sh` from the trusted checkout to validate the execution
identity, target SHA, and installed Chrome binary. The #5307 fixture needs
a verified executable-input mode for this lane. That mode must use the
root-owned browser validated here instead of extracting to a mutable
alternate path. Run the named Rust lifecycle test with
`NESSION_CHROME_FIXTURE_EXECUTABLE` set to the verified path. Keep the
fixture's ordinary developer mode separate from runner provisioning.
The fixture must report exactly one executed test, both renderer
observations, and bounded teardown. The workflow attests these results
against its exact source SHA and Run/Attempt through the existing CI
evidence architecture. An ordinary green check without the fixture
execution remains insufficient for SC-02 and SC-04.

## Owner decision before activation

The repository owner must approve a disposable runner, the dedicated UID,
the exact browser path and archive, and loading the scoped AppArmor
profile. The owner must also approve the trusted workflow entry point and
receipt route. The canary must confirm that no-new-privileges and the
scoped AppArmor transition work together on the approved runner, that
candidate code cannot obtain sudo or runner credentials, and that the
final exact-head job log proves real sandbox enforcement and teardown.
Do not load a profile or change any host setting from this proposal.

[Chromium's AppArmor user namespace guidance](https://chromium.googlesource.com/chromium/src/+/main/docs/security/apparmor-userns-restrictions.md)
· [Managed Chrome requirement](https://github.com/BestNathan/nession/issues/5307)
· [Native host requirement](https://github.com/BestNathan/nession/issues/5308)
