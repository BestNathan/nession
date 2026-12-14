#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { BOT_ID, BOT_LOGIN, IDENTITY_PATH, validateFirstPartyDispatchSource } from '../deployment-identity-dispatch.mjs';

export const REPOSITORY = 'BestNathan/nession';
export const SNAPSHOT_WORKFLOW = '.github/workflows/release-snapshot.yml';
export const GHCR = 'ghcr.io/bestnathan/nession';
export const ACR = 'crpi-ck06yio90i1ttwlz.cn-beijing.personal.cr.aliyuncs.com/n_public/nession';
export const ROLES = ['agent', 'server', 'ui', 'mcp'];
export const PLATFORMS = ['linux/amd64', 'linux/arm64'];
export const SHA = /^[0-9a-f]{40}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;
const PROFILE = 'staging-prebuilt-v1';
const OWNER_ID = 26139217;
const MANIFEST = 'nession-build-provenance.json';
const MAX_ARCHIVE = 64 * 1024;
const UPLOAD_STEP = 'Upload authenticated snapshot provenance';
const FIRST_PARTY_READ_COMMANDS = Object.freeze(['read', 'read-components']);
const RUN_ID = /^[1-9][0-9]{0,15}$/;

function requireThat(condition, message) {
  if (!condition) throw new Error('snapshot provenance: ' + message);
}

const id = (value) => Number.isSafeInteger(value) && value > 0;
const digest = (value) => 'sha256:' + createHash('sha256').update(value).digest('hex');
const keys = (object, expected) => object && typeof object === 'object' &&
  !Array.isArray(object) && Object.keys(object).sort().join(',') === [...expected].sort().join(',');
const exact = (value, pattern) => typeof value === 'string' && pattern.test(value) && !/\s/.test(value);

function recipeDigest() {
  const hash = createHash('sha256');
  for (const file of [SNAPSHOT_WORKFLOW, 'scripts/ci/snapshot-build.sh', 'scripts/ci/build-prebuilt-binaries.sh']) {
    hash.update(digest(fs.readFileSync(new URL('../../' + file, import.meta.url))));
  }
  return 'sha256:' + hash.digest('hex');
}

export function buildIdentity(sourceSha, cols, fontSize, recipe = recipeDigest()) {
  requireThat(exact(sourceSha, SHA), 'source must be a full lowercase commit SHA');
  requireThat(exact(String(cols), /^[1-9][0-9]{0,2}$/) &&
    exact(String(fontSize), /^[1-9][0-9]?$/), 'invalid terminal build configuration');
  requireThat(exact(recipe, DIGEST), 'invalid build recipe digest');
  const config = {
    build_profile: PROFILE,
    recipe_digest: recipe,
    platforms: [...PLATFORMS],
    terminal_config: { cols: Number(cols), web_max_font_size: Number(fontSize) },
  };
  return { source_sha: sourceSha, ...config, build_config_digest: digest(JSON.stringify(config)) };
}

export function artifactName(identity) {
  return 'nession-build-provenance-' + identity.source_sha + '-' + identity.build_config_digest.slice(7);
}

export function snapshotTag(role, identity) {
  requireThat(ROLES.includes(role), 'unknown snapshot image role');
  return role + '-snapshot-' + identity.source_sha + '-' + identity.build_config_digest.slice(7);
}

