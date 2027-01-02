// Authenticated GitHub source, job and step observations for atomic Quality attempts.
import assert from 'node:assert/strict';
import {digest} from '../../gates/lib/impact.mjs';
import {producerFiles,workflow} from '../ci/quality-impact.mjs';
import {HISTORICAL_QUALITY_PR_SOURCES} from './bindings.mjs';
import {readAttemptJobs} from './reader.mjs';
import {approveAutomaticallyQualifiedWorkflow} from './quality-preflight.mjs';
import {readQualityArtifact} from './quality-artifact.mjs';
import {resolvePlanArtifact,verifyJobArtifact} from '../ci/quality-impact-receipts.mjs';
export {verifyJobArtifact};
import {verifyCompletedAttempt} from '../ci/quality-atomic-receipts.mjs';

const sha = /^[a-f0-9]{40}$/;
const SHA_CASE_INSENSITIVE = /^[0-9a-f]{40}$/i;
const positive = value => Number.isSafeInteger(value) && value > 0;
const gateId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

// A same-PR force-push lineage is a contiguous chain of GitHub's own
// HeadRefForcePushedEvent nodes: the first event replaced `before`, every
// event's `after` becomes the next replaced head, and the last `after` is the
// final head. Unrelated earlier events are ignored; a gap, reversal or
// malformed event never bridges the chain. This binds a head state to the PR
// timeline, never content or Quality.
export function forcePushEventChainBinds(nodes, before, after) {
  if (!SHA_CASE_INSENSITIVE.test(String(before || '')) || !SHA_CASE_INSENSITIVE.test(String(after || '')) ||
      before === after || !Array.isArray(nodes) || nodes.length === 0 ||
      nodes.length > 100) return false;
  const steps = [];
  for (const node of nodes) {
    if (node?.__typename !== 'HeadRefForcePushedEvent' ||
        !SHA_CASE_INSENSITIVE.test(String(node?.beforeCommit?.oid || '')) ||
        !SHA_CASE_INSENSITIVE.test(String(node?.afterCommit?.oid || ''))) return false;
    steps.push({ before: node.beforeCommit.oid, after: node.afterCommit.oid });
  }
  for (let start = 0; start < steps.length; start++) {
    if (steps[start].before !== before) continue;
    let head = before;
    for (let index = start; index < steps.length; index++) {
      if (steps[index].before !== head) break;
      head = steps[index].after;
      if (head === after) return true;
    }
  }
  return false;
}

// Return the PR's final force-push head when a contiguous chain of
// HeadRefForcePushedEvent nodes runs from `before` all the way to the last
// recorded force-push event (no later unrelated force-push). Callers may then
// prove that trailing normal commits strictly descend from that terminal head.
export function forcePushChainTerminalAfter(nodes, before) {
  if (!SHA_CASE_INSENSITIVE.test(String(before || '')) ||
      !Array.isArray(nodes) || nodes.length === 0 || nodes.length > 100) return null;
  const steps = [];
  for (const node of nodes) {
    if (node?.__typename !== 'HeadRefForcePushedEvent' ||
        !SHA_CASE_INSENSITIVE.test(String(node?.beforeCommit?.oid || '')) ||
        !SHA_CASE_INSENSITIVE.test(String(node?.afterCommit?.oid || ''))) return null;
    steps.push({ before: node.beforeCommit.oid, after: node.afterCommit.oid });
  }
  for (let start = 0; start < steps.length; start++) {
    if (steps[start].before !== before) continue;
    let head = before;
    let index = start;
    while (index < steps.length && steps[index].before === head) {
      head = steps[index].after;
      index += 1;
    }
    if (index === steps.length && head !== before) return head;
  }
  return null;
}

export function only(items, label) {
  assert.equal(items.length, 1, 'missing or duplicate ' + label);
  return items[0];
}

export function completedStep(job, name) {
  const step = only(job.steps.filter(s => s.name === name), name);
  assert.equal(step.status, 'completed', 'unfinished step ' + name);
  assert.equal(step.conclusion, 'success', 'unsuccessful step ' + name);
  return step;
}

export function successfulJob(job, run) {
  assert.ok(positive(job.id), 'invalid GitHub job ID');
  assert.equal(job.run_id, run.id, 'foreign run for ' + job.name);
  assert.equal(job.run_attempt, run.run_attempt, 'foreign attempt for ' + job.name);
  assert.equal(job.head_sha, run.head_sha, 'foreign source for ' + job.name);
  assert.equal(job.status, 'completed', 'unfinished job ' + job.name);
  assert.equal(job.conclusion, 'success', 'unsuccessful job ' + job.name);
  assert.ok(Array.isArray(job.steps), 'missing steps for ' + job.name);
}

export function duration(start, end) {
  const seconds = (Date.parse(end) - Date.parse(start)) / 1000;
  assert.ok(Number.isFinite(seconds) && seconds >= 0, 'invalid GitHub execution timestamps');
  return seconds;
}

export function executedSteps(job,run,kind) {
  successfulJob(job,run);
  const group = kind === 'group';
  completedStep(job,group ? 'Prepare isolated Linux Gate environment' : 'Verify required execution capabilities');
  const gates = [];
  for (const step of job.steps) {
    if (!step.name.startsWith('Execute Gate ') || step.conclusion === 'skipped') continue;
    const id = step.name.slice('Execute Gate '.length);
    assert.ok(gateId.test(id), 'invalid Gate step '+step.name);
    assert.equal(step.status,'completed', 'unfinished Gate '+id);
    assert.equal(step.conclusion,'success', 'unsuccessful Gate '+id);
    gates.push({id,jobId:job.id,step:step.number,durationSeconds:duration(step.started_at,step.completed_at)});
  }
  return gates;
}

// The Evidence readers inject either a synchronous gh client or an async API
// reader. Both must validate the same repository objects before interpreting
// an in-run verifier result supplied by the workflow.
const then = (value, use) => typeof value?.then === 'function' ? value.then(use) : use(value);
function all(values, use) {
  return values.some(value => typeof value?.then === 'function') ? Promise.all(values).then(use) : use(values);
}

export function qualityProducerObjectLookup(read) {
  const trees = new Map();
  function lookup(revision, parts) {
    if (!trees.has(revision)) trees.set(revision,read('git/trees/'+revision));
    return then(trees.get(revision), tree => {
      assert.equal(tree.truncated,false,'incomplete producer tree');
      const [name,...remaining] = parts;
      const entry = only(tree.tree.filter(item => item.path === name),name);
      assert.match(entry.sha,sha);
      if (remaining.length) {
        assert.equal(entry.type,'tree','special producer directory '+name);
        return lookup(entry.sha,remaining);
      }
      assert.equal(entry.type,'blob');
      assert.ok(['100644','100755'].includes(entry.mode),'special producer file '+name);
      return entry.mode + ' ' + entry.sha;
    });
  }
  return lookup;
}

export function hasExactMergeBase(read, base, head) {
  for (const revision of [base,head]) assert.match(revision,sha);
  // GitHub includes file patches only on the first compare page.
  return then(read('compare/'+base+'...'+head+'?per_page=1&page=2'), comparison =>
    comparison.merge_base_commit?.sha===base);
}

