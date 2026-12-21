// Trusted executor for fixed Chrome release staging Case assertions.
// Downloads the exact snapshot Chrome extension artifact, verifies digest and
// metadata, extracts the attested staging Agent/CLI binaries, and runs the
// disposable sandboxed Chrome for Testing pairing fixture as an unprivileged user.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import {
  CHROME_RELEASE_STAGING_ASSERTION,
  CHROME_INSTALL_STAGING_ASSERTION,
  CHROME_SNAPSHOT_STAGING_ASSERTION,
  CHROME_STAGING_ASSERTIONS,
} from '../../e2e/acceptance/contract/cases.mjs';
import { githubGet } from '../acceptance-ci-evidence.mjs';
import { selectFreshDeploymentBinding } from '../deployment-binding-lookup.mjs';
import { validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { readStagingMcpCaseBinding } from './staging-mcp-case-binding.mjs';
import {
  CHROME_STAGING_PROFILE,
  CHROME_STAGING_ENVIRONMENT,
  verifyChromeStagingObservation,
} from './chrome-staging-case.mjs';

const hash = value => createHash('sha256').update(value).digest('hex');
const repo = '/repos/BestNathan/nession/';
const {
  CASE_ISSUE, CASE_CRITERION, CASE_TARGET, GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT,
  TRUSTED_ROOT, GH_TOKEN,
} = process.env;

async function findSnapshotChromeArtifact(targetSha) {
  const runs = await githubGet(
    `${repo}actions/workflows/release-snapshot.yml/runs?branch=main&status=success&per_page=30`,
  );
  const matching = (runs.workflow_runs ?? []).filter(
    r => r.head_sha === targetSha && r.head_branch === 'main' && r.conclusion === 'success',
  );
  assert.ok(matching.length > 0, `no successful Release / Snapshot Artifacts run for ${targetSha}`);
  for (const run of matching) {
    const listing = await githubGet(`${repo}actions/runs/${run.id}/artifacts?per_page=100`);
    const found = (listing.artifacts ?? []).find(
      a => !a.expired && a.name.startsWith(`chrome-extension-${targetSha}-`),
    );
    if (found) {
      return {
        snapshotRunId: run.id,
        artifactId: found.id,
        artifactName: found.name,
        artifactUrl: `https://api.github.com/repos/BestNathan/nession/actions/artifacts/${found.id}/zip`,
      };
    }
  }
  throw new Error(`no unexpired chrome-extension-release artifact for ${targetSha}`);
}

function downloadArtifact(url, destFile) {
  execFileSync('curl', [
    '--fail', '--silent', '--show-error', '--location',
    '--proto', '=https', '--proto-redir', '=https',
    '-H', `Authorization: Bearer ${GH_TOKEN}`,
    '-H', 'Accept: application/vnd.github+json',
    '--connect-timeout', '15', '--max-time', '120',
    '--output', destFile, url,
  ], { stdio: 'inherit' });
  return hash(fs.readFileSync(destFile));
}

function extractAgentBinaries(imageDigest, outBinDir) {
  const cliBin = process.env.NESSION_CLI_BIN;
  assert.ok(cliBin && fs.existsSync(cliBin), 'NESSION_CLI_BIN required');
  const ref = `ghcr.io/bestnathan/nession@${imageDigest}`;
  execFileSync('docker', ['pull', '--platform', 'linux/amd64', '--quiet', ref], { stdio: 'inherit' });
  const cid = execFileSync('docker', ['create', '--platform', 'linux/amd64', ref], { encoding: 'utf8' }).trim();
  try {
    fs.mkdirSync(outBinDir, { recursive: true, mode: 0o755 });
    execFileSync('docker', ['cp', `${cid}:/usr/local/bin/nession-agent`, path.join(outBinDir, 'nession-agent')], { stdio: 'inherit' });
    fs.copyFileSync(cliBin, path.join(outBinDir, 'nession'));
    fs.chmodSync(path.join(outBinDir, 'nession-agent'), 0o755);
    fs.chmodSync(path.join(outBinDir, 'nession'), 0o755);
  } finally {
    execFileSync('docker', ['rm', '-f', cid], { stdio: 'ignore' });
  }
}

function runSandboxedChromeFixture(trustedRoot, workDir, binDir, extractedDistDir, releaseBundles = null) {
  const contract = JSON.parse(
    fs.readFileSync(path.join(trustedRoot, 'scripts/ci/chrome-linux-runtime/contract.json'), 'utf8'),
  );
  const version = contract.browser_version;
  const archiveSha = contract.archive_sha256;
  const browserSha = contract.browser_sha256;
  assert.match(version, /^[0-9.]+$/);
  assert.match(archiveSha, /^[a-f0-9]{64}$/);
  assert.match(browserSha, /^[a-f0-9]{64}$/);

  const root = '/var/lib/nession-ci';
  const browser = `${root}/chrome-${version}/chrome`;
  const profile = fs.realpathSync(path.join(trustedRoot, 'scripts/ci/chrome-linux-canary/chrome.apparmor'));
  const account = 'nession-chrome-ci';
  const runnerScript = path.join(workDir, 'run-chrome-staging.sh');
  fs.writeFileSync(runnerScript, `#!/usr/bin/env bash
set -euo pipefail
root=${JSON.stringify(root)}
version=${JSON.stringify(version)}
archive_sha=${JSON.stringify(archiveSha)}
browser_sha=${JSON.stringify(browserSha)}
browser=${JSON.stringify(browser)}
profile=${JSON.stringify(profile)}
account=${JSON.stringify(account)}
work=${JSON.stringify(workDir)}
trusted=${JSON.stringify(trustedRoot)}
bins=${JSON.stringify(binDir)}
dist=${JSON.stringify(extractedDistDir)}
root_created=false
account_created=false
profile_loaded=false
uid=
cleanup() {
  if [[ "$account_created" == true ]]; then
    if [[ "$uid" =~ ^[1-9][0-9]*$ ]] && pgrep -u "$uid" >/dev/null 2>&1; then sudo -n pkill -KILL -u "$uid" || :; fi
    sudo -n userdel "$account" || :
  fi
  if [[ "$profile_loaded" == true ]]; then sudo -n apparmor_parser --remove "$profile" || :; fi
  sudo -n rm -rf -- "$work/fixture" || :
  if [[ "$root_created" == true ]]; then sudo -n rm -rf -- "$root" || :; fi
}
trap cleanup EXIT
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --connect-timeout 15 --max-time 150 --output "$work/chrome.zip" \
  "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chrome-linux64.zip"
sudo -n mkdir -m 755 "$root"
root_created=true
sudo -n install -d -m 700 "$root/staging"
sudo -n install -m 600 "$work/chrome.zip" "$root/staging/chrome.zip"
printf '%s  %s\n' "$archive_sha" "$root/staging/chrome.zip" | sudo -n sha256sum --check --status
sudo -n /bin/sh -c 'umask 0022 && exec /usr/bin/unzip -q "$1" -d "$2"' sh "$root/staging/chrome.zip" "$root/staging"
sudo -n mv -T "$root/staging/chrome-linux64" "$root/chrome-$version"
printf '%s  %s\n' "$browser_sha" "$browser" | sha256sum --check --status
sudo -n apparmor_parser --add "$profile"
profile_loaded=true
sudo -n useradd --home-dir "$root/home" --create-home --shell /usr/sbin/nologin "$account"
account_created=true
uid="$(id -u "$account")"
gid="$(id -g "$account")"
sudo -n chmod 700 "$root/home"
sudo -n -u "$account" mkdir -m 700 "$root/home/tmp"
node_prefix="$(dirname "$(dirname "$(realpath "$(command -v node)")")")"
sudo -n cp -a -- "$node_prefix" "$root/node"
sudo -n chown -R root:root "$root/node"
sudo -n chmod -R go-w "$root/node"
sudo -n mkdir -m 755 "$root/bin"
sudo -n install -m 755 "$bins/nession" "$root/bin/nession"
sudo -n install -m 755 "$bins/nession-agent" "$root/bin/nession-agent"
mkdir -p "$work/fixture/extensions/chrome" "$work/fixture/crates/nession-chrome-bridge" "$work/fixture/crates/nession-chrome/tests"
cp -R "$trusted/extensions/chrome/package.json" "$trusted/extensions/chrome/package-lock.json" "$trusted/extensions/chrome/test" "$work/fixture/extensions/chrome/"
cp -R "$trusted/crates/nession-chrome-bridge/assets" "$work/fixture/crates/nession-chrome-bridge/"
cp -R "$trusted/crates/nession-chrome/tests/fixtures" "$work/fixture/crates/nession-chrome/tests/"
cp -R "$dist" "$work/fixture/extensions/chrome/dist"
${releaseBundles ? `mkdir -p "$work/fixture/releases/initial" "$work/fixture/releases/upgrade"
cp -R ${JSON.stringify(releaseBundles.initialDir)}/. "$work/fixture/releases/initial/"
cp -R ${JSON.stringify(releaseBundles.upgradeDir)}/. "$work/fixture/releases/upgrade/"
cat <<'RELEASES_EOF' > "$work/fixture/releases.json"
${JSON.stringify({
  initial: { directory: `${workDir}/fixture/releases/initial`, metadata_sha256: releaseBundles.initialMetaSha },
  upgrade: { directory: `${workDir}/fixture/releases/upgrade`, metadata_sha256: releaseBundles.upgradeMetaSha },
}, null, 2)}
RELEASES_EOF` : ''}
npm --prefix "$work/fixture/extensions/chrome" ci --ignore-scripts --silent
sudo -n chown -R "$uid:$gid" "$work/fixture"
chmod 755 "$work"
cd "$work/fixture/extensions/chrome"
timeout --kill-after=10s 5m sudo -n /usr/bin/setpriv --reuid "$uid" --regid "$gid" \
  --clear-groups --no-new-privs --bounding-set=-all /usr/bin/env -i \
  PATH="$root/node/bin:/usr/bin:/bin" HOME="$root/home" TMPDIR="$root/home/tmp" LANG=C.UTF-8 \
  NESSION_CHROME_FIXTURE_EXECUTABLE="$browser" \
  NESSION_CHROME_TEST_CLI="$root/bin/nession" \
  NESSION_CHROME_TEST_AGENT="$root/bin/nession-agent" ${releaseBundles ? 'NESSION_CHROME_TEST_RELEASES="$work/fixture/releases.json" ' : ''}\
  "$root/node/bin/node" --test --test-reporter=tap "$work/fixture/extensions/chrome/test/browser.test.mjs"
`, { mode: 0o700 });
  const output = execFileSync('bash', [runnerScript], { encoding: 'utf8', timeout: 8 * 60_000, maxBuffer: 12 * 1024 * 1024 });
  assert.match(output, /# pass 1|ℹ pass 1/);
  assert.match(output, /# fail 0|ℹ fail 0/);
  return output;
}

async function main() {
  assert.ok(TRUSTED_ROOT && fs.existsSync(TRUSTED_ROOT), 'TRUSTED_ROOT required');
  assert.ok(GH_TOKEN, 'GH_TOKEN required');
  const [recordsFile, output] = process.argv.slice(2);
  const records = JSON.parse(fs.readFileSync(recordsFile, 'utf8'));
  const binding = await readStagingMcpCaseBinding({
    locator: `${CASE_ISSUE}/${CASE_CRITERION}`,
    target: CASE_TARGET,
    runId: GITHUB_RUN_ID,
    environment: CHROME_STAGING_ENVIRONMENT,
    expectedOperation: CHROME_STAGING_ASSERTIONS,
  });
  const deployment = selectFreshDeploymentBinding({
    environmentId: CHROME_STAGING_ENVIRONMENT,
    sourceSha: CASE_TARGET,
    records,
  });
  const entry = records.find(x => x.record.execution_id === deployment.attestation_execution_id);
  const receipt = validateStoredRecord(entry.record).item;
  const agent = (receipt.workloads ?? []).find(w => w.role === 'agent');
  assert.ok(agent && agent.ready === true, 'attested staging agent workload must be ready');

  const started_at = new Date().toISOString();
  const workDir = fs.mkdtempSync(path.join('/var/tmp', 'nession-chrome-staging-'));
  try {
    const snap = await findSnapshotChromeArtifact(CASE_TARGET);
    const envelopePath = path.join(workDir, 'artifact-envelope.zip');
    const artifact_envelope_sha256 = downloadArtifact(snap.artifactUrl, envelopePath);
    const envelopeDir = path.join(workDir, 'envelope');
    fs.mkdirSync(envelopeDir, { recursive: true });
    execFileSync('unzip', ['-q', envelopePath, '-d', envelopeDir]);

    const metadataPath = path.join(envelopeDir, 'chrome-extension-release.json');
    const metadataBytes = fs.readFileSync(metadataPath);
    const metadata_sha256 = hash(metadataBytes);
    const meta = JSON.parse(metadataBytes.toString('utf8'));
    assert.equal(meta.commit, CASE_TARGET, 'chrome-extension-release.json commit mismatch');
    assert.match(meta.archive, /^nession-chrome-extension-[0-9.]+\.zip$/);
    const zipPath = path.join(envelopeDir, meta.archive);
    const zipBytes = fs.readFileSync(zipPath);
    const extension_zip_sha256 = hash(zipBytes);
    assert.equal(extension_zip_sha256, meta.sha256, 'extension ZIP digest mismatch');
    assert.equal(zipBytes.length, meta.size, 'extension ZIP size mismatch');

    const extractedDist = path.join(workDir, 'ext-dist');
    fs.mkdirSync(extractedDist, { recursive: true });
    execFileSync('unzip', ['-q', zipPath, '-d', extractedDist]);
    assert.ok(fs.existsSync(path.join(extractedDist, 'manifest.json')), 'manifest.json missing at ZIP root');

    let releaseBundles = null;
    let upgradeInfo = null;
    if (binding.operation === CHROME_INSTALL_STAGING_ASSERTION) {
      const parts = String(meta.extension_version).split('.').map(Number);
      assert.equal(parts.length, 3, 'expected semver extension_version');
      const upgradeVersion = `${parts[0]}.${parts[1]}.${parts[2] + 1}`;
      const upgradeDir = path.join(workDir, 'upgrade-bundle');
      fs.mkdirSync(upgradeDir, { recursive: true });
      const upgradeJson = execFileSync('python3', ['-c', `
import hashlib, json, sys, zipfile
from pathlib import Path
src_dir, out_dir, archive_name, up_ver, meta_raw = sys.argv[1:]
src = Path(src_dir)
out = Path(out_dir)
meta = json.loads(meta_raw)
files = {}
for p in sorted(src.iterdir()):
    if p.is_file():
        b = p.read_bytes()
        if p.name == "manifest.json":
            m = json.loads(b.decode("utf-8"))
            m["version"] = up_ver
            b = (json.dumps(m, indent=2) + chr(10)).encode("utf-8")
        files[p.name] = b
zip_path = out / archive_name
with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_STORED) as zf:
    for name in sorted(files):
        zi = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
        zi.compress_type = zipfile.ZIP_STORED
        zi.external_attr = 0o644 << 16
        zf.writestr(zi, files[name])
zbytes = zip_path.read_bytes()
zsha = hashlib.sha256(zbytes).hexdigest()
up_meta = dict(meta)
up_meta["extension_version"] = up_ver
up_meta["size"] = len(zbytes)
up_meta["sha256"] = zsha
mbytes = (json.dumps(up_meta, indent=2, sort_keys=False) + chr(10)).encode("utf-8")
(out / "chrome-extension-release.json").write_bytes(mbytes)
print(json.dumps({"metadata_sha256": hashlib.sha256(mbytes).hexdigest(), "zip_sha256": zsha, "version": up_ver}))
`, extractedDist, upgradeDir, meta.archive, upgradeVersion, JSON.stringify(meta)], { encoding: 'utf8' }).trim();
      upgradeInfo = JSON.parse(upgradeJson);
      releaseBundles = {
        initialDir: envelopeDir,
        initialMetaSha: metadata_sha256,
        upgradeDir,
        upgradeMetaSha: upgradeInfo.metadata_sha256,
      };
    }

    const binDir = path.join(workDir, 'bin');
    extractAgentBinaries(agent.digest, binDir);
    const fixtureOutput = runSandboxedChromeFixture(TRUSTED_ROOT, workDir, binDir, extractedDist, releaseBundles);

    const parseJsonLine = (predicate) => {
      for (const rawLine of fixtureOutput.split(/\r?\n/)) {
        const line = rawLine.replace(/^#\s*/, '').trim();
        if (!line.startsWith('{') || !line.endsWith('}')) continue;
        try {
          const parsed = JSON.parse(line);
          if (predicate(parsed)) return parsed;
        } catch {}
      }
      return null;
    };

    const finished_at = new Date().toISOString();
    const baseEvidence = {
      deployment_record: entry.path,
      agent_image_digest: agent.digest,
      agent_workload_uid: agent.uid,
      snapshot_run_id: snap.snapshotRunId,
      artifact_id: snap.artifactId,
      artifact_url: snap.artifactUrl,
      artifact_envelope_sha256,
      metadata_sha256,
      extension_zip_sha256,
      extension_id: meta.extension_id,
      extension_version: meta.extension_version,
      paired_profiles: 2,
      consent_verified: true,
      read_verified: true,
      revocation_verified: true,
      fixture_passed: true,
    };
    let evidence = baseEvidence;
    let verifierSummary = 'Verified release ZIP digest, unpacked Chrome load, pairing, consent, read and revocation against attested staging Agent';
    if (binding.operation === CHROME_INSTALL_STAGING_ASSERTION) {
      const statusOut = parseJsonLine(x => x && typeof x.agent_version === 'string' && x.paired_after_rollback === true);
      assert.ok(statusOut, 'missing install/upgrade/rollback status JSON from browser.test.mjs');
      assert.equal(statusOut.registered_extension_id, meta.extension_id);
      assert.equal(statusOut.read_after_reload, true);
      evidence = {
        ...baseEvidence,
        operation: CHROME_INSTALL_STAGING_ASSERTION,
        upgrade_metadata_sha256: upgradeInfo.metadata_sha256,
        upgrade_extension_zip_sha256: upgradeInfo.zip_sha256,
        upgrade_extension_version: upgradeInfo.version,
        agent_version: statusOut.agent_version,
        connected_profiles: statusOut.connected_profiles,
        upgrade_reload_verified: true,
        rollback_reload_verified: true,
        host_status_verified: true,
      };
      verifierSummary = 'Verified release bundle install, upgrade/reload, rollback, pairing, share/read and host status against attested staging Agent';
    } else if (binding.operation === CHROME_SNAPSHOT_STAGING_ASSERTION) {
      const snapOut = parseJsonLine(x => x && x.chrome_snapshot_evidence && typeof x.chrome_snapshot_evidence === 'object');
      assert.ok(snapOut?.chrome_snapshot_evidence, 'missing chrome_snapshot_evidence JSON from browser.test.mjs');
      evidence = {
        ...baseEvidence,
        operation: CHROME_SNAPSHOT_STAGING_ASSERTION,
        ...snapOut.chrome_snapshot_evidence,
      };
      verifierSummary = 'Verified bounded Chrome MCP snapshot on representative SPA and list fixtures against attested staging Agent with no private user data';
    }
    const run_id = Number(GITHUB_RUN_ID);
    const run_attempt = Number(GITHUB_RUN_ATTEMPT);
    const identity = {
      schema_version: 1, run_id, run_attempt, target_sha: CASE_TARGET,
      issue: binding.issue, criterion: binding.criterion,
      contract_sha256: binding.contract_sha256, case_tree_sha: binding.case_tree_sha,
    };
    const item = {
      ...identity,
      kind: 'acceptance_case_result',
      criterion_text: binding.criterion_text,
      case_revision: CASE_TARGET,
      execution_id: hash(JSON.stringify(identity)),
      stage: 'post-merge',
      runtime_profile: CHROME_STAGING_PROFILE,
      result_policy: 'all-pass',
      result: 'Pass',
      infrastructure_status: 'ready',
      infrastructure_error: null,
      started_at,
      finished_at,
      duration_ms: Date.parse(finished_at) - Date.parse(started_at),
      deployment: {
        environment_id: deployment.environment_id,
        deployed_source_sha: CASE_TARGET,
        attestation_execution_id: deployment.attestation_execution_id,
        identity_schema: deployment.identity_schema,
        gitops_revision: deployment.gitops_revision,
        roles: deployment.roles,
        image_digests: deployment.image_digests,
      },
      chrome_staging_evidence: evidence,
      verifiers: [{
        type: 'protocol',
        entry: 'assertion.json',
        result: 'Pass',
        summary: verifierSummary,
        evidence: [{type: 'digest', value: hash(JSON.stringify(evidence))}],
      }],
    };
    verifyChromeStagingObservation(item, entry, binding.operation);
    fs.writeFileSync(output, JSON.stringify(item) + '\n', { flag: 'wx' });
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch(error => {
  console.error('Chrome Staging Case failed:', error.message);
  if (error.stderr) console.error(String(error.stderr).slice(-3000));
  if (error.stdout) console.error(String(error.stdout).slice(-3000));
  process.exitCode = 1;
});
