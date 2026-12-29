#!/usr/bin/env node
// Repository quality consumers must not drop an existing blocking Gate during
// migration. This is a structural regression contract, not a second ruleset.
// Every invariant still lives in gates/checks/<id>.sh or its domain implementation.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveWorkflowPath } from './workflow-conventions.mjs';

// Workflow path identity is owned by workflow-conventions, not duplicated in
// this Gate's consumer command matrix. The matrix owns only required commands.
const wf = (id) => resolveWorkflowPath(id);

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const required = [
  [
    wf('ci-quality'),
    [
      'node scripts/ci/quality-plan.mjs ../source "$RUNNER_TEMP/quality-impact.json"',
      './gates/run "$GATE_ID"',
      'node scripts/ci/quality-atomic-receipts.mjs verify-matrix "$RUNNER_TEMP/quality-plan/quality-impact.json"'
    ]
  ],
  ['gates/suites/quality-web-ci.gates', [
    'design-system-full','web-eslint','web-typecheck','web-test-unit','web-test-integration',
    'design-token-boundary-selftest','pre-push-diff-base-selftest','acceptance-executor-selftest',
    'acceptance-agent-selftest','web-build-artifact-selftest',
  ]],
  [
    wf('release-staging'),
    [
      "./gates/run --suite quality-rust",
      "./gates/run web-eslint web-typecheck web-test-unit web-test-integration",
      "./gates/run release-version-consistency"
    ]
  ],
  [
    wf('release-production'),
    [
      "./gates/run release-version-consistency",
      "./gates/run --suite quality-rust",
      "./gates/run web-eslint web-typecheck web-test-unit web-test-integration",
      "./gates/run --suite quality-native"
    ]
  ],
  [
    wf('e2e-tests'),
    [
      "./gates/run design-system-browser",
      "./gates/run e2e-visual-scoped",
      "./gates/run e2e-playwright"
    ]
  ],
  [
    wf('acceptance-orchestrator'),
    [
      "./gates/run --suite acceptance-tooling"
    ]
  ],
  [
    wf('acceptance-orchestrator-background'),
    ["./gates/run requirement-acceptance-close"]
  ],
  [
    wf('agent-sc-acceptance'),
    [
      "./gates/run requirement-acceptance-selftest acceptance-executor-selftest acceptance-agent-selftest acceptance-ci-evidence-selftest",
      "./gates/run requirement-acceptance-selftest acceptance-executor-selftest"
    ]
  ],
  [
    wf('e2e-scenario-smoke'),
    [
      "./gates/run terminal-attach-resume-selftest acceptance-runtime-contract"
    ]
  ],
  [
    wf('acceptance-case-ingest'),
    [
      "./gates/run requirement-acceptance-selftest acceptance-executor-selftest acceptance-case-ingest-selftest"
    ]
  ],
  [
    wf('agent-provider-smoke'),
    [
      "./gates/run agent-provider-contract acceptance-agent-selftest agent-workflow-telemetry"
    ]
  ],
  [
    wf('agent-issue-audit'),
    [
      "./gates/run issue-contract-selftest",
      "./gates/run issue-contract-selftest issue-audit-agent-selftest issue-audit-cursor-selftest"
    ]
  ],
  [
    wf('metrics-agent-telemetry'),
    [
      "./gates/run agent-workflow-telemetry"
    ]
  ],
  // Repository Health consumes evidence; these verification Gates are owned
  // by Quality's tooling/Rust suites, not the periodic collector.
  ['gates/suites/quality-tooling.gates', ['repo-health-selftest','repo-metrics-selftest','agent-workflow-telemetry']],
  [
    "justfile",
    [
      "./gates/run --suite quality-rust",
      "./gates/run web-eslint web-typecheck",
      "./gates/run web-test-unit web-test-integration"
    ]
  ]
];
const legacy = /(?:^|\n)\s*(?:-\s*)?(?:run:\s*)?(?:node|bash)\s+(?:scripts|e2e)\/[^\n]*(?:\s(?:self-test|--self-test))(?:\s|$)/m;
// Bounded transitional allowlist for #5230: ci-quality.yml retains legacy inline
// producers until #5231 retires them after accepted activation.
const rawBlockingAllowlist = new Set([
  wf('ci-quality'),
]);
const rawBlockingCheck = /(?:^|\n)\s*(?:-\s*)?(?:run:\s*)?(?:(?:bash\s+)?\.?\/?scripts\/native-macos-runtime-check\.sh|cargo\s+test\s+-p\s+nession-runtime\s+--test\s+ws_runtime_baseline|node\s+--test\s+scripts\/repository-analytics\/native-parser-check\.mjs|node\s+scripts\/repository-analytics\/verify-real\.mjs|(?:"\$RUNNER_TEMP\/actionlint"|actionlint)\s+-shellcheck=)(?:\s|$)/m;

