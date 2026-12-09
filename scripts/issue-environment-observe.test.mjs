import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyIssueIdentityTarget } from './issue-environment-observe.mjs';

// Regression: GitHub can answer the first poll with the bare workflow name
// before the dispatched Run's run-name materializes. The observer must wait,
// not reject the lane, and must still reject any inexact completed target.
test('Identity polling tolerates only the pre-start bare run name', () => {
  assert.doesNotThrow(() => verifyIssueIdentityTarget(
    { name: 'Deploy / Identity', status: 'queued' }, 'staging-01'));
  assert.throws(() => verifyIssueIdentityTarget(
    { name: 'Deploy / Identity', status: 'completed' }, 'staging-01'),
  /disagrees with the requested slot/);
  assert.throws(() => verifyIssueIdentityTarget(
    { name: 'Deploy / Identity (staging-02)', status: 'queued' }, 'staging-01'),
  /disagrees with the requested slot/);
  assert.doesNotThrow(() => verifyIssueIdentityTarget(
    { name: 'Deploy / Identity (staging-01)', status: 'in_progress' }, 'staging-01'));
  assert.doesNotThrow(() => verifyIssueIdentityTarget(
    { name: 'Deploy / Identity (staging-01)', status: 'completed' }, 'staging-01'));
});
