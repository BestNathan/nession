'use strict';
// SC-01 (#4760): the packaged Server and Agent Nginx front doors route GET and
// OPTIONS /probe to the real Rust probe owner. The real proof speaks HTTP
// through the actual `runtime-tools` stage of all four packaged variants
// (full/prebuilt × Server/Agent) and through the entrypoint-generated HTTPS
// front door; it also checks that unknown paths remain the SPA and that
// /health, /api, /mcp and the SPA fallback are unchanged. The source contract
// Gate owns the deterministic template/entrypoint/variant copy rules.
const { run, checked } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const output = checked('node', ['scripts/probe-image-ingress.test.mjs'], 540000);
  const line = output.split(/\r?\n/)
    .find((item) => item.startsWith('PROBE_IMAGE_INGRESS_TEST PASS'));
  if (!line) {
    throw new Error('the packaged nginx probe proof did not complete: ' + output.slice(-2500));
  }
  evidence.push({
    type: 'runtime',
    value: line.slice('PROBE_IMAGE_INGRESS_TEST PASS '.length),
  });
  return 'All four packaged Server/Agent Nginx variants and the generated HTTPS front door forward GET/OPTIONS /probe to the real Rust backend, preserve the 204/marker/no-store/CORS contract, and leave /health, /api, /mcp and the SPA fallback unchanged';
});
