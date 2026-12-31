import assert from 'node:assert/strict';
import test from 'node:test';

import {
  FAST_COMMANDS,
  FULL_COMMANDS,
  STANDALONE_WEB_ESLINT_COMMAND,
  checkDrawnAffordanceBand,
  checkSemanticTokenIdentity,
  formatViolation,
  parseIncludeEslint,
  parseJobs,
  parseProfile,
  profileCommands,
  runCommandsParallel,
  scanPrimitiveSource,
} from './design-gate.mjs';

test('semantic identity fails even when two token bands resolve to the same px', () => {
  const violations = checkSemanticTokenIdentity({
    pattern: 'pattern.terminal-capsule',
    expectedToken: 'control.md',
    actualToken: 'control.sm',
    resolvedPx: 44,
  });

  assert.equal(violations.length, 1);
  assert.equal(violations[0].rule, 'semantic-token-identity');
  assert.match(violations[0].note, /44px/);
});

test('semantic identity accepts the contract-named token', () => {
  assert.deepEqual(checkSemanticTokenIdentity({
    pattern: 'pattern.terminal-capsule',
    expectedToken: 'control.md',
    actualToken: 'control.md',
    resolvedPx: 44,
  }), []);
});

// #1034. The App capsule's control.sm and control.md are both 44px, so a control
// whose painted affordance grew back to the band is pixel-identical to one that
// kept a smaller circle — to every assertion that measures the element it is
// handed. These fixtures pin the drawn-affordance check, which is the only thing
// that can see the difference.
const DRAWN = {
  pattern: 'pattern.terminal-capsule',
  expectedToken: 'control.visualSize',
  actualToken: 'control.visualSize',
};

test('drawn affordance is accepted only while it stays below the hit target', () => {
  assert.deepEqual(
    checkDrawnAffordanceBand({ ...DRAWN, visualPx: 36, bandPx: 44, floorPx: 32 }),
    [],
    '36px inside a 44px target is the intended App geometry',
  );

  const grown = checkDrawnAffordanceBand({ ...DRAWN, visualPx: 44, bandPx: 44, floorPx: 32 });
  assert.equal(grown.length, 1);
  assert.equal(grown[0].rule, 'drawn-affordance-band');
  assert.match(grown[0].expected, /drawn affordance < 44px/);

  const shrunk = checkDrawnAffordanceBand({ ...DRAWN, visualPx: 28, bandPx: 44, floorPx: 32 });
  assert.deepEqual(shrunk.map((v) => v.rule), ['drawn-affordance-band']);
});

test('drawn affordance that names the hit-target band fails token identity', () => {
  // The revert this exists for: the class reaches for a control band instead of
  // the drawn-affordance token, which merges the two axes back into one. Both
  // spellings of that mistake are covered — the band it should have used, and
  // the smaller one the removed `capsuleSecondaryIconButtonClass` used to name.
  for (const actualToken of ['control.md', 'control.sm']) {
    const violations = checkDrawnAffordanceBand({
      ...DRAWN,
      actualToken,
      visualPx: 36,
      bandPx: 44,
      floorPx: 32,
    });
    assert.deepEqual(
      violations.map((v) => v.rule),
      ['drawn-affordance-token-identity'],
      `${actualToken} must not stand in for the drawn affordance`,
    );
  }
});

test('a drawn affordance with no numeric value violates instead of skipping', () => {
  const violations = checkDrawnAffordanceBand({
    ...DRAWN,
    visualPx: null,
    bandPx: 44,
    floorPx: 32,
  });
  assert.equal(violations.length, 1);
  assert.equal(violations[0].rule, 'drawn-affordance-band');
  assert.match(violations[0].actual, /no numeric value found/);
});

test('shadcn boundary rejects an arbitrary design metric fixture', () => {
  const violations = scanPrimitiveSource(
    'export function Probe() { return <button className="h-[34px] rounded-[7px]" />; }',
    'web/src/components/ui/probe.tsx',
  );

  assert.deepEqual(
    violations.map((item) => item.rule),
    ['no-ui-primitive-arbitrary-metric', 'no-ui-primitive-arbitrary-metric'],
  );
});

test('shadcn boundary rejects raw color but permits token-backed arbitrary values', () => {
  assert.equal(
    scanPrimitiveSource(
      'const bad = <div style={{ color: "#ff0000" }} />;',
      'web/src/components/ui/probe.tsx',
    )[0].rule,
    'no-ui-primitive-raw-color',
  );

  assert.deepEqual(
    scanPrimitiveSource(
      'const ok = <div className="h-[length:var(--control-md)] bg-background text-foreground" />;',
      'web/src/components/ui/probe.tsx',
    ),
    [],
  );
});