export function hasStrictDescendant(read, base, head) {
  for (const revision of [base,head]) assert.match(revision,sha);
  if (base===head) return false;
  return then(read('compare/'+base+'...'+head+'?per_page=1&page=2'), comparison =>
    comparison?.status==='ahead' &&
    comparison?.base_commit?.sha===base &&
    comparison?.merge_base_commit?.sha===base &&
    comparison?.behind_by===0 &&
    Number.isSafeInteger(comparison?.ahead_by) && comparison.ahead_by>0);
}

// Compare the regular blob AND Git mode. The Contents API dereferences some
// symlinks. Walk only the specific directories needed by the producer files.
export function authenticatePolicy(expected, workflowShas, read, approveWorkflow) {
  const {repo, head, policySha} = expected;
  assert.match(repo, /^[A-Za-z0-9-]+\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/);
  const sources = Array.isArray(workflowShas) ? workflowShas : [workflowShas];
  assert.ok(sources.length);
  for (const revision of [head,policySha,...sources]) assert.match(revision,sha);
  const lookup = qualityProducerObjectLookup(resource=>read(repo,resource));
  return then(read(repo,'compare/'+policySha+'...main?per_page=1'), comparison => {
    assert.equal(comparison.merge_base_commit?.sha,policySha,'unprotected policy revision');
    const checks = producerFiles.flatMap(file => {
      const parts = file.split('/');
      return (file === workflow ? sources : [head]).map(source =>
        all([lookup(policySha,parts),lookup(source,parts)], ([approved,actual]) => {
          if (actual===approved) return;
          const requireReview = () => {
            if ((file===workflow || file==='gates/run') && approveWorkflow) {
              return then(approveWorkflow({file,head,policySha,approved,actual,source}), allowed => {
                assert.equal(allowed,true,'unreviewed Quality producer '+file);
              });
            }
            assert.equal(actual,approved,'unreviewed Quality producer '+file);
          };
          // GitHub's PR mapping supplies [head, base]. An ancestor base has
          // no independent changes to the merge tree, so its historical YAML
          // cannot be the producer when head has the protected object.
          if (file!==workflow || sources.length!==2 || sources[0]!==head || source!==sources[1] || source===head) {
            return requireReview();
          }
          return then(lookup(head,parts), candidate => {
            if (candidate!==approved) return requireReview();
            return then(hasExactMergeBase(resource=>read(repo,resource),source,head), exact => {
              if (!exact) return requireReview();
            });
          });
        }));
    });
    return all(checks, () => policySha);
  });
}

export function workflowSources(run) {
  assert.match(run.head_sha,sha);
  if (run.event === 'push') {
    assert.equal(run.head_branch,'main','unexpected push source');
    return [run.head_sha];
  }
  assert.equal(run.event,'pull_request');
  // The PR workflow can come from the synthetic merge. Compare both sides
  // named by GitHub with the same protected workflow blob.
  const pr = only((run.pull_requests ?? []).filter(pr => pr.head?.sha === run.head_sha),'PR source mapping');
  assert.match(pr.base.sha,sha);
  return [run.head_sha,pr.base.sha];
}

function readHistoricalPrSources(run, identity, get, reviewed, recoverHistorical, alwaysRecover = false) {
  const repo = run.repository.full_name;
  const source = only(reviewed.filter(entry=>entry.repo===repo && entry.runId===run.id &&
    entry.attempt===run.run_attempt && entry.head===run.head_sha),'reviewed historical Quality source');
  assert.equal(identity.policySha,source.policySha,'historical Quality policy pin differs');
  assert.equal(identity.digest,source.digest,'historical Quality plan digest differs');
  assert.equal(run.head_repository?.full_name,repo,'foreign historical Quality run');
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.ok(positive(source.prNumber));
  assert.ok(['main','staging'].includes(source.target));
  assert.match(source.base,sha);

  return then(get('pulls/'+source.prNumber), pr=>{
    assert.equal(pr.number,source.prNumber);
    assert.equal(pr.head?.repo?.full_name,repo);
    assert.equal(pr.base?.repo?.full_name,repo);
    assert.equal(pr.head.ref,run.head_branch,'historical PR branch differs');
    assert.equal(pr.base.ref,source.target,'historical PR target differs');
    const started = Date.parse(run.created_at);
    assert.ok(Date.parse(pr.created_at)<=started && started<=Date.parse(pr.merged_at),
      'historical Quality run is outside the PR lifetime');
    for (const revision of [pr.head.sha,pr.base.sha,pr.merge_commit_sha]) assert.match(revision,sha);
    // GitHub can retain the reviewed PR base after the protected target advances.
    const mergeParent = source.mergeParent ?? pr.base.sha;
    assert.match(mergeParent,sha);
    const ancestor = (base,head)=>base===head || hasExactMergeBase(get,base,head);
    return all([
      get('git/commits/'+pr.merge_commit_sha),
      get('git/commits/'+pr.head.sha),
      get('commits/'+source.head+'/pulls?per_page=100'),
      get('branches/'+source.target),
      ancestor(source.head,pr.head.sha),
      ancestor(source.base,pr.base.sha),
      ancestor(pr.base.sha,mergeParent),
    ], ([merge,headCommit,associated,branch,headOnPr,baseOnTarget,baseOnMerge])=>{
      assert.equal(merge.sha,pr.merge_commit_sha);
      assert.equal(headCommit.sha,pr.head.sha);
      assert.match(headCommit.tree.sha,sha);
      const parents=merge.parents.map(parent=>parent.sha);
      const merged=parents.length===2 && parents[0]===mergeParent && parents[1]===pr.head.sha;
      // A post-cutover ordinary PR squashes into one commit on the protected
      // base. When merged directly onto mergeParent, require exact tree
      // identity with headCommit. Under Loose branch protection (#5573, #5599),
      // unrelated commits may advance the protected base before squash merge:
      // allow a single-parent squash only when source.mergeParent is not pinned
      // and mergeParent is a verified Git ancestor of parents[0] (forming
      // pr.base <= parents[0] < merge.sha <= protected target), while preserving
      // exact PR HEAD, trusted CI, PR association, and protected-target proofs.
      const exactSquashed=parents.length===1 && parents[0]===mergeParent;
      const looseCandidate=!source.mergeParent && parents.length===1 &&
        parents[0]!==mergeParent && sha.test(parents[0]) && parents[0]!==merge.sha;
      const safeAncestor=(base,head)=>{
        try {
          const result=ancestor(base,head);
          return typeof result?.then==='function' ? result.catch(()=>false) : Boolean(result);
        } catch {
          return false;
        }
      };
      const parentCheck=(merged||exactSquashed) ? true
        : looseCandidate ? safeAncestor(mergeParent,parents[0])
        : false;
      return then(parentCheck, parentValid=>{
        assert.ok(parentValid,'historical PR merge parents differ');
        if (exactSquashed) assert.equal(merge.tree.sha,headCommit.tree.sha,
          'historical PR merge tree differs');
        assert.ok(Array.isArray(associated) && associated.length<100 && associated.some(p=>
          p.number===pr.number && p.merged_at===pr.merged_at && p.merge_commit_sha===merge.sha &&
          p.head?.sha===pr.head.sha && p.base?.sha===pr.base.sha && p.base.ref===source.target &&
          p.head.repo?.full_name===repo && p.base.repo?.full_name===repo),
        'missing verified historical PR association');
        assert.ok(headOnPr,'historical Quality head is outside the merged PR');
        assert.ok(baseOnTarget,'historical event base is outside the merged target');
        assert.ok(baseOnMerge,'historical PR base lineage differs from the protected merge parent');
        assert.equal(branch.name,source.target);
        assert.equal(branch.protected,true,'historical PR target is unprotected');
        return then(ancestor(merge.sha,branch.commit.sha), onProtected=>{
          assert.ok(onProtected,'historical PR merge is outside the protected target');
          return recoverHistorical && (alwaysRecover || source.preflightRun) ?
            recoverHistorical(pr,source) : [source.head,source.base];
        });
      });
    });
  });
}

