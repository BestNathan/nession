import fs from 'node:fs';
import path from 'node:path';

export const CASE_SCHEMA_VERSION = 1;
export const CASE_STAGES = new Set(['pr', 'pre-merge', 'staging', 'post-merge']); // legacy manifest read
export const REMOTE_STAGING_PROFILE = 'remote-staging';
export const STAGING_MCP_CATALOG_ASSERTION = 'mcp-catalog';
export const GIT_ORDER_ASSERTION = 'git-session-mutation-order';
export const ISSUE_SESSION_ASSERTION = 'terminal-session-readback';
export const CHROME_RELEASE_STAGING_ASSERTION = 'chrome-release-pairing';
export const CHROME_INSTALL_STAGING_ASSERTION = 'chrome-release-install';
export const CHROME_SNAPSHOT_STAGING_ASSERTION = 'chrome-staging-snapshot';
export const CHROME_STAGING_ASSERTIONS = [
  CHROME_RELEASE_STAGING_ASSERTION,
  CHROME_INSTALL_STAGING_ASSERTION,
  CHROME_SNAPSHOT_STAGING_ASSERTION,
];
export const CASE_RUNTIMES = new Set(['full-stack-local', REMOTE_STAGING_PROFILE]);
// The OS whose native capability the Case observes. A macOS-only Case must
// never be executed on the Linux runner (it would report Pending at best);
// the trusted selector routes each platform to its own job. Defaults to linux
// for every historical manifest.
export const CASE_PLATFORMS = new Set(['linux', 'macos', 'both']);
// Which execution lane a Case needs. `standard` is the default and never
// receives provider credentials. `live-cli` Cases need a real, authenticated
// external agent CLI; the trusted workflow runs them in a separate step whose
// environment carries the test gateway credential, while the standard batch
// never sees it. The Case contract is trusted-main data; target Case code is
// still untrusted, which is why the credential is scoped to the declared lane.
export const CASE_RUNNERS = new Set(['standard', 'live-cli']);
// Which native macOS host lane a Case is eligible for. `github-hosted` is the
// default and retains the clean isolated/Intel hosted runner required by
// launchd, clean-identity and hosted-only verification. A native runtime Case
// that is proven to use only job-owned home/install/config/ports/tmux/process
// state (never the live host's Nession state or service manager) may opt in
// through the optional sibling host.json metadata file
// ({"host": "self-hosted"}); the trusted workflow then prefers the repository's
// self-hosted macOS ARM64 runner for that Case. Host metadata stays outside
// case.yaml so the trusted-main PR Case Smoke reader can still parse existing
// manifests while a new host-lane contract rolls out. The declaration is
// trusted target data: the self-hosted job verifies the exact target is
// trusted main ancestry before checking it out, and the runner's own guard
// keeps service manager access unavailable.
export const CASE_HOSTS = new Set(['github-hosted', 'self-hosted']);
const CASE_HOST_METADATA = 'host.json';
// Only a Case that provably leaves no observable state may join a shared
// job-scoped runtime (#1866 SC-05). Anything else keeps its own runtime.
export const CASE_ISOLATIONS = new Set(['isolated', 'shared']);
export const VERIFIER_TYPES = new Set(['browser', 'protocol', 'runtime']);
export const RESULT_POLICIES = new Set(['all-pass']);

function scalar(value) {
  const text = String(value ?? '').trim();
  if (!text) return '';
  if (
    (text.startsWith('"') && text.endsWith('"')) ||
    (text.startsWith("'") && text.endsWith("'"))
  ) {
    return text.slice(1, -1);
  }
  if (/^\d+$/.test(text)) return Number(text);
  return text;
}

