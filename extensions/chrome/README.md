# Nession Chrome extension

Pair a Chrome profile with the local Nession Agent, then choose which active
pages to share. The popup shows whether the Agent is offline, requires pairing,
or denied permission. A grant applies to one current page and can be read-only
or interactive. Chrome shows its debugger indicator while a grant is active.
Navigation, tab close, the browser's Cancel control, revocation and a lost
connection discard the corresponding grants. Reconnect publishes an empty
inventory and asks the user to share pages again.

## Release download

For a Nession tag `vX.Y.Z`, download `nession-chrome-extension-X.Y.Z.zip`,
`chrome-extension-release.json` and `checksums.txt` from the same GitHub Release
as the CLI and Agent. The receipt records schema version 1, the tag, source
commit, archive filename, byte size, SHA-256, extension manifest version
(`extension_version`), release extension ID and exact compatible Nession version
(`compatible_nession`). Match both local CLI and Agent to that version. Check
the Release asset digest and checksum before extracting into a stable directory.
The Release ZIP contains the manifest at its root.

Run `nession chrome install --extension-dir /absolute/path/to/extracted-directory`.
Enable Developer mode on `chrome://extensions`, choose **Load unpacked**, select
that directory, then use `nession chrome pair` and enter the code in the popup.
A GitHub download requires these manual Chrome steps. Chrome Web Store
distribution is a separate channel. CRX sideloading is unsupported as the
default installation path on ordinary macOS and Windows.

## Build and register

Build the CLI and Agent from the same repository revision as the extension.

```sh
cargo build --locked -p nession-cli -p nession-agent
npm ci --prefix extensions/chrome
npm run build --prefix extensions/chrome
nession chrome install --extension-dir extensions/chrome/dist
nession chrome status
nession chrome pair
```

Load the built `dist` directory in Chrome and paste the one-time approval code
into the popup. `nession chrome uninstall` removes the selected registration and
launcher. Chrome profiles are left in place. The installed manifest allowlists
one extension origin and the launcher pins an absolute CLI executable and
Agent runtime socket path. The CLI uses the supported user-level Chrome
registration directory on Linux and macOS. `--chrome-data-dir` selects an
explicit directory, for example a disposable profile used by a smoke test.

The bundled public identity is chosen at build time. For local development,
use `npm run build:development --prefix extensions/chrome` and
`nession chrome --development install --extension-dir extensions/chrome/dist`.
The development and release channels have separate extension IDs and native
host names. These are unpacked bundles.

## Authority and transport

Chrome's [activeTab permission](https://developer.chrome.com/docs/extensions/develop/concepts/activeTab)
supplies the tab's URL after the toolbar action. The extension accepts only
explicitly selected HTTP(S) pages, excludes incognito and browser-internal
pages, and sends only approved origins, local grant identifiers and access modes. It can attach and detach its debugger for those tabs. The
manifest keeps only `activeTab`, `debugger`, `nativeMessaging`, and `storage`
(no `tabs` permission and no `host_permissions`).