const verifiedJobLists = new WeakMap();
const verifiedQualityPlans = new WeakMap();

function recordVerifiedPlan(jobs, run, identity, report) {
  verifiedQualityPlans.set(jobs, {
    repo: run.repository?.full_name,
    runId: run.id,
    attempt: run.run_attempt,
    head: run.head_sha,
    base: report.base,
    policySha: identity.policySha,
    digest: identity.digest,
    flags: report.flags && typeof report.flags === 'object' ? { ...report.flags } : {},
    selectedIds: Array.isArray(report.selectedIds) ? [...report.selectedIds] : [],
  });
}
// GitHub clears a run's live pull_requests association after the PR head
// advances or merges, while the merged PR stays associated with the run's
// exact commit. Derive the reviewed historical locator from that immutable
// association and the run's own sealed plan artifact instead of requiring a
// per-occurrence data row. Reviewed rows still take precedence; zero or
// multiple candidate PRs fail closed.
function associatedMergedPulls(run, read, exact) {
  const repo = run.repository.full_name, head = run.head_sha;
  return then(read('commits/'+head+'/pulls?per_page=100'), associated => {
    assert.ok(Array.isArray(associated) && associated.length<100,'incomplete merged PR associations');
    return associated.filter(pr=>pr?.state==='closed' && pr.merged_at &&
      pr.head?.repo?.full_name===repo && pr.base?.repo?.full_name===repo &&
      pr.head?.ref===run.head_branch && ['main','staging'].includes(pr.base?.ref) &&
      (!exact || pr.head?.sha===head));
  });
}

async function readPriorAttemptScope(run, planAttempt, read) {
  if (String(planAttempt) === String(run.run_attempt)) return undefined;
  const {jobs} = await readAttemptJobs(read,
    'actions/runs/' + run.id + '/attempts/' + planAttempt + '/jobs?per_page=100');
  return only(jobs.filter(job => job.name === 'scope'), 'prior-attempt scope job');
}

// A pull_request Quality plan seals the event base in the authenticated
// attempt artifact. The live PR object can expose only a later base after the
// target branch advanced, so recover the exact event base from the seal.
async function readSealedPlanBase(run, identity, read, readArtifact) {
  const artifacts = await read('actions/runs/'+run.id+'/artifacts?per_page=100');
  const {artifact, planAttempt} = resolvePlanArtifact(artifacts, identity.scope, run, run.head_sha);
  const report = await readArtifact(artifact,'quality-impact.json');
  assert.equal(report.reportDigest,identity.digest,'historical Quality plan digest differs');
  const {reportDigest,...payload} = report;
  assert.equal(digest(payload),reportDigest,'corrupt historical Quality plan');
  assert.equal(report.repo,run.repository.full_name,'historical Quality plan repository differs');
  assert.equal(report.event,run.event,'historical Quality plan event differs');
  assert.equal(String(report.runId),String(run.id),'historical Quality plan run differs');
  assert.equal(String(report.attempt),planAttempt,'historical Quality plan attempt differs');
  assert.equal(report.head,run.head_sha,'historical Quality plan head differs');
  assert.equal(report.policySha,identity.policySha,'historical Quality policy pin differs');
  assert.match(report.base,sha);
  return report.base;
}

// Derive the historical locator for an intermediate accepted head. The
// derived source is not trusted by itself: readHistoricalPrSources re-reads
// the merged PR and every lineage fact, then the caller's full attempt
// verifier authenticates the plan, policy, artifact and jobs.
async function readDerivedHistoricalPrSources(run, identity, read, readArtifact, recoverHistorical) {
  assert.equal(run.event,'pull_request');
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(run.head_repository?.full_name,run.repository.full_name);
  const match = only(await associatedMergedPulls(run,read,false),'exact merged PR association');
  assert.ok(positive(match.number));
  const base = await readSealedPlanBase(run,identity,read,readArtifact);
  const source = {repo:run.repository.full_name, target:match.base.ref, prNumber:match.number,
    runId:run.id, attempt:run.run_attempt, head:run.head_sha, base,
    policySha:identity.policySha, digest:identity.digest};
  return readHistoricalPrSources(run,identity,read,[source],recoverHistorical,true);
}

// GitHub may move an open PR's live pull_requests mapping (head/current base)
// after the head advances, while the old run keeps its immutable head_sha and
// sealed event base. Recover only the same PR's exact accepted attempt; fail
// closed on any foreign, ambiguous or non-ancestor lineage.
function mappedRepositoryMatches(repo, value) {
  if (!value || typeof value !== 'object') return false;
  if (value.full_name !== undefined) return value.full_name === repo;
  return value.url === 'https://api.github.com/repos/' + repo;
}

