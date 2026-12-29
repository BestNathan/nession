'use strict';
// #4860 SC-06: on the exact staging SHA the real Server-embedded,
// Agent-embedded, Server-routed standalone and explicit direct-Agent
// standalone MCP hosts all route capture/input to the intended Agent and
// return native MCP ImageContent beside typed structured metadata. An
// unchanged Tool keeps working, an Agent that does not implement the typed
// reply fails truthfully, unauthorized and oversized calls are refused before
// any target runs, and terminal content never reaches diagnostics.
//
// The named tests are the same ones Quality runs; a Case is the merged-staging,
// source-aligned proof that this evidence belongs to the acceptance SHA.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = { ...isolatedTmuxEnv('nession-4860-sc06'), RUST_TEST_THREADS: '1' };

  const hosts = crateTests('nession-workspace-tests',
    [
      '--test', 'integration',
      'standalone::session_capture_and_input_are_native_across_hosts',
    ],
    900000,
    env,
  );
  assertRan(hosts, [
    'standalone::session_capture_and_input_are_native_across_hosts',
  ]);

  const logCap = crateTests(
    'nession-common',
    ['--lib', 'logging::tests::the_mcp_sdk_log_cap_holds_even_at_trace'],
    300000,
    env,
  );
  assertRan(logCap, ['logging::tests::the_mcp_sdk_log_cap_holds_even_at_trace']);

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the real Server-embedded, real Agent-embedded, Server-routed standalone and explicit direct-Agent standalone hosts each applied an ordered two-action input (' +
      'delivery=applied, applied_actions=2) to the one targeted Agent, then captured text, image and both modes; every route named the same durable instance and the created Session was visible to an unchanged nession_agent_list_sessions',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': image and both modes returned a native rmcp ImageContent block on every route with image/png MIME and a decodable PNG signature whose byte_length matches the block and whose pixel geometry is cols×8 by rows×16; structuredContent carried the descriptor but never base64, and image-only mode carried no screen text',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an Agent that does not implement the typed reply failed as unavailable naming typed capture with no structuredContent (no fallback to another Agent); stale instances conflicted on every route; image+history and a 65-action batch were refused as invalid_argument before reaching a target; a wrong credential received 401 with an empty body',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': with the MCP SDK capped at INFO under a trace-level diagnostics subscriber, neither the captured screen marker nor the typed input text appeared in the captured logs on any host route, and the shipped logging filter proved the cap holds at trace',
  });

  return 'All four real MCP host shapes routed to the intended Agent, returned native PNG ImageContent with typed metadata, refused unsupported/unauthorized/oversized/stale calls truthfully, and kept terminal content out of diagnostics.';
});