export function parseCaseYaml(text, source = 'case.yaml') {
  const lines = String(text).replace(/\r\n?/g, '\n').split('\n');
  const out = {};
  let inVerifiers = false;
  let current = null;

  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i];
    if (!raw.trim() || /^\s*#/.test(raw)) continue;
    if (raw.includes('\t')) throw new Error(source + ':' + (i + 1) + ': tabs are not allowed');

    const top = raw.match(/^([a-z_]+):\s*(.*)$/);
    if (top) {
      inVerifiers = top[1] === 'verifiers';
      current = null;
      if (inVerifiers) {
        if (top[2].trim()) throw new Error(source + ':' + (i + 1) + ': verifiers must be a block list');
        out.verifiers = [];
      } else {
        out[top[1]] = scalar(top[2]);
      }
      continue;
    }

    if (inVerifiers) {
      const item = raw.match(/^\s{2}-\s+([a-z_]+):\s*(.+)$/);
      if (item) {
        current = { [item[1]]: scalar(item[2]) };
        out.verifiers.push(current);
        continue;
      }
      const field = raw.match(/^\s{4}([a-z_]+):\s*(.+)$/);
      if (field && current) {
        current[field[1]] = scalar(field[2]);
        continue;
      }
    }

    throw new Error(source + ':' + (i + 1) + ': unsupported case.yaml syntax');
  }
  return out;
}

function canonicalIssue(value) {
  const issue = Number(value);
  if (!Number.isSafeInteger(issue) || issue <= 0) throw new Error('case issue must be a positive integer');
  return issue;
}

function canonicalCriterion(value) {
  const criterion = String(value ?? '').trim().toUpperCase();
  if (!/^SC-\d{2,}$/.test(criterion)) throw new Error('invalid case criterion: ' + (criterion || '(empty)'));
  return criterion;
}

function relativeEntry(value) {
  const entry = String(value ?? '').trim();
  if (!entry) throw new Error('verifier entry is required');
  if (path.isAbsolute(entry) || entry.split(/[\\/]+/).includes('..')) {
    throw new Error('verifier entry must stay inside its Case directory: ' + entry);
  }
  if (entry === '.' || entry.startsWith('./')) throw new Error('verifier entry must use a canonical relative filename');
  return entry.replaceAll('\\', '/');
}

function readCaseHostMetadata(caseDir) {
  const metadataPath = path.join(caseDir, CASE_HOST_METADATA);
  const stat = fs.lstatSync(metadataPath, { throwIfNoEntry: false });
  if (!stat) return 'github-hosted';
  if (stat.isSymbolicLink() || !stat.isFile()) throw new Error('Case host metadata must be a real file');
  if (stat.size > 512) throw new Error('Case host metadata is too large');
  let raw;
  try {
    raw = JSON.parse(fs.readFileSync(metadataPath, 'utf8'));
  } catch (error) {
    throw new Error('invalid Case host metadata JSON: ' + error.message);
  }
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('Case host metadata must be an object');
  }
  for (const key of Object.keys(raw)) {
    if (key !== 'host') throw new Error('unsupported Case host metadata field: ' + key);
  }
  return String(raw.host ?? '').trim().toLowerCase();
}

// Remote Case input is a declarative assertion. The protected executor owns
// the route, credentials and protocol implementation.
export function validateRemoteStagingAssertion(raw) {
  if (!raw || Object.keys(raw).length !== 1 || ![STAGING_MCP_CATALOG_ASSERTION, ISSUE_SESSION_ASSERTION, GIT_ORDER_ASSERTION, ...CHROME_STAGING_ASSERTIONS].includes(raw.operation)) {
    throw new Error('unsupported remote Staging assertion');
  }
  return raw.operation;
}