function verifyMovedPrQualityAttempt(run, jobs, identity, pr, mapping, read, readArtifact) {
  const repo = run.repository?.full_name;
  assert.equal(run.event, 'pull_request', 'moved Quality recovery requires pull_request');
  assert.equal(run.status, 'completed', 'moved Quality run is unfinished');
  assert.equal(run.conclusion, 'success', 'moved Quality run did not succeed');
  assert.equal(run.path, workflow, 'moved Quality run workflow differs');
  assert.equal(run.head_repository?.full_name, repo, 'foreign moved Quality run');
  assert.match(run.head_sha, sha);
  assert.equal(pr.number, mapping.number, 'moved PR source mapping PR differs');
  assert.equal(pr.head?.repo?.full_name, repo, 'foreign moved PR head repository');
  assert.equal(pr.base?.repo?.full_name, repo, 'foreign moved PR base repository');
  assert.ok(['main', 'staging'].includes(pr.base?.ref), 'moved PR target is unsupported');
  assert.equal(pr.base.ref, mapping.base.ref, 'moved PR target differs');
  assert.equal(pr.head?.ref, run.head_branch, 'moved PR head branch differs');
  assert.equal(pr.head?.ref, mapping.head?.ref, 'moved PR source mapping head ref differs');
  assert.equal(pr.head?.sha, mapping.head?.sha, 'moved PR source mapping head differs');
  assert.match(pr.head?.sha, sha);
  assert.notEqual(pr.head.sha, run.head_sha, 'moved PR source mapping still equals run head');
  assert.ok(pr.state === 'open' || (pr.state === 'closed' && Boolean(pr.merged_at)),
    'closed-unmerged PR cannot recover moved Quality mapping');
  const created = Date.parse(run.created_at);
  assert.ok(Number.isFinite(created), 'moved Quality run lacks creation time');
  assert.ok(Date.parse(pr.created_at) <= created, 'moved Quality run is before the PR');
  if (pr.merged_at) {
    assert.ok(Number.isFinite(Date.parse(pr.merged_at)) && created <= Date.parse(pr.merged_at),
      'moved Quality run is after the PR merge');
  }
  return then(read('commits/' + run.head_sha + '/pulls?per_page=100'), associated => {
    assert.ok(Array.isArray(associated) && associated.length < 100, 'incomplete moved PR associations');
    assert.ok(associated.some(item =>
      item.number === pr.number && item.state === pr.state && item.merged_at === pr.merged_at &&
      item.head?.sha === pr.head.sha && item.head?.ref === pr.head.ref &&
      item.head?.repo?.full_name === repo && item.base?.ref === pr.base.ref &&
      item.base?.repo?.full_name === repo), 'missing verified moved PR association');
    return all([
      hasExactMergeBase(read, run.head_sha, pr.head.sha),
      read('actions/runs/' + run.id + '/artifacts?per_page=100'),
    ], ([headOnPr, artifacts]) => {
      assert.ok(headOnPr, 'moved Quality head is outside the PR');
      const artifact = verifyJobArtifact(artifacts, 'quality-impact-' + run.id + '-' + run.run_attempt,
        identity.scope, run, {head: run.head_sha});
      return then(readArtifact(artifact, 'quality-impact.json'), report => {
        assert.equal(report.reportDigest, identity.digest, 'moved Quality plan digest differs');
        assert.match(report.base, sha, 'moved Quality plan base differs');
        const expected = {repo, event: run.event, head: run.head_sha, base: report.base,
          policySha: identity.policySha, runId: String(run.id), attempt: String(run.run_attempt),
          reportDigest: identity.digest};
        verifyCompletedAttempt({report, expected, run, jobs, artifacts});
        recordVerifiedPlan(jobs, run, identity, report);
        return then(report.base === pr.base.sha || hasExactMergeBase(read, report.base, pr.base.sha),
          baseOnPr => {
            assert.ok(baseOnPr, 'moved Quality event base is outside the PR base');
            return [run.head_sha, report.base];
          });
      });
    });
  });
}

function readMovedPrSources(run, identity, jobs, read, readArtifact) {
  assert.equal(run.event, 'pull_request', 'moved PR source mapping requires pull_request');
  const repo = run.repository?.full_name;
  assert.match(repo, /^[A-Za-z0-9-]+\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/,
    'moved PR source mapping repository differs');
  assert.ok(Array.isArray(run.pull_requests) && run.pull_requests.length > 0,
    'moved PR source mapping unavailable');
  const mapping = only(run.pull_requests, 'moved PR source mapping');
  assert.ok(positive(mapping?.number), 'moved PR source mapping lacks PR number');
  assert.ok(['main', 'staging'].includes(mapping?.base?.ref), 'moved PR source mapping target differs');
  assert.ok(mappedRepositoryMatches(repo, mapping?.head?.repo),
    'moved PR source mapping head repository differs');
  assert.ok(mappedRepositoryMatches(repo, mapping?.base?.repo),
    'moved PR source mapping base repository differs');
  assert.equal(mapping?.head?.ref, run.head_branch, 'moved PR source mapping head branch differs');
  assert.match(mapping?.head?.sha, sha, 'moved PR source mapping head differs');
  assert.match(mapping?.base?.sha, sha, 'moved PR source mapping base differs');
  return then(read('pulls/' + mapping.number), pr =>
    verifyMovedPrQualityAttempt(run, jobs, identity, pr, mapping, read, readArtifact));
}

function scopeIdentity(jobs) {
  const scope = jobs.find(job => job.name === 'scope');
  const sealed = scope?.steps?.filter(s => s.name.startsWith('Preserve exact-source Quality plan [')) ?? [];
  if (!sealed.length && !jobs.some(j => j.name.startsWith('Gate ') || j.steps?.some(s =>
      s.name === 'Authenticate planned Gate jobs' && s.conclusion !== 'skipped'))) return null;
  const seal = only(sealed,'authenticated plan step');
  const sealedDigest = /^Preserve exact-source Quality plan \[([a-f0-9]{64})\]$/.exec(seal.name);
  const pin = only(scope.steps.filter(s=>s.name.startsWith('Bind protected Quality policy [')),'protected pin step');
  const policy = /^Bind protected Quality policy \[([a-f0-9]{40})\]$/.exec(pin.name);
  assert.ok(sealedDigest && policy,'invalid scope identity');
  completedStep(scope,pin.name);
  completedStep(scope,seal.name);
  return {scope,digest:sealedDigest[1],policySha:policy[1]};
}

// A source can remove every atomic job name. Ask the authenticated protected
// event base which contract applies before interpreting markerless v1 jobs.
// Historical runs sometimes lack the PR mapping. In that case use the latest
// actual protected Main push run recorded before this run, not commit dates.
function requireLegacyPolicy(request,run) {
  const repo = run.repository?.full_name;
  assert.match(repo,/^[A-Za-z0-9-]+\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/);
  assert.equal(run.path,workflow);
  const get = resource => request('/repos/'+repo+'/'+resource);
  const mapping = (run.pull_requests ?? []).filter(pr => pr.head?.sha === run.head_sha && pr.base?.ref === 'main');
  function inspect(revision,parts) {
    assert.match(revision,sha);
    return then(get('git/trees/'+revision), tree => {
      assert.equal(tree.truncated,false,'incomplete historical policy tree');
      const [name,...rest] = parts;
      const entries = tree.tree.filter(item=>item.path === name);
      if (!entries.length) return;
      const entry = only(entries,'historical policy '+name);
      assert.ok(rest.length,'active Quality policy has no authenticated atomic receipts');
      assert.equal(entry.type,'tree');
      return inspect(entry.sha,rest);
    });
  }
  let base;
  if (run.event === 'push') {
    assert.equal(run.head_branch,'main');
    base = run.head_sha;
  } else {
    assert.equal(run.event,'pull_request');
    if (mapping.length) {
      base = only(mapping,'exact main PR base').base.sha;
    } else {
      assert.ok(Number.isFinite(Date.parse(run.created_at)),'historical run lacks creation time');
      const query = new URLSearchParams({branch:'main',event:'push',created:'<='+run.created_at,per_page:'2'});
      base = then(get('actions/workflows/ci-quality.yml/runs?'+query), history => {
        const pushes = history.workflow_runs?.filter(item=>item.id < run.id && item.repository?.full_name === repo &&
          item.event === 'push' && item.head_branch === 'main' && item.path === workflow &&
          Date.parse(item.created_at) <= Date.parse(run.created_at));
        assert.ok(pushes?.length,'protected historical Quality push unavailable');
        return pushes[0].head_sha;
      });
    }
  }
  return then(base, revision => inspect(revision,['scripts','ci','quality-plan.mjs']));
}

