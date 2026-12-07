import assert from 'node:assert/strict';
import {automaticWorkflowReceipt} from './quality-preflight.mjs';

// A pinned protected replay can prove a Main-owned workload before its
// independent exercise PR merges. Its control must contain the target.
export async function readProtectedPreflightReplay({repository,sha,get,binding},readArtifact) {
  const {prNumber,head,control,run,attempt,digest:expectedDigest}=binding.observation;
  const read=resource=>get('/repos/'+repository+'/'+resource);
  const [pr,lineage]=await Promise.all([
    read('pulls/'+prNumber),
    read('compare/'+sha+'...'+control+'?per_page=1'),
  ]);
  if (lineage.merge_base_commit?.sha!==sha) return null;
  assert.equal(pr.number,prNumber);
  assert.equal(pr.head.sha,head);
  assert.equal(pr.base.sha,control);
  const proof=await automaticWorkflowReceipt({repo:repository,head,base:control},pr,read,readArtifact);
  if (!proof) return null;
  assert.equal(proof.run,run);
  assert.equal(proof.attempt,attempt);
  assert.equal(proof.qualificationDigest,expectedDigest);
  return proof;
}
