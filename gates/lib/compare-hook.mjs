// Operator replay of both selectors before activating an audited policy.
import fs from 'node:fs';
import path from 'node:path';
import {planFromTree, stagedRange} from './impact.mjs';

function compare([stage, directory, broad, ...legacy]) {
  const root = process.cwd();
  const common = {sourceRoot: root, policyRoot: root, suites: [stage], context: stage};
  let plans;
  if (stage === 'pre-commit') {
    const range = stagedRange(root);
    const pinned = fs.readFileSync(path.join(directory, 'index'), 'utf8').trim();
    if (pinned !== range.head) throw Error('Index changed during hook comparison');
    plans = [planFromTree({...common, ...range, policySha: pinned})];
    const final = stagedRange(root);
    if (final.head !== pinned || final.base !== range.base) throw Error('Staged range changed during hook comparison');
  } else if (broad === 'true') {
    // The pre-push safety contract is unconditional full-suite execution.
    return {stage, status:'unverified-diff', legacy, atomic:legacy, fallback:'full-suite'};
  } else {
    const ranges = fs.readFileSync(path.join(directory, 'ranges'), 'utf8').trim();
    if (!ranges) throw Error('No push source for comparison');
    plans = ranges.split('\n').map(range => {
      const [base, head] = range.split(' ');
      return planFromTree({...common, base, head, policySha: head});
    });
  }
  const atomic = [...new Set(plans.flatMap(p => p.selectedIds))];
  return {stage, legacy, atomic, added:atomic.filter(id => !legacy.includes(id)),
    removed:legacy.filter(id => !atomic.includes(id)), plans};
}
try {
  console.log(JSON.stringify(compare(process.argv.slice(2))));
} catch (error) {
  console.error('Hook comparison: ' + error.message);
  process.exitCode = 2;
}