export function validateCaseManifest(raw, caseDir) {
  const allowed = new Set([
    'schema_version',
    'issue',
    'criterion',
    'stage',
    'platform',
    'runner',
    'runtime',
    'isolation',
    'verifiers',
    'result_policy',
  ]);
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new Error('unsupported case manifest field: ' + key);
  }

  if (Number(raw.schema_version) !== CASE_SCHEMA_VERSION) {
    throw new Error('unsupported case schema_version: ' + raw.schema_version);
  }
  const issue = canonicalIssue(raw.issue);
  const criterion = canonicalCriterion(raw.criterion);
  const stage = String(raw.stage ?? '').trim().toLowerCase();
  if (!CASE_STAGES.has(stage)) throw new Error('unsupported case stage: ' + (stage || '(empty)'));
  const platform = String(raw.platform ?? 'linux').trim().toLowerCase();
  if (!CASE_PLATFORMS.has(platform)) throw new Error('unsupported case platform: ' + (platform || '(empty)'));
  const runner = String(raw.runner ?? 'standard').trim().toLowerCase();
  if (!CASE_RUNNERS.has(runner)) throw new Error('unsupported case runner: ' + (runner || '(empty)'));
  const host = caseDir ? readCaseHostMetadata(caseDir) : 'github-hosted';
  if (!CASE_HOSTS.has(host)) throw new Error('unsupported case host: ' + (host || '(empty)'));
  if (platform === 'linux' && host !== 'github-hosted') {
    throw new Error('case host self-hosted requires a macOS-capable platform');
  }
  const runtime = String(raw.runtime ?? '').trim();
  if (!CASE_RUNTIMES.has(runtime)) throw new Error('unsupported runtime profile: ' + (runtime || '(empty)'));
  const resultPolicy = String(raw.result_policy ?? '').trim();
  if (!RESULT_POLICIES.has(resultPolicy)) {
    throw new Error('unsupported result_policy: ' + (resultPolicy || '(empty)'));
  }
  // #1866 Phase B: sharing a runtime across Cases is a claim that the Case leaves
  // no state a later Case could observe. That claim must be explicit; the default
  // keeps today's fresh-runtime behaviour.
  const isolation = String(raw.isolation ?? 'isolated').trim().toLowerCase();
  if (!CASE_ISOLATIONS.has(isolation)) {
    throw new Error('unsupported case isolation: ' + (isolation || '(empty)'));
  }
  if (host === 'self-hosted') {
    if (stage !== 'post-merge') throw new Error('case host self-hosted requires stage post-merge');
    if (runner !== 'standard') throw new Error('case host self-hosted requires runner standard');
    if (isolation === 'shared') throw new Error('case host self-hosted requires isolated runtime');
  }
  if (!Array.isArray(raw.verifiers) || raw.verifiers.length === 0) {
    throw new Error('case requires at least one verifier');
  }

  const seenEntries = new Set();
  const verifiers = raw.verifiers.map((item, index) => {
    if (!item || typeof item !== 'object') throw new Error('verifier[' + index + '] must be an object');
    for (const key of Object.keys(item)) {
      if (!['type', 'entry'].includes(key)) throw new Error('unsupported verifier field: ' + key);
    }
    const type = String(item.type ?? '').trim().toLowerCase();
    if (!VERIFIER_TYPES.has(type)) throw new Error('unsupported verifier type: ' + (type || '(empty)'));
    const entry = relativeEntry(item.entry);
    if (seenEntries.has(entry)) throw new Error('duplicate verifier entry: ' + entry);
    seenEntries.add(entry);
    if (caseDir) {
      const full = path.resolve(caseDir, entry);
      const root = path.resolve(caseDir) + path.sep;
      if (!full.startsWith(root) || !fs.existsSync(full) || (fs.lstatSync(full).isSymbolicLink() || !fs.lstatSync(full).isFile())) {
        throw new Error('missing verifier entry: ' + entry);
      }
    }
    return { type, entry };
  });

  if (runtime === REMOTE_STAGING_PROFILE) {
    if (stage !== 'post-merge' || platform !== 'linux' || runner !== 'standard' ||
        isolation !== 'isolated' || verifiers.length !== 1 ||
        verifiers[0].type !== 'protocol' || verifiers[0].entry !== 'assertion.json') {
      throw new Error('remote Staging Case requires one isolated post-merge protocol assertion');
    }
    if (caseDir) {
      const assertion = path.join(caseDir, verifiers[0].entry);
      if (fs.statSync(assertion).size > 1024) throw new Error('remote Staging assertion is too large');
      validateRemoteStagingAssertion(JSON.parse(fs.readFileSync(assertion, 'utf8')));
    }
  }

  if (caseDir) {
    const criterionDir = path.basename(caseDir);
    const issueDir = path.basename(path.dirname(caseDir));
    if (issueDir !== String(issue)) {
      throw new Error('case path issue ' + issueDir + ' does not match manifest issue ' + issue);
    }
    if (criterionDir !== criterion) {
      throw new Error('case path criterion ' + criterionDir + ' does not match manifest criterion ' + criterion);
    }
  }

  return {
    schema_version: CASE_SCHEMA_VERSION,
    issue,
    criterion,
    stage,
    platform,
    runner,
    host,
    runtime,
    isolation,
    verifiers,
    result_policy: resultPolicy,
  };
}

