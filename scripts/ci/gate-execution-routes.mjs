// Static route contracts for the supported execution syntax. Expressions and
// computed calls are not executed or interpreted.
import path from 'node:path';
import {resolveWorkflowPath, reusableReferences} from '../workflow-conventions.mjs';

const quality = resolveWorkflowPath('ci-quality');
const preflight = resolveWorkflowPath('ci-quality-policy-preflight');
const chromeRoute = 'scripts/ci/chrome-linux-canary/run.sh';
const tool = new Set(['bash', 'sh', 'node', 'python3', 'source', '.']);
const forwarding = new Set(['exec', 'command', 'env', 'time']);
const relativeShell = /^\.\/[\w./-]+\.sh$/;
const scriptPath = /^(?:(?:trusted|control|source)\/)?(?:\.\/)?(?:scripts|design\/scripts|e2e)\/[\w./-]+\.(?:sh|mjs|js|py)$/;
const staticId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const maxDepth = 12;
const maxRoutes = 100000;
const analyticsProducer = {
  job: 'tooling-check',
  step: 'Verify locked native repository analytics grammars',
  command: 'node --test scripts/repository-analytics/native-parser-check.mjs',
};

function normalized(file) {
  return path.posix.normalize(file.replace(/^(?:trusted|control|source)\//, '').replace(/^\.\//, ''));
}

function entryCommands(source, yaml) {
  let blockIndent;
  let recipe;
  let job;
  let step;
  let continued = '';
  return source.split('\n').flatMap((line, index) => {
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
}

function commandParts(words) {
  let i = 0;
  while (['if','elif','then','else','do','!','{'].includes(words[i]) ||
    forwarding.has(words[i]) || /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[i] ?? '')) i++;
  return words.slice(i).map(word => word.replace(/^(["'])(.*)\1$/, '$2'));
}

function plannedSelector(file, job, step, recipe, selector) {
  if (file === quality && job === 'gate' && step === 'Execute Gate ${{ matrix.id }}' &&
      selector.length === 1 && selector[0] === '$GATE_ID') return true;
  if (file !== 'justfile') return false;
  return new Map([
    ['gate', '{{id}}'], ['gates', '--suite {{suite}}'], ['design-check', 'design-system-{{profile}}'],
  ]).get(recipe) === selector.join(' ');
}

export function auditExecutionRoutes({entries, read, gates, suites, legacyEntrypoint}) {
  const knownIds = new Set(gates.map(({id}) => id));
  const knownSuites = new Set(suites);
  const declaredChecks = new Set(gates.map(({command}) => command).filter(Boolean));
  const problems = new Set();
  const cache = new Map();
  let routes = 0;

  function visit(file, chain, restrict) {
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
      const [command, ...args] = commandParts(words);
      if (!command || command.startsWith('[[')) continue;
      const origin = `${file}:${line}`;
      const report = reason => problems.add([...chain, [origin, job, step].filter(Boolean).join(' / ')].join(' -> ') +
        ': ' + reason + '. Repair: route the reusable check through a registered Gate.');
      const location = normalized(command);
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
      const analytics = file === quality && job === analyticsProducer.job &&
        step === analyticsProducer.step && invocation === analyticsProducer.command;
      const reusableTest = command === 'node' && args.includes('--test') ||
        command === 'cargo' && ['test','clippy','fmt'].includes(args[0]) &&
        !args.includes('--version') || ['npm','npx'].includes(command) &&
        (args[0] === 'test' || args[0] === 'run' && ['test','lint','typecheck'].includes(args[1]));
      if (restrict && (declaredChecks.has(invocation) || reusableTest) && !analytics) {
        report('standalone reusable check ' + invocation);
      }
      if (restrict && ['bash','sh'].includes(command) && args.some(arg => /^-[a-z]*c[a-z]*$/.test(arg))) {
        report('inline shell interpreter requires a static repository wrapper');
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
          visit(repositoryPath, [...chain, origin], restrict);
        }
      } else if (restrict && (
        /^(?:\$|\x60|\.\.?\/)|[/.].*\$/.test(command) || command === 'eval' ||
        (tool.has(command) && args.some(arg => /^\$/.test(arg)) && !target)
      )) {
        report('unresolved or standalone quality execution route ' + [command,...args].join(' '));
      }
    }
  }

  const restricted = new Set([quality, preflight]);
  for (const file of restricted) {
    if (!entries.has(file)) continue;
    const source = read(file)?.toString('utf8') ?? '';
    for (const name of reusableReferences(source)) restricted.add('.github/workflows/' + name);
    for (const match of source.matchAll(/^\s+(?:- )?uses:\s*['"]?\.\/(\.github\/actions\/[\w./-]+)/gm)) {
      const action = ['action.yml', 'action.yaml'].map(name => path.posix.join(match[1], name))
        .find(name => entries.has(name));
      if (action) restricted.add(action);
      else problems.add(`${file} -> ${match[1]}: unresolved composite action`);
    }
  }
  for (const file of entries) {
    const source = read(file)?.toString('utf8') ?? '';
    visit(file, [], restricted.has(file));
    if (file.startsWith('.github/workflows/')) {
      for (const target of reusableReferences(source).map(name => '.github/workflows/' + name)) {
        if (!entries.has(target)) problems.add(`${file} -> ${target}: unresolved reusable workflow`);
      }
    }
  }
  return [...problems].sort();
}
