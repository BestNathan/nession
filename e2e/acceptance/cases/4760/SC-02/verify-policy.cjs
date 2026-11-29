'use strict';
// SC-02 supporting proof (#4760): a failed HTTP reachability observation is
// not transport authority. AddressAttachPolicy keeps a healthy Relay/P2P route
// across latency/membership jitter, and only a real transport failure retires
// it. This is the non-browser half of "healthy WS remains eligible on
// ambiguous failure"; the browser verifier proves the live socket stays open.
const { run } = require('../../../shared/mcp-cases.cjs');
const { runWebTests } = require('../../../shared/ws-recovery-cases.cjs');

run(({ evidence }) => {
  const passed = runWebTests([
    'src/platform/attach/__tests__/unit/AddressAttachPolicy.test.ts',
  ]);
  evidence.push({
    type: 'runtime',
    value: 'AddressAttachPolicy healthy-route preservation: ' + passed +
      ' exact-SHA assertions (latency-only reorders and membership churn never migrate a healthy route; a real transport failure still rotates)',
  });
  return 'A probe observation never retires a healthy WebSocket route; only a real transport failure does';
});