export function validateManifest(value) {
  requireThat(value?.schema_version === 2 && value.kind === 'nession_build_provenance' &&
    value.repository === REPOSITORY, 'unsupported snapshot manifest');
  requireThat(exact(value.recipe_digest, DIGEST), 'snapshot recipe digest is missing or invalid');
  const { cols, web_max_font_size: fontSize } = value.terminal_config ?? {};
  const identity = buildIdentity(value.source_sha, cols, fontSize, value.recipe_digest);
  requireThat(value.build_profile === PROFILE && value.build_config_digest === identity.build_config_digest &&
    JSON.stringify(value.terminal_config) === JSON.stringify(identity.terminal_config) &&
    JSON.stringify(value.platforms) === JSON.stringify(PLATFORMS), 'snapshot build identity mismatch');
  const producer = value.producer;
  requireThat(keys(producer, ['workflow_sha', 'run_id', 'run_attempt']) &&
    exact(producer.workflow_sha, SHA) && id(producer.run_id) && id(producer.run_attempt), 'invalid workflow identity');
  requireThat(keys(value.images, ROLES), 'snapshot requires every image role exactly once');
  for (const role of ROLES) {
    const image = value.images[role];
    const registries = Object.keys(image?.digests ?? {});
    requireThat(image?.tag === snapshotTag(role, identity) && registries.includes(GHCR) &&
      registries.every(registry => registry === GHCR || registry === ACR) &&
      keys(image.platform_digests, registries), 'invalid snapshot image identity for ' + role);
    for (const registry of registries) {
      const platforms = image.platform_digests[registry];
      requireThat(exact(image.digests[registry], DIGEST) && keys(platforms, ['amd64', 'arm64']) &&
        Object.values(platforms).every(value => exact(value, DIGEST)), 'invalid registry digests for ' + role);
    }
  }
  return value;
}

export function verifyProducer(manifest, run, jobs, artifact) {
  const { run_id, run_attempt, workflow_sha } = validateManifest(manifest).producer;
  const validatedIssueDispatch = run?.actor?.id === 41898282 &&
    run.triggering_actor?.id === 41898282 && run_attempt === 1 &&
    /^Snapshot [a-f0-9]{40} issue-(?:comment:[1-9][0-9]{0,15}|publisher:[1-9][0-9]{0,15}:[1-9][0-9]{0,15})$/
      .test(run.display_title ?? '') &&
    run.display_title.startsWith('Snapshot ' + manifest.source_sha + ' ') &&
    jobs?.jobs?.filter(job => job.name === 'prepare' && job.run_id === run_id &&
      job.run_attempt === run_attempt && job.conclusion === 'success' &&
      job.steps?.filter(step => step.name === 'Authenticate Issue snapshot request' &&
        step.status === 'completed' && step.conclusion === 'success').length === 1).length === 1;
  const ownerDispatch = run?.actor?.id === OWNER_ID &&
    (run.triggering_actor == null || run.triggering_actor.id === OWNER_ID);
  requireThat(run?.id === run_id && run.run_attempt === run_attempt && run.head_sha === workflow_sha &&
    run.path?.split('@')[0] === SNAPSHOT_WORKFLOW && run.head_branch === 'main' &&
    run.event === 'workflow_dispatch' && run.repository?.full_name === REPOSITORY &&
    run.head_repository?.full_name === REPOSITORY && (ownerDispatch || validatedIssueDispatch) &&
    run.status === 'completed' && run.conclusion === 'success' && id(run.workflow_id), 'untrusted snapshot workflow attempt');
  requireThat(Array.isArray(jobs?.jobs) && jobs.jobs.length === jobs.total_count && jobs.total_count < 100,
    'invalid or truncated snapshot jobs');
  const publishers = jobs.jobs.filter(job => job.name === 'publish');
  requireThat(publishers.length === 1 && publishers.every(job =>
    job.run_id === run_id && job.run_attempt === run_attempt && job.status === 'completed' &&
    job.conclusion === 'success' && job.steps?.filter(step => step.name === UPLOAD_STEP &&
      step.status === 'completed' && step.conclusion === 'success').length === 1), 'missing successful snapshot publisher');
  requireThat(id(artifact?.id) && artifact.name === artifactName(manifest) &&
    artifact.expired === false && artifact.workflow_run?.id === run_id &&
    artifact.workflow_run.head_sha === workflow_sha && exact(artifact.digest, DIGEST) &&
    id(artifact.size_in_bytes) && artifact.size_in_bytes <= MAX_ARCHIVE, 'invalid snapshot artifact metadata');
  return {
    schema_version: 1, kind: 'nession_snapshot_build_source', repository: REPOSITORY,
    source_sha: manifest.source_sha, build_config_digest: manifest.build_config_digest,
    run_id, run_attempt, workflow_id: run.workflow_id, head_sha: workflow_sha,
    event: run.event, head_branch: run.head_branch, path: SNAPSHOT_WORKFLOW,
    artifact_id: artifact.id, artifact_name: artifact.name, artifact_digest: artifact.digest,
  };
}

