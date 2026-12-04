# Codex Provider for the common Coding Agent runtime

[#4950](https://github.com/BestNathan/nession/issues/4950) delivers Codex through the existing [#4949](https://github.com/BestNathan/nession/issues/4949) Provider contract.

A verified native Nession Session can launch a private Codex App Server and native Remote TUI in separate Agent-owned windows of that Session. Both windows inherit the native tmux Session context and start at its observed working directory. The Agent verifies Session incarnation and exact window and pane ownership before using or removing these resources. Launches inside a managed Sandbox are unavailable until the existing Sandbox owner can prove both processes use the same execution boundary.

Pin Codex 0.173.0 for initial compatibility. Launch a new Remote TUI on the private server for a new Thread. Bind its native Thread only when the server independently identifies one loaded Thread. Resume accepts an explicit previously verified Thread in the same runtime and scope. Preserve the App Server when closing the TUI window so the Thread remains readable and the original shell is retained.

Before every submit, verify the Session incarnation, managed runtime, exact Thread and current native Thread state. Send literal text in an ordinary native turn request only after observing idle. Active or waiting state returns the existing Conflict refusal. Unreadable or unknown state refuses submission. A lost response after a possible write remains indeterminate. The common service retains its existing request replay responsibility.

A native TUI submission can arrive between the state read and RPC submission. The direct socket design leaves that race open. Interrupt-then-submit and a user-facing busy behavior parameter are deferred. Existing public version 1 contracts remain compatible. They expose Conflict when the preflight observes a busy Thread.

Pin the execution and schema compatibility in focused tests, then validate real native TUI and RPC interaction with the same App Server and Thread in isolated staging. Use a deterministic loopback Responses endpoint to exercise the actual binary without deployment credentials. Record observations independently of upstream version claims. Full concurrency guarantees and unproven Sandbox support remain pending.