function verify(load) {
  const problems = [];
  for (const [file, commands] of required) {
    const content = load(file);
    if (content == null) { problems.push(file + ': missing workflow/recipe'); continue; }
    const commandsInLines = new Set(content.split(/\r?\n/).map(line =>
      line.trim().replace(/^run:\s*/, '')));
    for (const command of commands) {
      if (!commandsInLines.has(command)) problems.push(file + ': missing canonical consumer ' + command);
    }
    if (file.startsWith('.github/workflows/') && legacy.test(content)) {
      problems.push(file + ': legacy raw Node/Bash self-test command remains outside the Gate runner');
    }
    if (file.startsWith('.github/workflows/') && !rawBlockingAllowlist.has(file) && rawBlockingCheck.test(content)) {
      problems.push(file + ': raw blocking check command outside canonical Gate runner');
    }
  }
  const suite = load('gates/suites/quality-tooling.gates');
  if (!suite || !/^gate-consumer-parity$/m.test(suite)) {
    problems.push('quality-tooling: consumer parity Gate is not required in PR CI');
  }
  return problems;
}
const source = new Map([...required.map(([file]) => file), 'gates/suites/quality-tooling.gates']
  .map(file => [file, fs.existsSync(path.join(root, file)) ? fs.readFileSync(path.join(root, file), 'utf8') : null]));
function original(file) { return source.get(file) ?? null; }
assert.deepEqual(verify(original), [], 'baseline consumer/quality catalog must be valid');
let cases = 0;
for (const [file, commands] of required) {
  // Mutation tests exercise the same real parser against each consumer.
  for (const command of commands) {
    const altered = new Map(source);
    const old = altered.get(file);
    assert.ok(old && old.includes(command), 'fixture command missing: ' + file);
    altered.set(file, old.split(/\r?\n/).map(line =>
      line.trim().replace(/^run:\s*/, '') === command
        ? line.replace(command, './gates/run missing-contract-fixture')
        : line).join('\n'));
    const problems = verify(p => altered.get(p) ?? null);
    assert.ok(problems.some(p => p.includes(file + ': missing canonical consumer ' + command)),
      'removed consumer escaped contract: ' + file + ' ' + command);
    cases++;
  }
}
const first = wf('agent-issue-audit');
const fixture = new Map(source);
fixture.set(first, fixture.get(first) + '\n      - run: node scripts/issue-contract.mjs self-test\n');
assert.ok(verify(p => fixture.get(p) ?? null).some(p => p.includes('legacy raw Node/Bash')),
  'raw self-test reintroduction escaped detection');
cases++;
const rawShadow = new Map(source);
const releaseProd = wf('release-production');
rawShadow.set(releaseProd, rawShadow.get(releaseProd) + '\n      - run: ./scripts/native-macos-runtime-check.sh target/release\n');
assert.ok(verify(p => rawShadow.get(p) ?? null).some(p => p.includes('raw blocking check command outside canonical Gate runner')),
  'raw native blocking check reintroduction escaped detection');
cases++;
const missing = new Map(source);
missing.set('gates/suites/quality-tooling.gates',
  missing.get('gates/suites/quality-tooling.gates').replace(/^gate-consumer-parity$/m, '# gate removed'));
assert.ok(verify(p => missing.get(p) ?? null).some(p => p.includes('consumer parity Gate')),
  'removing contract from PR quality suite escaped detection');
cases++;
console.log('gate-consumer-parity: ' + cases + ' mutation/negative fixtures passed');