// GitHub may clear a merged PR's Actions mapping. Recover only from its
// exact head association and a protected merge/squash of that same head.
async function readCurrentMergedPr(run,read,{identity,readArtifact}={}) {
  assert.equal(run.event,'pull_request');
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  const repo=run.repository.full_name;
  assert.equal(run.head_repository?.full_name,repo);
  const head=run.head_sha;
  assert.match(head,sha);
  const associated=await read('commits/'+head+'/pulls?per_page=100');
  assert.ok(Array.isArray(associated) && associated.length<100,'incomplete merged PR associations');
  const match=only(associated.filter(pr=>pr.state==='closed' && pr.merged_at &&
    pr.head?.sha===head && pr.head.ref===run.head_branch && pr.head.repo?.full_name===repo &&
    pr.base?.repo?.full_name===repo && ['main','staging'].includes(pr.base.ref)),'exact merged PR association');
  assert.ok(positive(match.number));
  const pr=await read('pulls/'+match.number);
  assert.equal(pr.number,match.number);
  assert.equal(pr.state,'closed');
  assert.equal(pr.merged_at,match.merged_at);
  assert.equal(pr.merge_commit_sha,match.merge_commit_sha);
  assert.equal(pr.head.repo.full_name,repo);
  assert.equal(pr.head.sha,head);
  assert.equal(pr.head.ref,run.head_branch);
  assert.equal(pr.base.repo.full_name,repo);
  assert.equal(pr.base.sha,match.base.sha);
  assert.equal(pr.base.ref,match.base.ref);
  assert.match(pr.merge_commit_sha,sha);
  const base=pr.base.sha;
  const [merge,source,branch,headIncludesBase]=await Promise.all([
    read('git/commits/'+pr.merge_commit_sha),
    read('git/commits/'+head),
    read('branches/'+pr.base.ref),
    hasExactMergeBase(read,base,head),
  ]);
  assert.equal(merge.sha,pr.merge_commit_sha);
  assert.equal(source.sha,head);
  assert.match(source.tree.sha,sha);
  const parents=merge.parents.map(parent=>parent.sha);
  const merged=headIncludesBase && parents.length===2 && parents[0]===base && parents[1]===head;
  // Post-cutover ordinary PRs squash into one commit on the protected base.
  // When merged directly onto base (and head already includes base), require
  // exact tree identity with head. Under Loose branch protection (#5573, #5599),
  // unrelated commits may advance the protected base before squash merge:
  // either (a) pr.base.sha stayed at the original event base and parents[0]
  // advanced beyond it (looseSquashed), or (b) GitHub updated pr.base.sha to
  // the advanced protected base while head remained behind it (looseAdvancedBase).
  // In case (b), recover the authenticated eventBase from this run's sealed
  // quality-impact.json artifact and prove the full ancestry chain:
  //   eventBase <= head
  //   eventBase <= pr.base.sha <= parents[0] < merge.sha <= protected target
  // while requiring parents[0] !== eventBase so an unadvanced squash still
  // enforces exact merge.tree.sha === source.tree.sha.
  const safeMergeBase=(left,right)=>{
    try { return Promise.resolve(hasExactMergeBase(read,left,right)).catch(()=>false); }
    catch { return Promise.resolve(false); }
  };
  const exactSquashed=headIncludesBase && parents.length===1 && parents[0]===base;
  const looseSquashed=headIncludesBase && parents.length===1 && parents[0]!==base && sha.test(parents[0]) &&
    parents[0]!==merge.sha && await safeMergeBase(base,parents[0]);
  let eventBase=base;
  let looseAdvancedBase=false;
  if (!merged && !exactSquashed && !looseSquashed &&
      !headIncludesBase && parents.length===1 && sha.test(parents[0]) && parents[0]!==merge.sha &&
      identity && readArtifact) {
    const sealedBase=await readSealedPlanBase(run,identity,read,readArtifact);
    if (sealedBase!==parents[0]) {
      const [headIncludesEventBase,baseIncludesEventBase,parentIncludesBase]=await Promise.all([
        safeMergeBase(sealedBase,head),
        sealedBase===base ? true : safeMergeBase(sealedBase,base),
        parents[0]===base ? true : safeMergeBase(base,parents[0]),
      ]);
      if (headIncludesEventBase && baseIncludesEventBase && parentIncludesBase) {
        eventBase=sealedBase;
        looseAdvancedBase=true;
      }
    }
  }
  assert.ok(merged||exactSquashed||looseSquashed||looseAdvancedBase,'merged Quality parents differ');
  if (merged||exactSquashed) {
    assert.equal(merge.tree.sha,source.tree.sha,'protected merge tree differs from the reviewed head');
  }
  assert.equal(branch.name,pr.base.ref);
  assert.equal(branch.protected,true,'unprotected merged Quality target');
  assert.ok((headIncludesBase||looseAdvancedBase) && await hasExactMergeBase(read,pr.merge_commit_sha,branch.commit.sha),
    'Quality source is outside protected exact merge lineage');
  const created=Date.parse(run.created_at);
  assert.ok(Date.parse(pr.created_at)<=created && created<=Date.parse(pr.merged_at),
    'Quality run is outside the merged PR lifetime');
  return eventBase===base ? pr : {...pr,base:{...pr.base,sha:eventBase}};
}

async function verifyMergedQualityAttempt(run,jobs,identity,pr,read,readArtifact) {
  const repo=run.repository.full_name;
  const artifacts=await read('actions/runs/'+run.id+'/artifacts?per_page=100');
  const {artifact,planAttempt}=resolvePlanArtifact(artifacts,identity.scope,run,run.head_sha);
  const expected={repo,event:run.event,head:run.head_sha,base:pr.base.sha,policySha:identity.policySha,
    runId:String(run.id),attempt:String(run.run_attempt),planAttempt,reportDigest:identity.digest};
  const report=await readArtifact(artifact,'quality-impact.json');
  assert.equal(String(report.attempt),planAttempt,'plan does not match trusted attempt');
  const priorScope=await readPriorAttemptScope(run,planAttempt,read);
  const receipt=verifyCompletedAttempt({report,expected,run,jobs,artifacts,priorScope});
  const verifier=only(jobs.filter(job=>job.id===receipt.verifierId),'merged Quality verifier');
  assert.ok(Date.parse(verifier.completed_at)<=Date.parse(pr.merged_at),
    'Quality attempt finished after the merge');
  recordVerifiedPlan(jobs,run,identity,report);
  return [run.head_sha,pr.base.sha];
}

