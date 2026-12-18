// Interpret a protected Gate log only with its independently fetched run/job.
// The caller still establishes protected-main ancestry before accepting it.
import { contract } from './admission.mjs';

const sha = /^[a-f0-9]{40}$/;
const digest = /^[a-f0-9]{64}$/;
const positive = value => Number.isSafeInteger(value) && value > 0;
const step = 'Execute Gate ' + contract.gate;

function validProfile(profile) {
  return profile && ['browser_pid','browser_start','renderer_pid','renderer_start',
    'native_host_pid','native_host_start'].every(key => positive(profile[key])) &&
    positive(profile.browser_pid_depth) && positive(profile.renderer_pid_depth) &&
    profile.renderer_pid_depth > profile.browser_pid_depth &&
    Number.isSafeInteger(profile.browser_filters) && profile.browser_filters >= 0 &&
    positive(profile.renderer_filters) && profile.renderer_filters > profile.browser_filters &&
    profile.seccomp === 2 && profile.no_new_privs === 1 &&
    profile.browser_cap_eff === 0 && profile.renderer_cap_eff === 0 &&
    profile.native_host_cap_eff === 0 && profile.browser_no_new_privs === 1 &&
    profile.native_host_no_new_privs === 1;
}

export function validExtensionReceipt(receipt, candidate) {
  const observation = receipt?.observation;
  if (!receipt || candidate !== contract.candidate_sha || receipt.candidate !== candidate ||
      !sha.test(receipt.policy || '') || !positive(receipt.run) || receipt.attempt !== 1 ||
      !positive(receipt.job_id) || receipt.step !== step || receipt.os !== 'linux' ||
      receipt.arch !== 'x86_64' || !/^[a-z0-9._+-]{1,128}$/i.test(receipt.kernel || '') ||
      receipt.browser_sha256 !== contract.browser_sha256 || !digest.test(receipt.log_sha256 || '') ||
      !digest.test(receipt.plan_digest || '') || !digest.test(receipt.uid_log_sha256 || '') || receipt.extension_fixture_executed !== 1 ||
      receipt.uid_fixture_executed !== 1 || receipt.teardown !== true ||
      !positive(observation?.agent_pid) || !positive(observation?.agent_start) ||
      !positive(observation?.fixture_uid) || observation.agent_cap_eff !== 0 ||
      observation.agent_no_new_privs !== 1 ||
      !Array.isArray(observation?.profiles) || observation.profiles.length !== 2 ||
      !observation.profiles.every(validProfile)) return false;
  const pids = [observation.agent_pid, ...observation.profiles.flatMap(profile =>
    [profile.browser_pid, profile.renderer_pid, profile.native_host_pid])];
  return new Set(pids).size === pids.length;
}

export function parseExtensionReceipt(log, run, job, candidate, planDigest) {
  if (!digest.test(planDigest || '') || candidate !== contract.candidate_sha || run.repository?.full_name !== contract.repository ||
      run.head_repository?.full_name !== contract.repository || run.path !== '.github/workflows/' + contract.workflow ||
      run.event !== 'workflow_dispatch' || run.head_branch !== 'main' || run.run_attempt !== 1 ||
      run.actor?.login !== contract.owner || run.triggering_actor?.login !== contract.owner ||
      run.display_title !== 'Chrome Linux extension ' + candidate ||
      run.status !== 'completed' || run.conclusion !== 'success' ||
      job.run_id !== run.id || job.run_attempt !== run.run_attempt || job.head_sha !== run.head_sha ||
      job.name !== 'Gate ' + contract.gate + ' [' + planDigest + ']' ||
      job.status !== 'completed' || job.conclusion !== 'success' ||
      job.steps?.filter(item => item.name === step && item.status === 'completed' &&
        item.conclusion === 'success').length !== 1) return null;
  const markers = String(log).split(/\r?\n/).flatMap(line => {
    const match = /^(?:\d{4}-\d{2}-\d{2}T\S+ )?NESSION_CHROME_EXTENSION_V1 (\{.{1,8192}\})$/.exec(line);
    return match ? [match[1]] : [];
  });
  if (markers.length !== 1) return null;
  let marker;
  try { marker = JSON.parse(markers[0]); } catch { return null; }
  if (marker.run !== run.id || marker.attempt !== run.run_attempt || marker.policy !== run.head_sha ||
      marker.plan_digest !== planDigest) return null;
  const receipt = {...marker, job_id:job.id, step};
  return validExtensionReceipt(receipt, candidate) ? receipt : null;
}
