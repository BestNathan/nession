// The protected Quality planner imports this module from its own checkout.
// Candidate routes and the exception's files are inspected as data.
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {readCatalog} from '../../gates/lib/catalog.mjs';
import {loadQualityPolicy} from './quality-impact.mjs';
import {auditExecutionRoutes} from './gate-execution-routes.mjs';
import {repositoryGit} from '../../gates/lib/impact.mjs';

const legacyChrome = {
  entrypoint: '.github/workflows/ci-chrome-linux-canary.yml',
  job: 'canary',
  step: 'Execute the disposable sandboxed Chrome lifecycle fixture',
  owner: 'CI / Chrome Linux Canary (#5411)',
  issue: '#5451',
  expires: '2027-02-01',
  adapter: 'scripts/ci/chrome-linux-canary/run.sh',
  files: {
    '.github/workflows/ci-chrome-linux-canary.yml': '35bca432179ce1596b4c8c795c033416a5ed8187',
    'scripts/ci/chrome-linux-canary/run.sh': 'f690b8ef9b39f1df4f1cfc679e4a35a0a1d515b2',
    'scripts/ci/chrome-linux-canary/chrome.apparmor': '4664ab4d507908a3ff092917e0a5f3bc2feb830f',
  },
};

const repair = 'Keep the reviewed #5411 route intact until #5451 has equivalent protected Gate evidence.';

function blobId(body) {
  return createHash('sha1').update(`blob ${body.length}\0`).update(body).digest('hex');
}

function executionEntry(file) {
  return /^\.github\/(?:workflows\/[^/]+|actions\/.+\/action)\.ya?ml$/.test(file) ||
    file.startsWith('.githooks/') || file === 'justfile';
}

export function auditLegacyChrome(files, read, {now = new Date(), requireChrome = false} = {}) {
  const contract = legacyChrome;
  const problems = [];
  const origin = `${contract.entrypoint} / ${contract.job} / ${contract.step} -> ${contract.adapter}`;
  const report = (route, reason) => problems.push(
    `${route}: ${reason}. Owner ${contract.owner}. Repair: ${repair}`,
  );
  // Historical or reduced source trees can predate #5413.
  if (requireChrome || Object.keys(contract.files).some(file => files.has(file))) {
    if (now.toISOString().slice(0, 10) >= contract.expires) {
      report(origin, `${contract.issue} legacy execution contract expired on ${contract.expires}`);
    }
    for (const [file, expected] of Object.entries(contract.files)) {
      const body = read(file);
      if (!body || blobId(body) !== expected) {
        report(origin, `reviewed execution contract changed at ${file}`);
      }
    }
  }
  for (const file of files) {
    if (file === contract.entrypoint || !executionEntry(file)) continue;
    if (read(file)?.includes(contract.adapter)) {
      report(`${file} -> ${contract.adapter}`, 'legacy adapter referenced outside its reviewed entrypoint');
    }
  }
  return problems;
}

function sourcePaths(root, revision) {
  const args = revision ? ['ls-tree', '-rz', '--name-only', revision] : ['ls-files', '-z'];
  return new Set(repositoryGit(root, args)
    .toString('utf8').split('\0').filter(Boolean));
}

export function hasProtectedChromeRoute(root, revision) {
  return repositoryGit(root, ['ls-tree', revision, '--', legacyChrome.entrypoint]).length > 0;
}

export function auditGateArchitecture(root, revision, options) {
  if (revision !== undefined && !/^[0-9a-f]{40}$/.test(revision)) {
    throw Error('expected a full candidate commit SHA');
  }
  const files = sourcePaths(root, revision);
  const cache = new Map();
  const readSource = file => {
    if (!files.has(file)) return null;
    if (revision) {
      const row = repositoryGit(root, ['ls-tree', revision, '--', file]).toString('utf8');
      if (!/^100(?:644|755) blob [a-f0-9]{40}\t/.test(row)) {
        throw Error(`expected regular execution source at ${file}`);
      }
      return repositoryGit(root, ['show', `${revision}:${file}`]);
    }
    const absolute = path.join(root, file);
    if (!fs.existsSync(absolute)) return null;
    if (!fs.lstatSync(absolute).isFile()) throw Error(`expected regular execution source at ${file}`);
    return fs.readFileSync(absolute);
  };
  const read = file => {
    if (!cache.has(file)) cache.set(file, readSource(file));
    return cache.get(file);
  };
  const {gates, suites} = revision ? loadQualityPolicy(root, revision) : {
    gates: readCatalog(root).gates,
    suites: Object.fromEntries(fs.readdirSync(path.join(root, 'gates/suites'))
      .filter(file => file.endsWith('.gates')).map(file => [file.slice(0, -6), true])),
  };
  return [
    ...auditLegacyChrome(files, read, options),
    ...auditExecutionRoutes({
      entries: new Set([...files].filter(executionEntry)), read, gates,
      protectedGates: options?.protectedGates,
      suites: Object.keys(suites), legacyEntrypoint: legacyChrome.entrypoint, now: options?.now,
    }),
  ];
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const problems = auditGateArchitecture(process.cwd());
    if (problems.length) {
      console.error(problems.join('\n'));
      process.exitCode = 1;
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