function gh(route, format = 'json') {
  const args = ['api', 'repos/' + REPOSITORY + route];
  // GitHub logs contain ANSI markup. Only the publication receipt is parsed,
  // and raw logs stay in the trusted process.
  if (format === 'text') args.push('--allow-escape-sequences');
  const output = execFileSync('gh', args, {
    maxBuffer: format === 'archive' ? MAX_ARCHIVE : 8 * 1024 * 1024, timeout: 30000,
  });
  if (format === 'archive') return output;
  if (format === 'text') return output.toString('utf8');
  return JSON.parse(output);
}

export function readProvenanceArchive(artifact) {
  requireThat(id(artifact?.id) && artifact.expired === false && exact(artifact.digest, DIGEST) &&
    id(artifact.size_in_bytes) && artifact.size_in_bytes <= MAX_ARCHIVE, 'invalid snapshot archive metadata');
  const bytes = gh('/actions/artifacts/' + artifact.id + '/zip', 'archive');
  requireThat(digest(bytes) === artifact.digest, 'snapshot archive digest mismatch');
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'snapshot-provenance-'));
  try {
    const file = path.join(temp, 'manifest.zip');
    fs.writeFileSync(file, bytes, { mode: 0o600 });
    const options = { encoding: 'utf8', maxBuffer: MAX_ARCHIVE, timeout: 5000 };
    requireThat(execFileSync('unzip', ['-Z1', file], options).trim() === MANIFEST,
      'snapshot archive must contain exactly one manifest');
    return execFileSync('unzip', ['-p', file, MANIFEST], options);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
}

export function authenticateArtifact(artifactId, expectedSource) {
  requireThat(id(artifactId), 'invalid manifest artifact ID');
  const artifact = gh('/actions/artifacts/' + artifactId);
  requireThat(artifact.id === artifactId, 'snapshot artifact ID mismatch');
  const text = readProvenanceArchive(artifact);
  const manifest = validateManifest(JSON.parse(text));
  requireThat(expectedSource == null || manifest.source_sha === expectedSource, 'snapshot source SHA mismatch');
  const { run_id, run_attempt } = manifest.producer;
  const route = '/actions/runs/' + run_id + '/attempts/' + run_attempt;
  const run = gh(route);
  const jobs = gh(route + '/jobs?per_page=100');
  const build = verifyProducer(manifest, run, jobs, artifact);
  const publisher = jobs.jobs.find(job => job.name === 'publish');
  requireThat(id(publisher?.id), 'missing snapshot publication job ID');
  const log = gh('/actions/jobs/' + publisher.id + '/logs', 'text');
  verifyPublicationLog(log, manifest, build);
  return { manifest, build, text };
}

export function verifyPublicationLog(log, manifest, build) {
  const entries = [...log.matchAll(/^\d{4}-\d\d-\d\dT[0-9:.]+Z SNAPSHOT_PUBLISHED_V1 (\{[^\r\n]+\})\r?$/gm)];
  requireThat(entries.length === 1, 'missing or ambiguous snapshot publication receipt');
  const { artifact_id, artifact_digest, ...published } = JSON.parse(entries[0][1]);
  requireThat(artifact_id === build.artifact_id && artifact_digest === build.artifact_digest &&
    JSON.stringify(published) === JSON.stringify(manifest), 'snapshot publication receipt does not match artifact bytes');
}

export function indexIdentity(raw) {
  const value = JSON.parse(raw);
  requireThat(value.schemaVersion === 2 &&
    ['application/vnd.oci.image.index.v1+json',
      'application/vnd.docker.distribution.manifest.list.v2+json'].includes(value.mediaType) &&
    Array.isArray(value.manifests) && value.manifests.length === 2, 'invalid two-platform image index');
  const platforms = {};
  for (const arch of ['amd64', 'arm64']) {
    const found = value.manifests.filter(entry => entry?.platform?.os === 'linux' && entry.platform.architecture === arch);
    requireThat(found.length === 1 && exact(found[0].digest, DIGEST), 'missing or ambiguous image platform: ' + arch);
    platforms[arch] = found[0].digest;
  }
  return { digest: digest(raw), platforms };
}

