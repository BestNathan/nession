# Install the Nession product plugin

Choose a release version. Download its ZIP and `checksums.txt` from the Nession GitHub Release, then verify the ZIP against the recorded SHA-256. To install from Git, clone only the distribution branch. Check out the published tag for your chosen version.

```sh
git clone --single-branch --branch plugins https://github.com/BestNathan/nession.git nession-plugins
cd nession-plugins
git fetch --no-tags origin tag plugins/v<VERSION>
git checkout plugins/v<VERSION>
```

## Codex and ChatGPT

The standard package bundles root `mcp.json` targeting the production Nession MCP endpoint (`https://mcp-nession.bestnathan.top/mcp`) with OpenAI OAuth (`cimd` client mode, `nession:mcp` scope) alongside the approved product Skills.

From Codex, add the checked-out directory with `codex plugin marketplace add /path/to/nession-plugins`. Use `codex plugin list` to inspect the marketplace and `codex plugin add nession@nession-plugins` to install. Connect to Nession MCP through OAuth discovery: open the Standalone-hosted Nession authorization page, sign in with your Standalone inbound MCP token (never enter it in a static API-key field), and approve access. For an update, check out the new tag, then remove and reinstall the plugin from that checkout. Use `codex plugin remove nession@nession-plugins` to uninstall.

Where ChatGPT supports ZIP import, use the standard archive. ChatGPT recognizes the bundled `mcp.json` and initiates OAuth discovery against Nession's Standalone-hosted login page. Enter your Standalone inbound MCP token on the Nession login page to mint an ephemeral OAuth token (the original root token is never returned to the client). Use the workspace plugin controls to inspect the import, replace it with an updated ZIP, or remove it.

**MVP scope and restart behavior:** The `nession:mcp` OAuth grant provides super-administrator (admin-equivalent) MCP operations on the target Standalone instance. Derived OAuth tokens and refresh state are process-ephemeral by design: restarting or upgrading the Standalone MCP service invalidates all derived OAuth tokens, and the client must reauthorize after receiving `401` / failed refresh. Direct static bearer clients continue to work across restarts.

## Claude Code

Run `claude plugin marketplace add /path/to/nession-plugins` and `claude plugin install nession@nession-plugins`. Provide your instance's complete HTTPS MCP URL and its Bearer token through Claude's plugin configuration. Use `claude plugin list` for installation status and `claude plugin details nession@nession-plugins` to inspect the components. To update, check out the new tag, run `claude plugin marketplace update nession-plugins`, then run `claude plugin update nession@nession-plugins`. Restart Claude after updating. Use `claude plugin uninstall nession@nession-plugins` to remove the plugin.

## Antigravity CLI

Extract the AGY ZIP or open the `packages/agy/nession` directory from the selected checkout. Run `agy plugin install /path/to/nession` and inspect the installation with `agy plugin list`. The plugin starts disabled until you set the complete HTTPS MCP URL and Bearer token in `/plugin`. To update, uninstall with `agy plugin uninstall nession` and install the new version's directory, then complete setup again.

Installing a plugin makes its Skills available according to the client's activation rules. Confirm MCP access separately from installation in the native client. Supply credentials through the client and use a credential scoped to the target Nession instance. Native installation and Skill discovery were exercised in disposable profiles. The installation checks do not verify authenticated MCP access or whether a client preserves credentials across replacement.