Under **Remote access** in the paired popup, users can explicitly opt in to
**Allow AI to use this browser remotely** (default off) and optionally mark
the profile as **Default profile for browser tasks**. When enabled and Chrome
permissions are ready, the Agent may directly open bounded inactive background
tabs (`active: false`, max 8) for valid `http`/`https` URLs without secondary
per-origin remote approval (#5767). An optional **Restrict to allowed domains**
toggle (default off = all valid `http`/`https` domains allowed) lets you add
or remove normalized domains (matching each domain and all `*.domain`
subdomains on strict dot boundaries) or IP literals (exact match only).
Allowlist settings persist in `chrome.storage.local`, sync to the local Agent,
and are enforced fail-closed (`chrome_domain_not_allowed`) on both the Agent
and extension during `tab_open`, `navigate`, and redirects (detaching
immediately on disallowed redirect). Forbidden schemes (`chrome://`, `file://`,
`javascript:`, `data:`, `about:blank`) and URL userinfo credentials remain
strictly denied. Turning remote access off immediately detaches owned
background tabs without affecting manual tab sharing. The bridge carries
pairing, authenticated inventory, capability and allowlist state, and
unpairing messages. Page actions and streams belong to their separate
contracts.

The bridge verifies the launch origin, checks the private Unix endpoint and
kernel peer UID, and exchanges at most one reply per request. The Agent
independently checks inbound peer UID and binds credentials to its identity
and the profile's durable installation ID. The approved code is single-use
and expires after two minutes. Pairing credentials expire after 30 days and
rotate on re-pair. The Agent stores credential digests under its Chrome
extension data root. Chrome stores only its scoped local credential. The
socket lives in the Agent's private process runtime directory.

On `nession chrome upgrade` and `nession chrome rollback`, the local CLI sends
an admin-only `reload_extension` dispatch over the same-UID native socket
(`chrome-native.sock`). Only extensions that advertise
`supports_extension_reload: true` receive the push control frame (legacy
`<= v1.10.0` extensions stay connected without receiving unknown frames). The
extension validates `request_id`, `target_version`, and its own runtime ID,
persists `last_reload_attempt` in `chrome.storage.local` with a 30-second
same-pair cooldown to prevent reload loops, best-effort detaches active
debugger grants (bounded to 500 ms), and invokes `chrome.runtime.reload()`
without requiring any additional MV3 permissions.

[Chrome Native Messaging](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging)
allows up to 1 MiB from the host and 64 MiB to the host. This adapter caps
both directions at 16 KiB. The [Agent registry](../../docs/architecture/chrome-runtime.md)
assigns instance generations and a new tab handle when a grant changes.

## Disposable browser test

```sh
cargo test --locked -p nession-chrome-bridge
npx --prefix extensions/chrome playwright install chromium
npm run test:browser --prefix extensions/chrome
```

The browser fixture starts a real standalone Agent with a private runtime,
registers the CLI native host into two disposable Chrome for Testing profiles,
and launches Chromium with its sandbox enabled. A test-only CDP connection
triggers Chrome's toolbar action to verify real active-tab permission.
Playwright drives the packaged popup document and checks debugger access
only on the disposable fixture tabs. The fixture also reloads the extension
through Chrome’s extensions page and restarts the Agent and browser profiles.

## Install and manage a released bundle

With a Nession release that ships a Chrome extension, run:

```sh
nession chrome install
nession chrome status
nession chrome pair
```

Install resolves the exact CLI version and checks the running Agent version
when available. The CLI verifies the published GitHub Release, its direct
commit tag, the asset digests and the extension manifest before registration.
Use the printed **Load unpacked** path in Chrome Developer mode. Paste the
one-time code into the popup, then choose the pages to share.

Example output (the profile-specific directory varies):

```text
Chrome extension 0.1.0 from vX.Y.Z (<source commit>)
Load unpacked: /home/user/.nession/chrome/<profile-key>/installed/current
Requires CLI/Agent X.Y.Z
Agent X.Y.Z, connected Chrome profiles: 1
```

After explicitly updating the CLI and Agent to a compatible release, run
`nession chrome upgrade`. By default, both `nession chrome upgrade` and
`nession chrome rollback` trigger automatic hot-reload of connected,
reload-capable Chrome profiles via the local native bridge and wait up to 5
seconds for re-attachment on the target version (Developer mode must remain
enabled in `chrome://extensions` for Chromium to reload unpacked bundles). Pass `--no-reload` to skip
automatic hot-reload. Because on-disk activation is authoritative, if the
Agent is offline, Chrome is closed, a legacy (`<= v1.10.0`) extension cannot
self-reload, an unmanaged directory is loaded, or the wait times out, the CLI
still exits 0 and prints instructions to click Reload manually in
`chrome://extensions`.
`nession chrome rollback` reactivates the previous compatible bundle.
`nession chrome uninstall` removes managed bundles and the native host.
The browser profile, permissions and pairing remain under Chrome's control.
The original `--extension-dir` registration and development channel remain
available for source builds.

For offline installation transfer the ZIP and its release JSON together.
Obtain the SHA-256 **of the metadata asset** independently from the trusted
GitHub Release asset record and supply its 64 hex digits:

```sh
nession chrome install --bundle-dir /media/release --metadata-sha256 "$METADATA_SHA256"
```

The same inputs work with `upgrade`. Use `--version X.Y.Z` to explicitly
select the matching release. Installation uses the selected CLI and does
not start or upgrade a daemon.