export function registryIndex(reference) {
  const raw = execFileSync('skopeo', ['inspect', '--raw', 'docker://' + reference], {
    maxBuffer: MAX_ARCHIVE, timeout: 90000,
  });
  return indexIdentity(raw);
}

function verifyRegistry(manifest) {
  for (const role of ROLES) {
    const image = manifest.images[role];
    const expected = image.digests[GHCR];
    const actual = registryIndex(GHCR + '@' + expected);
    requireThat(actual.digest === expected &&
      Object.entries(actual.platforms).every(([arch, value]) => image.platform_digests[GHCR][arch] === value),
    'registry does not match immutable manifest for ' + role);
  }
}

export function readReuse(identity) {
  const inventory = gh('/actions/artifacts?per_page=100&name=' + artifactName(identity));
  requireThat(Array.isArray(inventory.artifacts) && inventory.artifacts.length === inventory.total_count &&
    inventory.total_count < 100, 'unbounded snapshot artifact inventory');
  const active = inventory.artifacts.filter(artifact => artifact.expired === false);
  if (active.length === 0) return null;
  requireThat(active.length === 1, 'ambiguous snapshot artifact identity');
  const authenticated = authenticateArtifact(active[0].id, identity.source_sha);
  requireThat(authenticated.manifest.build_config_digest === identity.build_config_digest,
    'reused snapshot has a different build configuration');
  verifyRegistry(authenticated.manifest);
  return authenticated.build;
}

export function stageAuthenticatedSnapshot(artifactId, directory, sourceSha) {
  const { manifest, build, text } = authenticateArtifact(artifactId, sourceSha);
  verifyRegistry(manifest);
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, MANIFEST), text);
  fs.writeFileSync(path.join(directory, 'build-source.json'), JSON.stringify(build));
  return build;
}

export const COMPONENT_PROVENANCE = 'component-provenance.json';

// Role-selective deployments authenticate one snapshot artifact per role.
// Retained roles point at their previously authenticated artifact; the
// updated roles point at the new snapshot. Each component is re-authenticated
// from the artifact bytes, producer run/jobs, publication receipt and
// registry, so a per-role annotation cannot claim an unauthenticated identity.
export function authenticateComponents(assignments, expectedPrimarySource) {
  requireThat(assignments && typeof assignments === 'object' && !Array.isArray(assignments),
    'component artifact assignments must be an object');
  const roles = Object.keys(assignments);
  requireThat(roles.length > 0 && roles.every(role => ROLES.includes(role)),
    'component artifact assignments must name approved image roles');
  const components = {};
  for (const role of roles) {
    const artifactId = Number(assignments[role]);
    requireThat(id(artifactId), 'invalid component artifact ID');
    const { manifest, build, text } = authenticateArtifact(artifactId, null);
    verifyRegistry(manifest);
    requireThat(manifest.images[role]?.tag === snapshotTag(role, manifest),
      'component manifest has an invalid role tag');
    components[role] = {
      artifact_id: build.artifact_id,
      artifact_digest: build.artifact_digest,
      manifest_sha256: createHash('sha256').update(text).digest('hex'),
      manifest,
      build_source: build,
    };
  }
  const sources = new Set(Object.values(components).map(component => component.manifest.source_sha));
  if (expectedPrimarySource != null) {
    requireThat(exact(expectedPrimarySource, SHA), 'component primary source must be a full commit SHA');
  } else {
    requireThat(sources.size === 1, 'component primary source is ambiguous');
  }
  const sourceSha = expectedPrimarySource ?? [...sources][0];
  requireThat(sources.has(sourceSha), 'component primary source is not present in the selection');
  return {
    schema_version: 1,
    kind: 'nession_component_build_provenance',
    source_sha: sourceSha,
    components,
  };
}

