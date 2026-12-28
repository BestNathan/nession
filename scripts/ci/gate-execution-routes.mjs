// Static route contracts for the supported execution syntax. Expressions and
// computed calls are not executed or interpreted.
import path from 'node:path';
import {createHash} from 'node:crypto';
import {CATALOG, resolveWorkflowPath, reusableReferences, workflowName} from '../workflow-conventions.mjs';

const quality = resolveWorkflowPath('ci-quality');
const preflight = resolveWorkflowPath('ci-quality-policy-preflight');
const chromeRoute = 'scripts/ci/chrome-linux-canary/run.sh';
const tool = new Set(['bash', 'sh', 'node', 'python3', 'source', '.']);
const forwarding = new Set(['exec', 'command', 'env', 'time', 'timeout']);
const gateRunners = new Set(['gates/run', 'gates/route', 'scripts/ci/quality-lightweight.sh']);
const relativeShell = /^\.\/[\w./-]+\.sh$/;
const scriptPath = /^(?:(?:trusted|control|source|target)\/)?(?:\.\/)?(?:scripts|design\/scripts|e2e)\/[\w./-]+\.(?:sh|mjs|js|py)$/;
const staticId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const maxDepth = 12;
const maxRoutes = 100000;
const analyticsProducer = {
  job: 'tooling-check',
  step: 'Verify locked native repository analytics grammars',
  command: 'node --test scripts/repository-analytics/native-parser-check.mjs',
};

// Existing duplicate prerequisites of authenticated Store workflows. Their
// canonical Gate already includes these tests; retire the extra calls through
// the separately reviewed workflow owner.
const legacyDuplicates = [
  {file: '.github/workflows/ci-run-store-anchor.yml', job: 'anchor',
    step: 'Verify canonical checkpoint contract and path-policy Gate',
    command: 'node scripts/run-store-sigstore-checkpoint.mjs self-test',
    owner: 'CI / Run Store Signed Checkpoint', issue: '#5451', expires: '2027-02-01'},
  {file: '.github/workflows/ci-run-store-fixture-evidence.yml', job: 'verify',
    step: 'Verify main-owned read-only fixture Workflow contract',
    command: 'node scripts/run-store-fixture-evidence-selftest.mjs',
    owner: 'CI / Run Store Fixture Evidence', issue: '#5451', expires: '2027-02-01'},
];

