# Agent-owned Chrome runtime

Chrome is an Agent-local capability. The Agent composes one Chrome manager and
one extension in the existing Protocol Kernel manifest. Availability changes
with the local browser and connection state. The seven lifecycle contracts
remain registered for the lifetime of the manager. Chrome creates no Session,
Agent registration, or public endpoint.

## Identity and attachment

A durable Agent-scoped `chrome_id` names a managed instance or an explicitly
paired external profile. Each successful launch or attachment replaces the
`instance_id`. A lifecycle mutation must match the current generation, including
a missing generation for a stopped instance. The Agent checks its own identity
before resolving the instance. The external adapter receives a generation-bound
attachment from `ChromeManager::attach_external`, replaces its authorized tab
inventory through that attachment, and retires it on disconnect. The registry
maps local grant IDs to opaque tab handles. Replacing or retiring an attachment
withdraws its inventory. External lifecycle operations cannot stop Chrome or
remove browser data. [Extension installation, local approval and tab grants](../../extensions/chrome/README.md)

## Managed browser

Set `executable` in the Agent's `[chrome]` configuration to an absolute path to
Chrome or Chromium 136 or later. The Agent probes the version and display
prerequisites. With no usable executable, the manager still serves registry
operations and reports managed launch unavailable. The launcher supplies an
independent profile and a private DevTools pipe. Startup proceeds only after
the browser answers its bounded readiness check. Chrome retains its own
sandbox and fails startup if it cannot initialize it. No arbitrary flags,
public debug port, or default profile selection are exposed by the contracts.

The host allocates `$NESSION_HOME/agent/plugins/chrome/` through the existing
[extension data allocator](extension-context-and-env.md). One manager holds
the private registry lock. Each instance owns its configuration, generation
marker and managed profile directory. Persistent profiles survive stop and
require explicit confirmation for deletion. Ephemeral profile storage is
cleaned after confirmed exit. A live child handle supplies signal authority.
On restart the manager never adopts or signals a recorded PID. It can retire
a previous generation when that PID is absent. A remaining or unverifiable
marker reports unavailable and blocks restart or purge until the old launch
can be resolved.

## Linux fixture

Run `bash crates/nession-chrome/fixtures/linux-sandbox.sh <exact-commit>`
on an approved disposable Linux x86_64 runner as a non-root user. The runner
must permit Chrome's renderer sandbox to create namespaces. The fixture pins
the browser archive and verifies its digest. It checks each browser's actual
renderer against its browser process for a deeper PID namespace, additional
seccomp filters, and `NoNewPrivs`. It also checks renderer exit after shutdown.
The acceptance receipt belongs to the trusted run that executes this fixture.

[Agent protocol architecture](protocol.md) · [Chrome runtime requirement](https://github.com/BestNathan/nession/issues/5307)
