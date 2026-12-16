# Nession Chrome extension

The MV3 extension gives the owner of a Chrome profile a local pairing and
tab-sharing control. Each installation generates its own profile identifier.
Sharing requires an attached local Agent and explicit approval for the active
HTTP or HTTPS page. The extension has no host permissions. It sends only
authorized origins, opaque grant identifiers and access modes. Navigation,
tab removal, revocation and a lost connection discard local grants. Reconnect
publishes a fresh inventory and requires the user to share pages again.

The Native Messaging executable is `nession-chrome-bridge`. A browser host
manifest pins the permitted extension origin. Its launcher pins the executable
and a selected Agent's private Unix socket before appending Chrome's origin
argument. The bridge checks the origin, socket directory and endpoint modes,
and the kernel-reported peer UID before exchanging bounded, typed messages.
Chrome permits up to 1 MiB from the host and 64 MiB to the host. The adapter
caps both directions at 16 KiB and accepts a single reply to each request.
See [Chrome Native Messaging](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging).

## Disposable browser preflight

From the repository root:

```sh
cargo build --locked -p nession-chrome-bridge
cargo test --locked -p nession-chrome-bridge
cd extensions/chrome
npm ci
npm run build
npx playwright install chromium
npm run test:browser
```

The browser test installs the built extension and exact-origin host manifest
into two disposable Chrome for Testing profiles. It uses a temporary same-user
Unix socket and a simulated Agent peer. Playwright opens the packaged popup
document as an extension page. A fixture-only manifest permission gives it
access to loopback tab metadata. The shipping build uses Chrome's
[activeTab permission](https://developer.chrome.com/docs/extensions/develop/concepts/activeTab).

## Integration status

[#5307](https://github.com/BestNathan/nession/issues/5307) owns the Agent
registry, instance generations and opaque protocol tab handles. The adapter's
private transport and credential store are available for integration. The
Agent still needs to allocate its Chrome ExtensionContext, verify the bridge
peer UID on inbound connections, host the pairing approval flow and map
adapter inventory to the registry. The bridge exchanges no page commands.
Trusted Linux and OS-level acceptance, production manifest installation and
release/development identities, and debugger attachment and teardown remain
pending under [#5308](https://github.com/BestNathan/nession/issues/5308).