export function readCase(caseDir) {
  const manifestPath = path.join(caseDir, 'case.yaml');
  const manifestStat = fs.lstatSync(manifestPath, { throwIfNoEntry: false });
  if (!manifestStat) throw new Error('missing case.yaml: ' + manifestPath);
  if (manifestStat.isSymbolicLink() || !manifestStat.isFile()) throw new Error('Case manifest must be a real file');
  const raw = parseCaseYaml(fs.readFileSync(manifestPath, 'utf8'), manifestPath);
  return {
    dir: path.resolve(caseDir),
    manifestPath,
    manifest: validateCaseManifest(raw, caseDir),
  };
}

export function discoverCases(casesRoot) {
  const root = path.resolve(casesRoot);
  if (!fs.existsSync(root)) return [];
  if (fs.lstatSync(root).isSymbolicLink()) throw new Error('Case root symlink forbidden');
  const cases = [];
  const owners = new Set();

  for (const issueName of fs.readdirSync(root).sort()) {
    const issueDir = path.join(root, issueName);
    if (fs.lstatSync(issueDir).isSymbolicLink() || !fs.lstatSync(issueDir).isDirectory()) throw new Error('case registry contains non-directory or symlink: ' + issueName);
    if (!/^\d+$/.test(issueName)) throw new Error('invalid Issue directory in case registry: ' + issueName);

    for (const criterionName of fs.readdirSync(issueDir).sort()) {
      const caseDir = path.join(issueDir, criterionName);
      if (fs.lstatSync(caseDir).isSymbolicLink() || !fs.lstatSync(caseDir).isDirectory()) {
        throw new Error('Issue case registry contains non-directory or symlink: ' + issueName + '/' + criterionName);
      }
      if (!/^SC-\d{2,}$/.test(criterionName)) {
        throw new Error('invalid SC directory in case registry: ' + issueName + '/' + criterionName);
      }
      const item = readCase(caseDir);
      const owner = item.manifest.issue + '/' + item.manifest.criterion;
      if (owners.has(owner)) throw new Error('duplicate Case ownership: ' + owner);
      owners.add(owner);
      cases.push(item);
    }
  }
  return cases;
}

export function validateCaseAgainstAcceptanceContext(caseManifest, context) {
  if (caseManifest.issue !== Number(context.issue?.number)) {
    throw new Error('Case issue does not match trusted Acceptance context');
  }
  if ((caseManifest.stage === 'pre-merge' ? 'pr' : caseManifest.stage) !== (context.stage === 'pre-merge' ? 'pr' : context.stage)) {
    throw new Error(
      caseManifest.criterion + ' Case stage ' + caseManifest.stage +
      ' does not match trusted stage ' + context.stage,
    );
  }
  const criterion = (context.criteria ?? []).find((item) => item.criterion === caseManifest.criterion);
  if (!criterion) {
    throw new Error(
      caseManifest.criterion + ' is absent from trusted ' + context.stage + ' Acceptance contract',
    );
  }
  return criterion;
}

export function aggregateVerifierResults(verifiers, policy = 'all-pass') {
  if (policy !== 'all-pass') throw new Error('unsupported result policy: ' + policy);
  if (!Array.isArray(verifiers) || verifiers.length === 0) return 'Pending';
  if (verifiers.some((item) => item.result === 'Error')) return 'Error';
  if (verifiers.some((item) => item.result === 'Fail')) return 'Fail';
  if (verifiers.some((item) => item.result === 'Pending')) return 'Pending';
  return verifiers.every((item) => item.result === 'Pass') ? 'Pass' : 'Error';
}
