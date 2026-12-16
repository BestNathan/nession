# Codex Provider for the common Coding Agent runtime

This historical record describes the original [#4950](https://github.com/BestNathan/nession/issues/4950)
delivery under the [#4949](https://github.com/BestNathan/nession/issues/4949)
Provider contract. The [Coding Agent architecture](../../architecture/coding-agent.md)
owns the current behavior introduced by [#5093](https://github.com/BestNathan/nession/issues/5093)
and [#5094](https://github.com/BestNathan/nession/issues/5094).

The original implementation established that the native Remote TUI and a
private App Server could share a single Thread in an Agent-owned native tmux
Session. The Session supplied the working directory and Codex configuration.
The Agent verified the Session incarnation and the exact Window and Pane
before operating on managed resources. The original release used a fixed
Codex build and kept the App Server running after TUI exit to read its bound
Thread. The current provider resolves the installed CLI at enter and reads
authorized persistent history independently of that endpoint.

The [original isolated verifier](../../../e2e/acceptance/cases/4950/SC-05/verify.cjs)
and [Claude and Antigravity regression verifier](../../../e2e/acceptance/cases/4949/SC-09/verify.cjs)
identify the historical acceptance surfaces. The digest pins in native Case
provisioning reproduce test inputs. The Issue receipts retain the verifier
source and results from the original delivery.
