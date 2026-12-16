# Codex Provider for the common Coding Agent runtime

This design records the original delivery and acceptance. The current provider
contract and history ownership are in the [Coding Agent architecture](../../architecture/coding-agent.md).
[#5094](https://github.com/BestNathan/nession/issues/5094) supersedes this
record’s launch version pin and runtime-scoped history.

[#4950](https://github.com/BestNathan/nession/issues/4950) delivers Codex through the existing [#4949](https://github.com/BestNathan/nession/issues/4949) Provider contract.

A verified native Nession Session can launch a private Codex App Server and native Remote TUI in separate Agent-owned windows of that Session. Both windows inherit the native tmux Session context and start at its observed working directory. The Agent verifies Session incarnation and exact window and pane ownership before using or removing these resources. Launches inside a managed Sandbox are unavailable until the existing Sandbox owner can prove both processes use the same execution boundary.

Pin Codex 0.173.0 for initial compatibility. Launch a new Remote TUI on the private server for a new Thread. Bind its native Thread only when the server independently identifies one loaded Thread. Resume accepts an explicit previously verified Thread in the same runtime and scope. Preserve the App Server when closing the TUI window so the Thread remains readable and the original shell is retained.

Before every submit, verify the Session incarnation, managed runtime, exact Thread and current native Thread state. Send literal text in an ordinary native turn request only after observing idle. Active or waiting state returns the existing Conflict refusal. Unreadable or unknown state refuses submission. A lost response after a possible write remains indeterminate. The common service retains its existing request replay responsibility.

A native TUI submission can arrive between the state read and RPC submission. The direct socket design leaves that race open. Interrupt-then-submit and a user-facing busy behavior parameter are deferred. Existing public version 1 contracts remain compatible. They expose Conflict when the preflight observes a busy Thread.

Pin the execution and schema compatibility in focused tests, then validate real native TUI and RPC interaction with the same App Server and Thread in isolated staging. Use a deterministic loopback Responses endpoint to exercise the actual binary without deployment credentials. Record observations independently of upstream version claims. Full concurrency guarantees and unproven Sandbox support remain pending.

## Verification matrix

| Configuration | Verified contract |
| --- | --- |
| Codex CLI 0.173.0 in an Agent-owned native tmux Session | A private Unix socket serves the native Remote TUI and the common RPC client. The Session supplies the effective working directory and Codex configuration. Exit preserves the Session and its managed App Server so an explicit resume can restore the same Thread. |
| Unknown version, prerelease suffix, missing binary or failed version probe | The exact-version probe rejects the executable before launching a provider runtime. |
| Managed native runtime after TUI exit | The common history APIs can read the bound Thread in its authorized runtime scope. The common service paginates the messages. A foreign Agent, previous Session incarnation or different Thread is refused. |
| Managed Sandbox or manually launched Codex without a verified binding | Managed launch or control is unavailable through this provider. |

The [native version and state tests](../../../crates/nession-codex/tests/native_status.rs) exercise the preflight on the PR source. The [isolated staging verifier](../../../e2e/acceptance/cases/4950/SC-05/verify.cjs) pins Linux release archive digests and runs the real native Session fixture. That fixture uses the shared Agent endpoint for submission, explicit turn cancellation and inactive history pagination. The shared [Claude and AGY regression proof](../../../e2e/acceptance/cases/4949/SC-09/verify.cjs) checks the existing providers on the same contract baseline.
