// #5408: workflow success is not execution of the native Chrome fixture.
import { validChromeCanaryReceipt } from './evidence/providers/chrome-canary.mjs';

const issue = 5307;
const rejectedHead = '12059545d6cd00c5557a0c1cb72cfb8c94e4bbc8';
const rejectedContract = '54f5b9dd5a299e039c87e7cbdb4f1095d41155df9b0ed0d25c849ffb1d64ab27';
const rejectedPrefix = 'run 49818678384; ref ' + rejectedHead + '; source agent-qwen;';
const criteria = new Set(['SC-02', 'SC-04']);

export function needsChromeRuntimeReceipt(issueNumber, criterion) {
  return issueNumber === issue && criteria.has(criterion);
}

export function invalidatedChromeRuntimeRow(issueNumber, criterion, evidence) {
  return needsChromeRuntimeReceipt(issueNumber, criterion) &&
    String(evidence || '').startsWith(rejectedPrefix);
}

export function retractsChromeRuntimeRow(issueNumber, criterion, evidence, target, contract) {
  return invalidatedChromeRuntimeRow(issueNumber, criterion, evidence) &&
    target === rejectedHead && contract === rejectedContract;
}

export function chromeRuntimeReceipt(context) {
  return context.evidence_collection?.evidence?.find(fact =>
    fact.authoritative && fact.producer === 'ci.chrome-canary' &&
    fact.payload?.observation_type === 'chrome_linux_canary' &&
    validChromeCanaryReceipt(fact.payload.receipt, context.target_ref))?.payload.receipt ?? null;
}

export function enforceChromeRuntimeProof(context, result) {
  if (result.stage !== 'pr' ||
      !result.criteria.some(item => needsChromeRuntimeReceipt(result.issue, item.criterion))) return result;
  const receipt = chromeRuntimeReceipt(context);
  return {
    ...result,
    ...(receipt ? { chrome_runtime_receipt: receipt } : {}),
    criteria: result.criteria.map(item => {
      if (!needsChromeRuntimeReceipt(result.issue, item.criterion)) return item;
      if (receipt && item.result === 'Pass') {
        return { ...item, evidence: [{
          type: 'workflow',
          value: 'Authenticated Chrome Linux lifecycle receipt ' + receipt.run + '/' + receipt.attempt +
            ' job ' + receipt.job_id + ' at exact candidate ' + receipt.candidate,
        }] };
      }
      const prior = context.criteria.find(entry => entry.criterion === item.criterion);
      if (['Pass', 'N/A'].includes(item.result) ||
          (!receipt && retractsChromeRuntimeRow(result.issue, item.criterion, prior?.current_evidence,
            result.target_ref, result.contract_sha256))) {
        return { ...item, result: 'Pending',
          summary: 'The exact-head Linux Chrome lifecycle and renderer sandbox receipt is missing.',
          evidence: [{ type: 'other', value: 'A generic successful workflow is not native Chrome execution proof (#5408).' }] };
      }
      return item;
    }),
  };
}
