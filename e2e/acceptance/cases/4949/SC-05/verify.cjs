'use strict';

const { run, checked, checkedJson, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');
const { codingAgentBaseline, verifySourceTrees } = require('../../../shared/coding-agent-contract.cjs');

run(({ evidence }) => {
  const sha = verifySourceTrees(codingAgentBaseline);
  const metadata = checkedJson('cargo', ['metadata', '--no-deps', '--format-version', '1'], 30000);
  const codex = metadata.packages.find(pkg => pkg.name === 'nession-codex');
  const agent = metadata.packages.find(pkg => pkg.name === 'nession-agent');
  if (!codex || !agent) throw new Error('Missing the Codex provider or the composing Agent');
  const dependencies = codex.dependencies.map(dep => dep.name);
  if (!dependencies.includes('nession-coding-agent') ||
      dependencies.some(name => ['nession-claude-code', 'nession-agy'].includes(name)) ||
      !agent.dependencies.some(dep => dep.name === 'nession-codex')) {
    throw new Error('Codex is not composed through the common contract independently of existing providers');
  }
  const assertion = 'refuses_active_waiting_and_unknown_before_sending';
  assertRan(crateTests('nession-codex', ['--test', 'native_status', assertion], 900000), [assertion]);
  checked('cargo', ['check', '-p', 'nession-agent', '--lib'], 900000);

  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha +
      ': Cargo compiled the real Codex provider in the Agent and the native-state contract test passed. The shared runtime, generated wire bindings and Web consumer matched their original #4949 merge trees. Codex depends on the common provider crate and has no Claude or AGY dependency. Real staging native execution is tracked in #4950.',
  });
  return 'Codex uses the unchanged common runtime without a Claude or AGY dependency.';
});
