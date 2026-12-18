// #5408: workflow success is not execution of the native Chrome fixture.
import { validChromeCanaryReceipt } from './evidence/providers/chrome-canary.mjs';
import { validExtensionReceipt } from './evidence/chrome-native-receipt.mjs';

const issue = 5307;
const rejectedHead = '12059545d6cd00c5557a0c1cb72cfb8c94e4bbc8';
const rejectedContract = '54f5b9dd5a299e039c87e7cbdb4f1095d41155df9b0ed0d25c849ffb1d64ab27';
const rejectedPrefix = 'run 49818678384; ref ' + rejectedHead + '; source agent-qwen;';
const criteria = new Set(['SC-02', 'SC-04']);
const extensionIssue = 5308;
const extensionCriteria = new Set(['SC-01','SC-02','SC-03','SC-04']);

export function needsChromeRuntimeReceipt(issueNumber, criterion) {
  return (issueNumber === issue && criteria.has(criterion)) ||
    (issueNumber === extensionIssue && extensionCriteria.has(criterion));
}

export function invalidatedChromeRuntimeRow(issueNumber, criterion, evidence) {
  return issueNumber === issue && criteria.has(criterion) &&
    String(evidence || '').startsWith(rejectedPrefix);
}

export function retractsChromeRuntimeRow(issueNumber, criterion, evidence, target, contract) {
  return invalidatedChromeRuntimeRow(issueNumber, criterion, evidence) &&
    target === rejectedHead && contract === rejectedContract;
}

export function validChromeRuntimeReceiptForIssue(issueNumber, receipt, target) {
  return issueNumber === extensionIssue ? validExtensionReceipt(receipt,target) :
    issueNumber === issue && validChromeCanaryReceipt(receipt,target);
}

export function chromeRuntimeReceipt(context) {
  const issueNumber = context.issue?.number;
  const extension = issueNumber === extensionIssue;
  return context.evidence_collection?.evidence?.find(fact =>
    fact.authoritative && fact.producer === (extension ? 'ci.chrome-native-extension' : 'ci.chrome-canary') &&
    fact.payload?.observation_type === (extension ? 'chrome_linux_extension' : 'chrome_linux_canary') &&
    validChromeRuntimeReceiptForIssue(issueNumber,fact.payload.receipt,context.target_ref))?.payload.receipt ?? null;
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
          value: (result.issue === extensionIssue ? 'Authenticated Chrome Linux extension receipt ' :
            'Authenticated Chrome Linux lifecycle receipt ') + receipt.run + '/' + receipt.attempt +
            ' job ' + receipt.job_id + ' at exact candidate ' + receipt.candidate,
        }] };
      }
      const prior = context.criteria.find(entry => entry.criterion === item.criterion);
      if (['Pass', 'N/A'].includes(item.result) ||
          (!receipt && retractsChromeRuntimeRow(result.issue, item.criterion, prior?.current_evidence,
            result.target_ref, result.contract_sha256))) {
        return { ...item, result: 'Pending',
          summary: result.issue === extensionIssue
            ? 'The exact-head Linux Chrome extension, native host, Agent, UID and renderer sandbox receipt is missing.'
            : 'The exact-head Linux Chrome lifecycle and renderer sandbox receipt is missing.',
          evidence: [{ type: 'other', value: 'A generic successful workflow is not native Chrome execution proof (#5408).' }] };
      }
      return item;
    }),
  };
}