// Under Loose branch protection (#5573, #5856), an open PR's observed base
// (from run.pull_requests or live pulls/<n>) can advance beyond the exact
// merge-base sealed in quality-impact.json when unrelated commits land on the
// protected target branch. Recover report.base only after authenticating the
// sealed plan digest/identity, live open PR association, protected target
// branch, and exact diverged merge-base lineage against observedBase (and, if
// it moved further, against the live pr.base.sha).
async function resolveOpenPrSealedBase(run,identity,observedBase,report,planAttempt,read) {
  const repo=run.repository?.full_name;
  assert.equal(run.event,'pull_request','open-PR Quality recovery requires pull_request');
  assert.equal(run.status,'completed','open-PR Quality run is unfinished');
  assert.equal(run.conclusion,'success','open-PR Quality run did not succeed');
  assert.equal(run.path,workflow,'open-PR Quality run workflow differs');
  assert.equal(run.head_repository?.full_name,repo,'foreign open-PR Quality run');
  assert.match(run.head_sha,sha,'open-PR Quality run head differs');
  assert.match(observedBase,sha,'open-PR Quality observed base differs');
  assert.equal(report.reportDigest,identity.digest,'plan does not match trusted reportDigest');
  const {reportDigest,...payload}=report;
  assert.equal(digest(payload),reportDigest,'corrupt plan');
  assert.equal(report.repo,repo,'plan does not match trusted repo');
  assert.equal(report.event,run.event,'plan does not match trusted event');
  assert.equal(String(report.runId),String(run.id),'plan does not match trusted runId');
  assert.equal(String(report.attempt),planAttempt,'plan does not match trusted attempt');
  assert.equal(report.head,run.head_sha,'plan does not match trusted head');
  assert.equal(report.policySha,identity.policySha,'plan does not match trusted policySha');
  assert.match(report.base,sha,'open-PR Quality plan base differs');
  assert.notEqual(report.base,run.head_sha,'open-PR Quality sealed base equals head');

  const mapping=only((run.pull_requests??[]).filter(item=>item.head?.sha===run.head_sha),
    'open PR source mapping');
  assert.ok(positive(mapping?.number),'open PR source mapping lacks PR number');
  assert.ok(['main','staging'].includes(mapping?.base?.ref),'open PR source mapping target differs');
  assert.equal(mapping.base.sha,observedBase,'open PR source mapping base differs');
  assert.ok(mappedRepositoryMatches(repo,mapping?.head?.repo),'open PR source mapping head repository differs');
  assert.ok(mappedRepositoryMatches(repo,mapping?.base?.repo),'open PR source mapping base repository differs');
  assert.equal(mapping?.head?.ref,run.head_branch,'open PR source mapping head branch differs');

  const [pr,associated,branch,comparison]=await Promise.all([
    read('pulls/'+mapping.number),
    read('commits/'+run.head_sha+'/pulls?per_page=100'),
    read('branches/'+mapping.base.ref),
    read('compare/'+observedBase+'...'+run.head_sha+'?per_page=1&page=2'),
  ]);
  assert.equal(pr.number,mapping.number,'open PR number differs');
  assert.equal(pr.state,'open','open-PR Quality recovery requires an open PR');
  assert.equal(pr.merged_at??null,null,'open-PR Quality recovery rejects merged PR');
  assert.equal(pr.head?.repo?.full_name,repo,'foreign open PR head repository');
  assert.equal(pr.base?.repo?.full_name,repo,'foreign open PR base repository');
  assert.equal(pr.head?.ref,run.head_branch,'open PR head branch differs');
  assert.equal(pr.head?.sha,run.head_sha,'open PR head differs');
  assert.equal(pr.base?.ref,mapping.base.ref,'open PR target differs');
  assert.match(pr.base?.sha,sha,'open PR base differs');
  const runCreated=Date.parse(run.created_at), prCreated=Date.parse(pr.created_at);
  assert.ok(Number.isFinite(runCreated) && Number.isFinite(prCreated) && prCreated<=runCreated,
    'open-PR Quality run is before the PR or lacks creation time');
  assert.ok(Array.isArray(associated) && associated.length<100,'incomplete open PR associations');
  assert.ok(associated.some(item=>
    item.number===pr.number && item.state==='open' && !item.merged_at &&
    item.head?.sha===run.head_sha && item.head?.ref===pr.head.ref &&
    item.head?.repo?.full_name===repo && item.base?.ref===pr.base.ref &&
    item.base?.repo?.full_name===repo),'missing verified open PR association');
  assert.equal(branch.name,pr.base.ref,'open PR target branch differs');
  assert.equal(branch.protected,true,'open PR target branch is unprotected');
  assert.match(branch.commit?.sha,sha,'open PR target branch commit differs');

  const assertExactDivergedMergeBase=(cmp,label)=>{
    assert.equal(cmp?.merge_base_commit?.sha,report.base,
      'open-PR Quality sealed base is not the exact merge-base'+label);
    if (cmp?.status!==undefined) {
      assert.equal(cmp.status,'diverged',
        'open-PR Quality base and head are not diverged'+label);
    }
    if (cmp?.ahead_by!==undefined) {
      assert.ok(positive(cmp.ahead_by),
        'open-PR Quality head is not ahead of sealed merge-base'+label);
    }
    if (cmp?.behind_by!==undefined) {
      assert.ok(positive(cmp.behind_by),
        'open-PR Quality observed base is not ahead of sealed merge-base'+label);
    }
  };
  assertExactDivergedMergeBase(comparison,'');
  const observedOnTarget=observedBase===branch.commit.sha ||
    await hasExactMergeBase(read,observedBase,branch.commit.sha);
  assert.ok(observedOnTarget,'open-PR Quality observed base is outside protected target');
  if (pr.base.sha!==observedBase) {
    const [observedBeforePrBase,prBaseOnTarget,prComparison]=await Promise.all([
      hasExactMergeBase(read,observedBase,pr.base.sha),
      pr.base.sha===branch.commit.sha ? true : hasExactMergeBase(read,pr.base.sha,branch.commit.sha),
      read('compare/'+pr.base.sha+'...'+run.head_sha+'?per_page=1&page=2'),
    ]);
    assert.ok(observedBeforePrBase,'open-PR Quality live PR base does not descend from observed base');
    assert.ok(prBaseOnTarget,'open-PR Quality live PR base is outside protected target');
    assertExactDivergedMergeBase(prComparison,' of current PR base');
  }
  return report.base;
}

async function verifyOpenPrQualityAttempt(run,jobs,identity,base,read,readArtifact) {
  const repo=run.repository.full_name;
  let artifacts;
  try {
    artifacts=await read('actions/runs/'+run.id+'/artifacts?per_page=100');
  } catch {
    return;
  }
  if (!Array.isArray(artifacts?.artifacts)) return;
  const {artifact,planAttempt}=resolvePlanArtifact(artifacts,identity.scope,run,run.head_sha);
  const report=await readArtifact(artifact,'quality-impact.json');
  assert.ok(report && typeof report==='object','open-PR Quality plan unavailable');
  assert.equal(String(report.attempt),planAttempt,'plan does not match trusted attempt');
  const trustedBase=report.base===base
    ? base
    : await resolveOpenPrSealedBase(run,identity,base,report,planAttempt,read);
  const expected={repo,event:run.event,head:run.head_sha,base:trustedBase,policySha:identity.policySha,
    runId:String(run.id),attempt:String(run.run_attempt),planAttempt,reportDigest:identity.digest};
  const priorScope=await readPriorAttemptScope(run,planAttempt,read);
  verifyCompletedAttempt({report,expected,run,jobs,artifacts,priorScope});
  recordVerifiedPlan(jobs,run,identity,report);
}

