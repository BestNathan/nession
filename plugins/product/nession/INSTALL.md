# Install the Nession product plugin

Choose a release version. Download its ZIP and `checksums.txt` from the Nession GitHub Release, then verify the ZIP against the recorded SHA-256. To install from Git, clone only the distribution branch. Check out the published tag for your chosen version.

```sh
git clone --single-branch --branch plugins https://github.com/BestNathan/nession.git nession-plugins
cd nession-plugins
git fetch --no-tags origin tag plugins/v<VERSION>
git checkout plugins/v<VERSION>
```

## Codex and ChatGPT

From Codex, add the checked-out directory with `codex plugin marketplace add /path/to/nession-plugins`. Use `codex plugin list` to inspect the marketplace and `codex plugin add nession@nession-plugins` to install. Configure the HTTPS endpoint and Bearer authentication for your instance in Codex's native MCP settings. Follow the bundled `nession` Skill's MCP reference to obtain the endpoint and token. For an update, check out the new tag, then remove and reinstall the plugin from that checkout. Use `codex plugin remove nession@nession-plugins` to uninstall.

Where ChatGPT supports ZIP import, use the standard archive. Configure MCP separately using the client-supported authentication mechanism. If that surface cannot supply your Nession instance's Bearer authentication, MCP remains disconnected. Use the workspace plugin controls to inspect the import, replace it with an updated ZIP or remove it.

## Claude Code

Run `claude plugin marketplace add /path/to/nession-plugins` and `claude plugin install nession@nession-plugins`. Provide your instance's complete HTTPS MCP URL and its Bearer token through Claude's plugin configuration. Use `claude plugin list` for installation status and `claude plugin details nession@nession-plugins` to inspect the components. To update, check out the new tag, run `claude plugin marketplace update nession-plugins`, then run `claude plugin update nession@nession-plugins`. Restart Claude after updating. Use `claude plugin uninstall nession@nession-plugins` to remove the plugin.

## Antigravity CLI

Extract the AGY ZIP or open the `packages/agy/nession` directory from the selected checkout. Run `agy plugin install /path/to/nession` and inspect the installation with `agy plugin list`. The plugin starts disabled until you set the complete HTTPS MCP URL and Bearer token in `/plugin`. To update, uninstall with `agy plugin uninstall nession` and install the new version's directory, then complete setup again.

Installing a plugin makes its Skills available according to the client's activation rules. Confirm MCP access separately from installation in the native client. Supply credentials through the client and use a credential scoped to the target Nession instance. Native installation and Skill discovery were exercised in disposable profiles. The installation checks do not verify authenticated MCP access or whether a client preserves credentials across replacement.