export function stageAuthenticatedComponents(assignments, directory, expectedPrimarySource) {
  const provenance = authenticateComponents(assignments, expectedPrimarySource);
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, COMPONENT_PROVENANCE),
    JSON.stringify(provenance, null, 2) + '\n');
  return provenance;
}

// #5029 SC-04: Deploy / Identity may read and stage already-published
// snapshots only for an authenticated first-party shared-staging observation.
// Snapshot creation (prepare/emit) and mirroring retain the owner/Issue gates.
function firstPartySnapshotReadAuthorized(command, env = process.env) {
  if (!FIRST_PARTY_READ_COMMANDS.includes(command) ||
      env.SNAPSHOT_FIRST_PARTY_READ_ONLY !== 'true' ||
      env.GITHUB_REPOSITORY !== REPOSITORY || env.GITHUB_REF !== 'refs/heads/main' ||
      env.GITHUB_EVENT_NAME !== 'workflow_dispatch' || env.GITHUB_RUN_ATTEMPT !== '1' ||
      env.GITHUB_WORKFLOW_REF !== REPOSITORY + '/' + IDENTITY_PATH + '@refs/heads/main' ||
      env.GITHUB_ACTOR_ID !== String(BOT_ID) || env.GITHUB_ACTOR !== BOT_LOGIN ||
      env.GITHUB_TRIGGERING_ACTOR !== BOT_LOGIN ||
      !exact(env.GITHUB_SHA, SHA) || !exact(env.GITHUB_RUN_ID, RUN_ID) ||
      !exact(env.PROVENANCE_RUN_ID, RUN_ID) || !exact(env.PROVENANCE_RUN_ATTEMPT, RUN_ID)) {
    return false;
  }
  let provenance;
  try {
    provenance = JSON.parse(String(env.DISPATCH_PROVENANCE ?? ''));
  } catch {
    return false;
  }
  try {
    validateFirstPartyDispatchSource(provenance, {
      callerRunId: Number(env.GITHUB_RUN_ID),
      callerRunAttempt: 1,
      callerHeadSha: env.GITHUB_SHA,
      sourceRunId: Number(env.PROVENANCE_RUN_ID),
      sourceRunAttempt: Number(env.PROVENANCE_RUN_ATTEMPT),
    });
  } catch {
    return false;
  }
  return true;
}

function authenticatedDispatch(command) {
  const owner = Number(process.env.GITHUB_ACTOR_ID) === OWNER_ID &&
    process.env.GITHUB_TRIGGERING_ACTOR === 'BestNathan';
  const issue = ['prepare', 'emit'].includes(command) && process.env.SNAPSHOT_ISSUE_SOURCE === 'authorized' &&
    process.env.GITHUB_WORKFLOW_REF === REPOSITORY + '/' + SNAPSHOT_WORKFLOW + '@refs/heads/main' &&
    process.env.GITHUB_RUN_ATTEMPT === '1' && process.env.GITHUB_ACTOR === 'github-actions[bot]' &&
    process.env.GITHUB_TRIGGERING_ACTOR === 'github-actions[bot]';
  const firstPartyRead = firstPartySnapshotReadAuthorized(command);
  requireThat(process.env.GITHUB_REPOSITORY === REPOSITORY &&
    process.env.GITHUB_REF === 'refs/heads/main' && process.env.GITHUB_EVENT_NAME === 'workflow_dispatch' &&
    (owner || issue || firstPartyRead) && exact(process.env.GITHUB_SHA, SHA),
    'snapshot requires an owner-authorized main dispatch');
}