// GitHub strips both run.pull_requests and commits/<head>/pulls from a PR
// predecessor commit replaced by a force-push. Recover that exact attempt only
// when an independent caller supplies the candidate PR and GraphQL timeline
// reader, and every identity, complete unpaginated HEAD_REF_FORCE_PUSHED_EVENT
// chain, protected branch, sealed plan artifact and ancestry check passes.
async function verifyForcePushedPrQualityAttempt(run, jobs, identity, forcePushContext, read, readArtifact) {
  const repo = run.repository?.full_name;
  assert.equal(run.event, 'pull_request', 'force-pushed Quality recovery requires pull_request');
  assert.equal(run.status, 'completed', 'force-pushed Quality run is unfinished');
  assert.equal(run.conclusion, 'success', 'force-pushed Quality run did not succeed');
  assert.equal(run.path, workflow, 'force-pushed Quality run workflow differs');
  assert.equal(run.head_repository?.full_name, repo, 'foreign force-pushed Quality run');
  assert.match(run.head_sha, sha, 'force-pushed Quality run head differs');
  assert.ok(forcePushContext && typeof forcePushContext === 'object', 'force-push context missing');
  assert.ok(positive(forcePushContext.prNumber), 'force-push context lacks PR number');
  assert.match(String(forcePushContext.headSha || ''), sha, 'force-push context lacks head SHA');
  assert.notEqual(forcePushContext.headSha, run.head_sha, 'force-push context head equals run head');
  assert.equal(typeof forcePushContext.readTimeline, 'function', 'force-push context lacks timeline reader');
  const pr = await read('pulls/' + forcePushContext.prNumber);
  assert.equal(pr.number, forcePushContext.prNumber, 'force-pushed PR number differs');
  assert.equal(pr.head?.repo?.full_name, repo, 'foreign force-pushed PR head repository');
  assert.equal(pr.base?.repo?.full_name, repo, 'foreign force-pushed PR base repository');
  assert.equal(pr.head?.ref, run.head_branch, 'force-pushed PR head branch differs');
  assert.ok(['main', 'staging'].includes(pr.base?.ref), 'force-pushed PR target is unsupported');
  assert.equal(pr.head?.sha, forcePushContext.headSha, 'force-pushed PR head differs');
  assert.ok(pr.state === 'open' || (pr.state === 'closed' && Boolean(pr.merged_at)),
    'closed-unmerged PR cannot recover force-pushed Quality mapping');
  const created = Date.parse(run.created_at);
  assert.ok(Number.isFinite(created), 'force-pushed Quality run lacks creation time');
  assert.ok(Date.parse(pr.created_at) <= created, 'force-pushed Quality run is before the PR');
  if (pr.merged_at) {
    assert.ok(Number.isFinite(Date.parse(pr.merged_at)) && created <= Date.parse(pr.merged_at),
      'force-pushed Quality run is after the PR merge');
  }
  const [owner, name] = repo.split('/');
  const timeline = await forcePushContext.readTimeline(owner, name, pr.number);
  assert.ok(timeline && typeof timeline === 'object' && !Array.isArray(timeline),
    'force-push timeline unavailable');
  assert.ok(!Array.isArray(timeline.errors) || timeline.errors.length === 0,
    'force-push timeline contains errors');
  assert.equal(timeline.number, pr.number, 'force-push timeline PR differs');
  assert.equal(timeline.head_ref_oid, pr.head.sha, 'force-push timeline head differs');
  assert.equal(timeline.has_next_page, false, 'force-push timeline is incomplete');
  assert.ok(pr.merged_at
    ? timeline.merged === true
    : String(timeline.state || '').toUpperCase() === 'OPEN',
  'force-push timeline PR state differs');
  let timelineBound = forcePushEventChainBinds(timeline.nodes, run.head_sha, pr.head.sha);
  if (!timelineBound) {
    const terminal = forcePushChainTerminalAfter(timeline.nodes, run.head_sha);
    if (terminal && terminal !== pr.head.sha) {
      try {
        timelineBound = await Promise.resolve(hasStrictDescendant(read, terminal, pr.head.sha))
          .catch(() => false);
      } catch {
        timelineBound = false;
      }
    }
  }
  assert.ok(timelineBound, 'force-push timeline does not bind run head to PR head');
  const [branch, artifacts] = await Promise.all([
    read('branches/' + pr.base.ref),
    read('actions/runs/' + run.id + '/artifacts?per_page=100'),
  ]);
  assert.equal(branch.name, pr.base.ref, 'force-pushed PR target branch differs');
  assert.equal(branch.protected, true, 'force-pushed PR target branch is unprotected');
  const { artifact, planAttempt } = resolvePlanArtifact(artifacts, identity.scope, run, run.head_sha);
  const report = await readArtifact(artifact, 'quality-impact.json');
  assert.equal(report.reportDigest, identity.digest, 'force-pushed Quality plan digest differs');
  const { reportDigest, ...payload } = report;
  assert.equal(digest(payload), reportDigest, 'corrupt force-pushed Quality plan');
  assert.equal(String(report.attempt), planAttempt, 'force-pushed plan does not match trusted attempt');
  assert.match(report.base, sha, 'force-pushed Quality plan base differs');
  const safeMergeBase = (left, right) => {
    try { return Promise.resolve(hasExactMergeBase(read, left, right)).catch(() => false); }
    catch { return Promise.resolve(false); }
  };
  const headIncludesBase = await safeMergeBase(report.base, run.head_sha);
  assert.ok(headIncludesBase, 'force-pushed Quality event base is outside run head');
  const baseOnTarget = report.base === pr.base.sha ||
    await safeMergeBase(report.base, pr.base.sha) ||
    await safeMergeBase(report.base, branch.commit?.sha);
  assert.ok(baseOnTarget, 'force-pushed Quality event base is outside protected target');
  const priorScope = await readPriorAttemptScope(run, planAttempt, read);
  const expected = {
    repo, event: run.event, head: run.head_sha, base: report.base,
    policySha: identity.policySha, runId: String(run.id),
    attempt: String(run.run_attempt), planAttempt, reportDigest: identity.digest,
  };
  const receipt = verifyCompletedAttempt({ report, expected, run, jobs, artifacts, priorScope });
  if (pr.merged_at) {
    const verifier = only(jobs.filter(job => job.id === receipt.verifierId), 'force-pushed Quality verifier');
    assert.ok(Date.parse(verifier.completed_at) <= Date.parse(pr.merged_at),
      'force-pushed Quality attempt finished after the merge');
  }
  recordVerifiedPlan(jobs, run, identity, report);
  return [run.head_sha, report.base];
}