function normalized(file) {
  return path.posix.normalize(file.replace(/^(?:trusted|control|source|target)\//, '').replace(/^\.\//, ''));
}

function entryCommands(source, yaml) {
  let blockIndent;
  let recipe;
  let job;
  let step;
  let continued = '';
  let inline;
  const commands = source.split('\n').flatMap((line, index) => {
    if (inline) {
      if (line.trim() !== inline.delimiter) {
        inline.body.push(line);
        return [];
      }
      const {body, delimiter, ...origin} = inline;
      const hash = createHash('sha256').update(body.join('\n')).digest('hex');
      inline = undefined;
      return [{...origin, words:['inline-program', origin.interpreter, hash, origin.quoted ? 'quoted' : 'expanding']}];
    }
    const recipeMatch = /^([a-z][\w-]*)(?: [^:]*)?:/.exec(line);
    if (!yaml && recipeMatch) recipe = recipeMatch[1];
    const jobMatch = /^  ([\w-]+):\s*$/.exec(line);
    if (jobMatch) { job = jobMatch[1]; step = undefined; }
    const stepMatch = /^\s+- name: (.+)$/.exec(line);
    if (stepMatch) step = stepMatch[1];
    if (/^\s+- (?!name:)/.test(line)) step = undefined;
    if (yaml) {
      const match = /^( +)(?:-\s+)?run:\s*(.*)$/.exec(line);
      if (match) {
        const [, indent, value] = match;
        const blockListItem = line.trimStart().startsWith('- ');
        blockIndent = /^\|[-+]?$/.test(value) ? indent.length + (blockListItem ? 2 : 0) : undefined;
        if (blockIndent !== undefined) return [];
        if (value.startsWith('>') || value.startsWith('*')) {
          return [{line:index+1, words:['eval', value], job, step, recipe}];
        }
        if (value.startsWith('"')) {
          try { line = JSON.parse(value); }
          catch { return [{line:index+1, words:['eval', value], job, step, recipe}]; }
        } else if (value.startsWith("'") && value.endsWith("'")) {
          line = value.slice(1, -1).replaceAll("''", "'");
        } else {
          line = value;
        }
      } else if (blockIndent === undefined || line.search(/\S/) <= blockIndent) {
        if (line.trim()) blockIndent = undefined;
        return [];
      }
    }
    if (line.endsWith('\\')) { continued += line.slice(0, -1) + ' '; return []; }
    line = continued + line;
    continued = '';
    const shell = line.trim();
    if (!shell || shell.startsWith('#')) return [];
    const program = /^(node|bash|sh|python3)\s+-?\s*<<(['"]?)([A-Za-z_]\w*)\2$/.exec(shell);
    if (program) {
      inline = {line:index+1, job, step, recipe, interpreter:program[1], delimiter:program[3], quoted:program[2] !== '', body:[]};
      return [];
    }
    // This grammar recognizes ordinary commands and shell control prefixes.
    // Quoted data is kept as a unit so an echo can never become an invocation.
    const words = shell.match(/[A-Za-z_][A-Za-z0-9_]*="?\$\([^)]*\)"?|\[\[[^\n]*?\]\]|"(?:[^"\\]|\\.)*"|'[^']*'|&&|\|\||[;|]|[^\s;|]+/g) ?? [];
    const commands = [];
    let current = [];
    for (const word of words) {
      if ([';', '&&', '||', '|'].includes(word)) {
        if (current.length) commands.push(current);
        current = [];
      } else current.push(word);
    }
    if (current.length) commands.push(current);
    return commands.map(words => ({line: index+1, words, job, step, recipe}));
  });
  if (inline) commands.push({...inline, words:['eval','unterminated inline program']});
  return commands;
}

function commandParts(words) {
  const tokens = words.map(word => word.replace(/^(['"])(.*)\1$/, '$2'));
  let index = 0;
  while (index < tokens.length) {
    const word = tokens[index];
    if (['if','elif','then','else','do','!','{'].includes(word) ||
        /^[A-Za-z_][A-Za-z0-9_]*=/.test(word)) {
      index++;
      continue;
    }
    const forwarder = path.posix.basename(word);
    if (!forwarding.has(forwarder)) break;
    index++;
    if (forwarder === 'command' && ['-v','-V'].includes(tokens[index])) return [];
    for (; tokens[index]?.startsWith('-'); index++) {
      const option = tokens[index];
      if (option === '--') { index++; break; }
      if (forwarder === 'env' && ['-i','--ignore-environment','-0','--null'].includes(option)) continue;
      if (forwarder === 'env' && (/^--unset=/.test(option) || /^-u.+/.test(option))) continue;
      if (forwarder === 'env' && ['-u','--unset'].includes(option) && tokens[index+1]) { index++; continue; }
      if (forwarder === 'time' && option === '-p') continue;
      if (forwarder === 'timeout') {
        if (['--preserve-status','--foreground','--verbose','-v'].includes(option)) continue;
        if (/^--(?:signal|kill-after)=.+$/.test(option)) continue;
        if (['-s','--signal','-k','--kill-after'].includes(option) && tokens[index+1]) {
          index++; continue;
        }
      }
      // Changing the cwd or interpreting split strings requires separate
      // execution semantics. Quality routes must not guess the command.
      return ['eval', ...tokens.slice(index)];
    }
    if (forwarder === 'timeout') {
      if (!/^\d+(?:\.\d+)?[smhd]?$/.test(tokens[index] ?? '')) return ['eval', ...tokens.slice(index)];
      index++;
    }
  }
  return tokens.slice(index);
}

function knownCommand(command) {
  const name = path.posix.basename(command);
  return tool.has(name) || ['cargo','npm','npx','pnpm'].includes(name) ? name : command;
}

function packageManagerArgs(args, command) {
  let index = 0;
  for (; args[index]?.startsWith('-'); index++) {
    const option = args[index];
    if (option === '--') { index++; break; }
    if (command === 'pnpm') {
      if (option === '--fail-if-no-match') continue;
      if (option === '--dir' || option === '--filter') {
        if (!args[index+1]) return null;
        index++;
        continue;
      }
      if (/^--(?:dir|filter)=.+$/.test(option)) continue;
    }
    if (['--prefix','--workspace','-w','--cache','--loglevel','--registry'].includes(option)) {
      if (!args[index+1]) return null;
      index++;
      continue;
    }
    if (/^--(?:prefix|workspace|cache|loglevel|registry)=.+$/.test(option)) continue;
    if (['--yes','-y','--silent','-s','--quiet','-q','--no-install','--ignore-scripts',
      '--workspaces','--include-workspace-root','--if-present','--global','-g'].includes(option)) continue;
    // Unknown global options can change the command or its argument boundary.
    return null;
  }
  return args.slice(index);
}

function shellRunner(command, args) {
  if (!['bash','sh'].includes(path.posix.basename(command))) return null;
  let index = 0;
  for (; args[index]?.startsWith('-'); index++) {
    const option = args[index];
    if (option === '--') { index++; break; }
    if (/^-[euxv]+$/.test(option)) continue;
    if (option === '-o' && ['errexit','nounset','pipefail','xtrace'].includes(args[index+1])) {
      index++; continue;
    }
    if (args.some(arg => gateRunners.has(normalized(arg)))) return ['eval', ...args];
    return null;
  }
  const target = args[index];
  if (!target || !gateRunners.has(normalized(target))) return null;
  return [target, ...args.slice(index+1)];
}

function blockingEntrypoint(file, source) {
  if (file === 'justfile' || file.startsWith('.githooks/')) return true;
  if (!file.startsWith('.github/workflows/')) return false;
  const ci = CATALOG.filter(row => row[5] === 'ci');
  const relative = file.slice('.github/workflows/'.length);
  return relative.startsWith('ci-') || workflowName(source)?.startsWith('CI / ') ||
    ci.some(row => row[1] === relative || row[3] === relative);
}

// #5501: the reviewed Quality provisioning step installs a pinned archive,
// verifies its digest, and queries only the installed executable's version.
// Bind the entire step so a candidate cannot repurpose the dynamic path.
function pinnedPrometheusProbe(source, line) {
  const lines = source.split('\n');
  const step = '      - name: Install pinned Prometheus for Rust integration and coverage';
  const start = lines.indexOf(step);
  if (start < 0 || start !== lines.lastIndexOf(step)) return false;
  const next = lines.findIndex((text,index) => index > start && /^      - /.test(text));
  const end = next < 0 ? lines.length : next;
  return line > start && line <= end &&
    createHash('sha256').update(lines.slice(start,end).join('\n')).digest('hex') ===
      '4f52364873d9adceabc840d5badae47468404cbc98af3094a52cb9ec4415ccd0';
}

function plannedSelector(file, job, step, recipe, selector) {
  if (file === quality && job === 'gate' && step === 'Execute Gate ${{ matrix.id }}' &&
      selector.length === 1 && selector[0] === '$GATE_ID') return true;
  if (file !== 'justfile') return false;
  return new Map([
    ['gate', '{{id}}'], ['gates', '--suite {{suite}}'], ['design-check', 'design-system-{{profile}}'],
  ]).get(recipe) === selector.join(' ');
}

export function auditExecutionRoutes({entries, read, gates, protectedGates = [], suites, legacyEntrypoint, now = new Date()}) {
  const knownIds = new Set(gates.map(({id}) => id));
  const knownSuites = new Set(suites);
  const declaredChecks = new Set();
  // Selector admission uses candidate IDs/suites, but classification is a
  // union so editing a Gate's descriptive command cannot erase a protected
  // check signature in the same candidate that bypasses it.
  for (const {command} of [...protectedGates, ...gates]) {
    if (!command) continue;
    for (const {words} of entryCommands(command, false)) {
      const [executable, ...args] = commandParts(words);
      if (!executable) continue;
      const toolName = knownCommand(executable);
      // Shell setup in a compound Gate command is shared orchestration.
      if (tool.has(toolName) || ['cargo','npm','npx','pnpm'].includes(toolName) ||
          scriptPath.test(executable) || relativeShell.test(executable)) {
        declaredChecks.add([toolName, ...args].join(' '));
      }
    }
  }
  const problems = new Set();
  const cache = new Map();
  let routes = 0;

  function visit(file, chain, restrict, blocking) {
    if (chain.length > maxDepth) {
      problems.add(chain.join(' -> ') + ': execution route exceeds the supported depth');
      return;
    }
    if (!cache.has(file)) {
      const body = read(file);
      cache.set(file, body ? entryCommands(body.toString('utf8'), /\.ya?ml$/.test(file)) : null);
    }
    const commands = cache.get(file);
    if (!commands) {
      problems.add(chain.join(' -> ') + ': unresolved repository execution source ' + file);
      return;
    }
    for (const {line, words, job, step, recipe} of commands) {
      if (++routes > maxRoutes) throw Error('Gate architecture route budget exceeded');
      const parts = commandParts(words);
      const [executable, ...args] = parts.length ? shellRunner(parts[0],parts.slice(1)) ?? parts : [];
      if (!executable || executable.startsWith('[[')) continue;
      const command = knownCommand(executable);
      const origin = `${file}:${line}`;
      const report = reason => problems.add([...chain, [origin, job, step].filter(Boolean).join(' / ')].join(' -> ') +
        ': ' + reason + '. Repair: route the reusable check through a registered Gate.');
      const location = normalized(command);
      if (command === 'inline-program') {
        const pagesArtifactProof = file === '.github/workflows/ci-pages.yml' &&
          job === 'standalone-pages' && step === 'Verify output, compiled closure and null semantics' &&
          args[0] === 'node' && args[2] === 'quoted' &&
          args[1] === '4e25d11ad0c0a57c191a6acbee7a12b3e4f97d84354195801501aa3c135712dc';
        if (blocking && !pagesArtifactProof) report('unclassified inline execution program');
        continue;
      }
      if (location === 'gates/route') {
        const hook = path.posix.basename(file);
        if (!['.githooks/pre-commit','.githooks/pre-push'].includes(file) ||
            args.length !== 1 || args[0] !== hook) report('unregistered hook routing selector');
        continue;
      }
      if (location === 'gates/run' || location === 'scripts/ci/quality-lightweight.sh') {
        if (location.endsWith('quality-lightweight.sh') && args[0] === 'prepare') continue;
        const raw = location === 'gates/run' ? args : args.slice(1);
        const redirect = raw.findIndex(arg => /^[<>]/.test(arg));
        const selector = redirect === -1 ? raw : raw.slice(0, redirect);
        if (plannedSelector(file, job, step, recipe, selector)) continue;
        if (location.endsWith('quality-lightweight.sh') && args[0] !== 'execute') {
          report('unknown canonical lightweight execution operation');
        } else if (selector[0] === '--suite') {
          if (selector.length !== 2 || !knownSuites.has(selector[1])) report('unknown or unresolved Gate suite ' + selector[1]);
        } else if (!selector.length || selector.some(id => !staticId.test(id))) {
          report('unresolved Gate selector ' + selector.join(' '));
        } else {
          for (const id of selector) if (!knownIds.has(id)) report('unknown Gate ID ' + id);
        }
        continue;
      }
      const invocation = [command, ...args].join(' ');
      if (file === quality && job === 'gate' &&
          step === 'Install pinned Prometheus for Rust integration and coverage' &&
          invocation === '$tools/prometheus --version' &&
          pinnedPrometheusProbe(read(file).toString('utf8'), line)) continue;
      const analytics = file === quality && job === analyticsProducer.job &&
        step === analyticsProducer.step && invocation === analyticsProducer.command;
      const packageArgs = ['npm','npx','pnpm'].includes(command) ? packageManagerArgs(args, command) : [];
      if (command === 'pnpm' && packageArgs?.[0] === 'exec') packageArgs.shift();
      if (blocking && packageArgs === null) report('unresolved package manager execution options');
      const cargoArgs = command === 'cargo' && /^\+[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(args[0] ?? '') ? args.slice(1) : args;
      const reusableTest = command === 'node' && args.includes('--test') ||
        command === 'cargo' && ['test','clippy','fmt'].includes(cargoArgs[0]) &&
        !args.includes('--version') && !args.includes('--no-run') || ['npm','npx','pnpm'].includes(command) &&
        (packageArgs?.[0] === 'test' ||
          packageArgs?.[0] === 'run' && ['test','lint','typecheck','coverage'].includes(packageArgs[1]) ||
          ['npx','pnpm'].includes(command) && (['vitest','eslint'].includes(packageArgs?.[0]) ||
            packageArgs?.[0] === 'tsc' && packageArgs.includes('--noEmit')));
      if (command === 'eval' && (blocking || args.some(arg => gateRunners.has(normalized(arg))))) report('unresolved forwarding or shell execution route ' + invocation);
      if (blocking && (declaredChecks.has(invocation) || reusableTest) && !analytics) {
        const exception = legacyDuplicates.find(item => item.file === file && item.job === job &&
          item.step === step && item.command === invocation && chain.length === 0);
        if (!exception) report('standalone reusable check ' + invocation);
        else if (now.toISOString().slice(0,10) >= exception.expires) {
          report(`expired standalone check exception ${exception.issue} for ${exception.owner}: ${invocation}`);
        }
      }
      if (blocking && ['bash','sh'].includes(path.posix.basename(command)) && args.some(arg => /^-[a-z]*c[a-z]*$/.test(arg))) {
        report('inline shell interpreter requires a static repository wrapper');
        continue;
      }
      if (blocking && ['node','python3'].includes(path.posix.basename(command)) &&
          args.some(arg => ['-e','--eval','-c'].includes(arg))) {
        const browserProbe = file === quality && job === 'gate' &&
          step === 'Verify required execution capabilities' &&
          invocation === "node -e require('node:fs').accessSync(require('playwright').chromium.executablePath(),1) )";
        // The separately protected Quality workflow preflight owns the stable
        // aggregate assertion's body and verifies its negative fixtures.
        const webAggregate = file === quality && job === 'web-check' &&
          step === 'Enforce applicable Quality results at the stable check name' &&
          invocation === "node --input-type=module -e '";
        if (!browserProbe && !webAggregate) report('unclassified inline interpreter execution');
        continue;
      }
      const target = tool.has(command) ? args.find(arg => scriptPath.test(arg) || relativeShell.test(arg) || normalized(arg).startsWith('gates/checks/')) : command;
      const repositoryPath = target && normalized(target);
      const protectedOwner = {
        'scripts/ci/quality-plan.mjs': ['scope', 'Plan exact-source Quality Gates and producers'],
        'scripts/ci/quality-atomic-receipts.mjs': ['atomic-receipts', 'Authenticate planned Gate jobs'],
      }[repositoryPath];
      if (protectedOwner && (file !== quality || job !== protectedOwner[0] || step !== protectedOwner[1])) {
        report('duplicate Quality planner or receipt owner ' + repositoryPath);
      }
      if (repositoryPath === chromeRoute && file !== legacyEntrypoint) {
        report('legacy adapter referenced outside its reviewed entrypoint ' + repositoryPath);
      } else if (/^gates\/checks\//.test(repositoryPath ?? '')) {
        report('direct Gate adapter invocation ' + repositoryPath);
      } else if (target && (scriptPath.test(target) || relativeShell.test(target)) && repositoryPath !== chromeRoute) {
        // The same static wrapper can be reached from multiple consumers.
        // Stop a recursion cycle at its first repeated repository file.
        if ([...chain, origin].some(mark => mark.startsWith(repositoryPath + ':'))) {
          if (restrict) report('cyclic quality execution route ' + repositoryPath);
        } else if (repositoryPath.endsWith('.sh') && (restrict || read(repositoryPath))) {
          visit(repositoryPath, [...chain, origin], restrict, blocking);
        }
      } else if ((restrict || (blocking && chain.length === 0)) && (
        /^(?:\$|\x60)|[/.].*\$/.test(command) ||
        (restrict && /^\.\.?\//.test(command)) || command === 'eval' ||
        (tool.has(command) && args.some(arg => /^\$/.test(arg)) && !target)
      )) {
        report('unresolved or standalone quality execution route ' + [command,...args].join(' '));
      }
    }
  }

  const restricted = new Set([quality, preflight]);
  const blocking = new Set([...entries].filter(file =>
    blockingEntrypoint(file, read(file)?.toString('utf8') ?? '')));
  function inheritRoutes(roots, requireResolved) {
    for (const file of roots) {
      if (!entries.has(file)) continue;
      const source = read(file)?.toString('utf8') ?? '';
      for (const name of reusableReferences(source)) roots.add('.github/workflows/' + name);
      for (const match of source.matchAll(/^\s+(?:- )?uses:\s*['"]?\.\/(\.github\/actions\/[\w./-]+)/gm)) {
        const action = ['action.yml', 'action.yaml'].map(name => path.posix.join(match[1], name))
          .find(name => entries.has(name));
        if (action) roots.add(action);
        else if (requireResolved) problems.add(`${file} -> ${match[1]}: unresolved composite action`);
      }
    }
  }
  inheritRoutes(restricted, true);
  inheritRoutes(blocking, true);
  for (const file of entries) {
    const source = read(file)?.toString('utf8') ?? '';
    visit(file, [], restricted.has(file), blocking.has(file) || restricted.has(file));
    if (file.startsWith('.github/workflows/')) {
      for (const target of reusableReferences(source).map(name => '.github/workflows/' + name)) {
        if (!entries.has(target)) problems.add(`${file} -> ${target}: unresolved reusable workflow`);
      }
    }
  }
  return [...problems].sort();
}