function main([command, ...args]) {
  authenticatedDispatch(command);
  if (command === 'prepare') {
    const [source, cols, fontSize, file] = args;
    const identity = buildIdentity(source, cols, fontSize);
    const resolved = gh('/commits/' + source);
    requireThat(resolved.sha === source && resolved.commit && exact(resolved.commit.committer.date,
      /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/), 'source commit is unavailable or mismatched');
    const reused = readReuse(identity);
    fs.writeFileSync(file, JSON.stringify(identity));
    fs.appendFileSync(process.env.GITHUB_OUTPUT,
      'source_sha=' + source + '\nbuild_time=' + resolved.commit.committer.date +
      '\ncols=' + identity.terminal_config.cols + '\nfont_size=' + identity.terminal_config.web_max_font_size +
      '\nreuse=' + (reused ? reused.artifact_id : '') + '\n');
    if (reused) console.log('SNAPSHOT_REUSED_V1 ' + JSON.stringify(reused));
  } else if (command === 'emit') {
    const [identityPath, imagesPath, output] = args;
    const manifest = validateManifest({
      schema_version: 2, kind: 'nession_build_provenance', repository: REPOSITORY,
      ...JSON.parse(fs.readFileSync(identityPath, 'utf8')),
      producer: { workflow_sha: process.env.GITHUB_SHA, run_id: Number(process.env.GITHUB_RUN_ID),
        run_attempt: Number(process.env.GITHUB_RUN_ATTEMPT) },
      images: JSON.parse(fs.readFileSync(imagesPath, 'utf8')),
    });
    fs.writeFileSync(output, JSON.stringify(manifest, null, 2) + '\n');
  } else if (command === 'read') {
    const [artifactId, directory, sourceSha] = args;
    requireThat(exact(artifactId, /^[1-9][0-9]{0,15}$/), 'invalid manifest artifact ID');
    const build = stageAuthenticatedSnapshot(Number(artifactId), directory, sourceSha);
    console.log('SNAPSHOT_AUTHENTICATED_V1 ' + JSON.stringify(build));
  } else if (command === 'read-components') {
    const [directory, sourceSha, assignmentsText] = args;
    requireThat(typeof directory === 'string' && directory.length > 0, 'invalid component directory');
    const assignments = {};
    for (const entry of String(assignmentsText ?? '').split(',')) {
      const match = /^([a-z]+)=([1-9][0-9]{0,15})$/.exec(entry);
      requireThat(match, 'invalid component artifact assignment');
      requireThat(!Object.hasOwn(assignments, match[1]), 'duplicate component artifact assignment');
      assignments[match[1]] = Number(match[2]);
    }
    const provenance = stageAuthenticatedComponents(assignments, directory, sourceSha);
    console.log('SNAPSHOT_COMPONENTS_AUTHENTICATED_V1 ' + JSON.stringify(Object.fromEntries(
      Object.entries(provenance.components).map(([role, component]) => [role, component.artifact_id]))));
  } else if (command === 'mirror') {
    const [directory, output] = args;
    const manifest = validateManifest(JSON.parse(fs.readFileSync(path.join(directory, MANIFEST), 'utf8')));
    const source = JSON.parse(fs.readFileSync(path.join(directory, 'build-source.json'), 'utf8'));
    for (const role of ROLES) {
      const image = manifest.images[role];
      const suffix = image.tag.slice(role.length + 1);
      execFileSync('bash', ['scripts/mirror-container-images.sh', GHCR, ACR, suffix, suffix, role], {
        stdio: 'inherit', env: { ...process.env, NESSION_MIRROR_SOURCE_DIGEST: image.digests[GHCR] },
      });
      const mirrored = registryIndex(ACR + ':' + image.tag);
      requireThat(Object.entries(mirrored.platforms).every(([arch, value]) =>
        image.platform_digests[GHCR][arch] === value), 'ACR platform digest mismatch for ' + role);
      image.digests[ACR] = mirrored.digest;
      image.platform_digests[ACR] = mirrored.platforms;
    }
    validateManifest(manifest);
    fs.writeFileSync(output, JSON.stringify({
      ...manifest, mirror: { source, workflow_sha: process.env.GITHUB_SHA,
        run_id: Number(process.env.GITHUB_RUN_ID), run_attempt: Number(process.env.GITHUB_RUN_ATTEMPT) },
    }, null, 2) + '\n');
  } else {
    throw new Error('unknown snapshot provenance operation');
  }
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
