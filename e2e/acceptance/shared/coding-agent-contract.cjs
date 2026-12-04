'use strict';

const { checked, targetSha } = require('./mcp-cases.cjs');

// Tree identities at the original #4949 staging merge. These three trees
// own the shared runtime, its generated wire bindings and the Web consumer.
const codingAgentBaseline = {
  'crates/nession-coding-agent': '658cfc9051a116756dcc772c937ce286a365bb8d',
  'web/src/capabilities/coding-agent': '131aa825c3c3a8d121adf90559053fa1748a6e95',
  'web/src/generated/protocol/coding-agent': 'dbaa001d077615cbd58f29478f7e6c4ecb1f93e1',
};

const existingProviderBaseline = {
  'crates/nession-agy': 'c676619c28996bcedce97889fbd7250e37c1b302',
  'crates/nession-claude-code': 'ba6e9e4b731b0a638ecdd381b399b4e164c9aa2f',
};

function verifySourceTrees(trees) {
  const sha = targetSha();
  for (const [directory, expected] of Object.entries(trees)) {
    const current = checked('git', ['rev-parse', sha + ':' + directory], 10000).trim();
    if (current !== expected) throw new Error('The original #4949 source tree changed: ' + directory);
  }
  return sha;
}

module.exports = { codingAgentBaseline, existingProviderBaseline, verifySourceTrees };