test('diagnostics are structured for agent repair loops', () => {
  const message = formatViolation({
    file: 'web/src/features/foo/Foo.tsx',
    rule: 'no-feature-magic-metric',
    actual: 'h-[34px]',
    expected: 'an Experience token',
    owner: 'design/tokens/experience/web.json',
    repair: 'use or extend the canonical token owner',
  });

  assert.match(message, /^DESIGN_SYSTEM_VIOLATION/m);
  assert.match(message, /file: web\/src\/features\/foo\/Foo.tsx/);
  assert.match(message, /rule: no-feature-magic-metric/);
  assert.match(message, /owner: design\/tokens\/experience\/web.json/);
  assert.match(message, /repair: use or extend the canonical token owner/);
});

test('full is the manual default and profiles are explicit', () => {
  assert.equal(parseProfile([]), 'full');
  assert.equal(parseProfile(['--profile', 'fast']), 'fast');
  assert.equal(parseProfile(['--profile', 'browser']), 'browser');
});

// #774 SC7. The direct-metric regex needs the bracket to hold nothing but a
// number, so a nested expression could pick a literal undisturbed — which is
// how `rounded-[min(var(--radius-md),10px)]` shipped in four primitives. These
// fixtures pin both halves: the nested literal fails, and a token-backed
// dynamic expression stays legal, so the rule cannot be satisfied by banning
// arbitrary values outright.
test('shadcn boundary rejects a design literal nested in an arbitrary value', () => {
  const rules = (source) =>
    scanPrimitiveSource(source, 'web/src/components/ui/probe.tsx').map((v) => v.rule);

  assert.deepEqual(
    rules('export const c = "rounded-[min(var(--radius-md),10px)]";'),
    ['no-ui-primitive-nested-design-literal'],
  );
  assert.deepEqual(
    rules('export const c = "max-w-[calc(100%-2rem)]";'),
    [],
    'calc() is arithmetic against a resolved dimension, not a design choice',
  );
  assert.deepEqual(
    rules('export const c = "rounded-[min(var(--radius-md),var(--radius-lg))]";'),
    [],
    'a token-backed dynamic expression is the point of an arbitrary value',
  );
  assert.deepEqual(
    rules('export const c = "gap-[--spacing(var(--gap))]";'),
    [],
  );

  // The two rules partition the space — `h-[34px]` is not reported twice.
  assert.deepEqual(
    rules('export const c = "h-[34px]";'),
    ['no-ui-primitive-arbitrary-metric'],
  );
});

test('runCommandsParallel bounds concurrency across independent specs', async () => {
  const specs = ['a', 'b', 'c', 'd'].map((id) => ({
    id,
    command: `check-${id}`,
    expected: 'ok',
    owner: 'test',
    repair: 'none',
  }));
  let inFlight = 0;
  let maxInFlight = 0;
  const stdout = [];
  const stderr = [];

  const violations = await runCommandsParallel(specs, {
    concurrency: 2,
    writeStdout: (chunk) => stdout.push(chunk),
    writeStderr: (chunk) => stderr.push(chunk),
    runner: async (spec) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 20));
      inFlight -= 1;
      return {
        spec,
        command: spec.command,
        status: 0,
        chunks: [{ stream: 'stdout', text: `out:${spec.id}\n` }],
        violations: [],
      };
    },
  });

  assert.deepEqual(violations, []);
  assert.equal(maxInFlight, 2);
  assert.equal(stderr.length, 0);
  const combined = stdout.join('');
  assert.deepEqual(
    [...combined.matchAll(/out:([a-d])/g)].map((m) => m[1]),
    ['a', 'b', 'c', 'd'],
  );
});