export function readQualityAttemptJobs(request,run,firstUrl,reviewed=HISTORICAL_QUALITY_PR_SOURCES,
  {approveWorkflow,recoverMerged,recoverHistorical,recoverMoved,verifyOpenPlan,readArtifact=readQualityArtifact}={}) {
  return then(readAttemptJobs(request,firstUrl), payload => {
    const identity = scopeIdentity(payload.jobs);
    if (!identity) return then(requireLegacyPolicy(request,run), () => payload);
    const repo = run.repository?.full_name;
    assert.equal(run.path,workflow);
    successfulJob(identity.scope,run);
    const expected = {repo,head:run.head_sha,policySha:identity.policySha};
    const read=resource=>request('/repos/'+repo+'/'+resource);
    const mappingPresent=Array.isArray(run.pull_requests) && run.pull_requests.length > 0;
    const mappingMissing=run.event==='pull_request' && Array.isArray(run.pull_requests) && !run.pull_requests.length;
    const mappingMoved=run.event==='pull_request' && mappingPresent &&
      !run.pull_requests.some(pr=>pr.head?.sha===run.head_sha);
    const bound=reviewed.some(entry=>entry.repo===repo && entry.runId===run.id &&
      entry.attempt===run.run_attempt && entry.head===run.head_sha);
    const sources = mappingMissing
      ? recoverMerged && !bound ? recoverMerged(payload.jobs,identity) : readHistoricalPrSources(run,identity,read,reviewed,
        recoverHistorical && ((pr,source)=>recoverHistorical(payload.jobs,identity,pr,source)))
      : mappingMoved
        ? (recoverMoved
          ? recoverMoved(payload.jobs,identity)
          : readMovedPrSources(run,identity,payload.jobs,read,readArtifact))
        : workflowSources(run);
    return then(then(sources, revisions=>then(authenticatePolicy(expected,revisions,
      (_,resource)=>read(resource),approveWorkflow), () =>
      verifyOpenPlan && run.event==='pull_request' && mappingPresent && !mappingMoved &&
        run.status==='completed' && run.conclusion==='success' && revisions.length===2
        ? verifyOpenPlan(payload.jobs,identity,revisions[1]) : undefined)), () => {
      verifiedJobLists.set(payload.jobs,{repo,runId:run.id,attempt:run.run_attempt,head:run.head_sha,
        policySha:identity.policySha,digest:identity.digest});
      return payload;
    });
  });
}

export function readQualifiedQualityAttemptJobs(request,run,firstUrl,readArtifact=readQualityArtifact,
  reviewed=HISTORICAL_QUALITY_PR_SOURCES,{forcePushContext}={}) {
  const read=resource=>request('/repos/'+run.repository.full_name+'/'+resource);
  let mergedPr, historicalPreflight;
  const readMergedPr=(identity)=>mergedPr??=readCurrentMergedPr(run,read,{identity,readArtifact});
  const recoverHistorical=async (jobs,identity,pr,source)=>{
    // Reconstruct the reviewed old event only after checking the actual merged PR lineage.
    const snapshot={...pr,head:{...pr.head,sha:source.head},base:{...pr.base,sha:source.base}};
    const sources=await verifyMergedQualityAttempt(run,jobs,identity,snapshot,read,readArtifact);
    mergedPr=snapshot;
    historicalPreflight=source.preflightRun;
    return sources;
  };
  return readQualityAttemptJobs(request,run,firstUrl,reviewed,{
    readArtifact,
    approveWorkflow:approveAutomaticallyQualifiedWorkflow(run,read,readArtifact,readMergedPr,()=>historicalPreflight),
    recoverMerged:async (jobs,identity)=>{
      // Keep the strict #4984 recovery while the run head is the PR's current
      // head. Only an intermediate accepted head uses the derived historical
      // locator, which still runs the full attempt verifier.
      let exact;
      try { exact=await associatedMergedPulls(run,read,true); }
      catch { exact=[]; }
      if (exact.length) return verifyMergedQualityAttempt(run,jobs,identity,await readMergedPr(identity),read,readArtifact);
      try {
        return await readDerivedHistoricalPrSources(run,identity,read,readArtifact,
          (pr,source)=>recoverHistorical(jobs,identity,pr,source));
      } catch (error) {
        if (!forcePushContext) throw error;
        return verifyForcePushedPrQualityAttempt(run,jobs,identity,forcePushContext,read,readArtifact);
      }
    },
    recoverMoved:forcePushContext
      ? async (jobs,identity)=>{
        try {
          return await readMovedPrSources(run,identity,jobs,read,readArtifact);
        } catch (error) {
          return verifyForcePushedPrQualityAttempt(run,jobs,identity,forcePushContext,read,readArtifact);
        }
      }
      : undefined,
    recoverHistorical,
    verifyOpenPlan:(jobs,identity,base)=>verifyOpenPrQualityAttempt(run,jobs,identity,base,read,readArtifact),
  });
}

export function observedSealedQualityPlan(run,jobs) {
  const identity = scopeIdentity(jobs);
  if (!identity) return null;
  const plan = verifiedQualityPlans.get(jobs);
  if (!plan) return null;
  assert.deepEqual(
    {repo:plan.repo,runId:plan.runId,attempt:plan.attempt,head:plan.head,
      policySha:plan.policySha,digest:plan.digest},
    {repo:run.repository?.full_name,runId:run.id,attempt:run.run_attempt,
      head:run.head_sha,policySha:identity.policySha,digest:identity.digest},
    'Sealed Quality plan identity mismatch');
  return plan;
}

export function observedAtomicGateJobs(run,jobs) {
  const identity = scopeIdentity(jobs);
  if (!identity) return null;
  assert.deepEqual(verifiedJobLists.get(jobs), {repo:run.repository?.full_name,runId:run.id,
    attempt:run.run_attempt,head:run.head_sha,policySha:identity.policySha,digest:identity.digest},
    'Quality attempt producers have not been independently authenticated');
  const scope = identity.scope;
  successfulJob(scope,run);
  completedStep(scope,'Plan exact-source Quality Gates and producers');
  const verifier = only(jobs.filter(j=>j.name === 'atomic-receipts'),'Gate verifier');
  successfulJob(verifier,run);
  completedStep(verifier,'Authenticate planned Gate jobs');
  const gates = [];
  for (const job of jobs.filter(j=>j.name.startsWith('Gate '))) {
    const match = /^Gate (group )?([a-z0-9-]+) \[([a-f0-9]{64})\]$/.exec(job.name);
    assert.ok(match && match[3] === identity.digest,'wrong Gate plan');
    const records = executedSteps(job,run,match[1] ? 'group' : 'gate');
    assert.ok(records.length,'empty planned Gate job');
    if (!match[1]) assert.deepEqual(records.map(g=>g.id),[match[2]],'unexpected Gate in single job');
    gates.push(...records);
  }
  assert.equal(new Set(gates.map(g=>g.id)).size,gates.length,'duplicate Gate execution');
  return {digest:identity.digest,verifierId:verifier.id,gates,scopeId:scope.id};
}