test('runCommandsParallel emits output and violations in declaration order regardless of completion order', async () => {
  const specs = [
    { id: 'slow-pass', command: 'slow', expected: 'e0', owner: 'o0', repair: 'r0' },
    { id: 'mid-fail', command: 'mid', expected: 'e1', owner: 'o1', repair: 'r1' },
    { id: 'fast-fail', command: 'fast', expected: 'e2', owner: 'o2', repair: 'r2' },
  ];
  const delays = new Map([
    ['slow-pass', 45],
    ['mid-fail', 20],
    ['fast-fail', 5],
  ]);
  const finished = [];
  const stdout = [];
  const stderr = [];

  const violations = await runCommandsParallel(specs, {
    concurrency: 3,
    writeStdout: (chunk) => stdout.push(chunk),
    writeStderr: (chunk) => stderr.push(chunk),
    runner: async (spec) => {
      await new Promise((resolve) => setTimeout(resolve, delays.get(spec.id)));
      finished.push(spec.id);
      if (spec.id === 'slow-pass') {
        return {
          spec,
          command: spec.command,
          status: 0,
          chunks: [{ stream: 'stdout', text: `done:${spec.id}\n` }],
          violations: [],
        };
      }
      return {
        spec,
        command: spec.command,
        status: 1,
        chunks: [
          { stream: 'stdout', text: `info:${spec.id}\n` },
          { stream: 'stderr', text: `err:${spec.id}\n` },
        ],
        violations: [{
          rule: spec.id,
          actual: 'command failed with exit 1',
          expected: spec.expected,
          owner: spec.owner,
          repair: spec.repair,
        }],
      };
    },
  });

  assert.deepEqual(finished, ['fast-fail', 'mid-fail', 'slow-pass']);
  assert.deepEqual(violations.map((v) => v.rule), ['mid-fail', 'fast-fail']);
  assert.deepEqual(
    [...stdout.join('').matchAll(/→ \[design:([^\]]+)\]/g)].map((m) => m[1]),
    ['slow-pass', 'mid-fail', 'fast-fail'],
  );
  assert.deepEqual(
    [...stderr.join('').matchAll(/err:([^\n]+)/g)].map((m) => m[1]),
    ['mid-fail', 'fast-fail'],
  );
  assert.match(stdout.join(''), /✓ \[design:slow-pass\]/);
  assert.doesNotMatch(stdout.join(''), /✓ \[design:mid-fail\]/);
});

test('profileCommands preserves fast checks and omits duplicate full-repo eslint unless requested', () => {
  const fastIds = profileCommands('fast').map((spec) => spec.id);
  assert.equal(fastIds.length, 8);
  assert.equal(FAST_COMMANDS.length, 8);
  assert.ok(fastIds.includes('design-source-tests'));
  assert.ok(fastIds.includes('design-eslint-rule-fixtures'));
  assert.ok(fastIds.includes('capsule-token-boundary'));

  const fullDefaultIds = profileCommands('full').map((spec) => spec.id);
  assert.deepEqual(FULL_COMMANDS.map((spec) => spec.id), ['codemirror-renderer-boundary']);
  assert.deepEqual(fullDefaultIds, [...fastIds, 'codemirror-renderer-boundary']);
  assert.ok(!fullDefaultIds.includes(STANDALONE_WEB_ESLINT_COMMAND.id));

  const fullWithEslintIds = profileCommands('full', { includeEslint: true }).map((spec) => spec.id);
  assert.deepEqual(fullWithEslintIds, [
    ...fastIds,
    STANDALONE_WEB_ESLINT_COMMAND.id,
    'codemirror-renderer-boundary',
  ]);
});

test('parseIncludeEslint and parseJobs parse flags, env, defaults, and reject invalid values', () => {
  assert.equal(parseIncludeEslint([]), false);
  assert.equal(parseIncludeEslint(['--profile', 'full']), false);
  assert.equal(parseIncludeEslint(['--profile', 'full', '--include-eslint']), true);

  assert.equal(parseJobs([], {}, 2), 2);
  assert.equal(parseJobs([], {}, 16), 6);
  assert.equal(parseJobs([], { DESIGN_GATE_JOBS: '3' }, 16), 3);
  assert.equal(parseJobs(['--jobs', '4'], { DESIGN_GATE_JOBS: '2' }, 16), 4);
  assert.equal(parseJobs(['--jobs=5'], { DESIGN_GATE_JOBS: '2' }, 16), 5);

  assert.throws(() => parseJobs(['--jobs', '0']), /Invalid --jobs/);
  assert.throws(() => parseJobs(['--jobs=-1']), /Invalid --jobs/);
  assert.throws(() => parseJobs(['--jobs=abc']), /Invalid --jobs/);
  assert.throws(() => parseJobs(['--jobs']), /Invalid --jobs/);
  assert.throws(() => parseJobs([], { DESIGN_GATE_JOBS: '0' }), /Invalid DESIGN_GATE_JOBS/);
});
