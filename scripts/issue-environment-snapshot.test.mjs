import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyIssueSnapshotTarget } from './issue-environment-snapshot.mjs';

// Regression (#5333): GitHub can answer the first poll with the bare workflow
// name before the dispatched Run's dynamic run-name materializes. Snapshot
// ensure must wait instead of treating that pre-start state as a mismatch,
// and must still reject any inexact completed Run.
test('snapshot polling tolerates only the pre-start run title', () => {
  const title = 'Snapshot ' + 'a'.repeat(40) + ' issue-comment:7718924987';
  // Pre-start bare workflow name may be read transiently; the exact title is
  // accepted in every state once GitHub materializes the dynamic run-name.
  assert.doesNotThrow(() => verifyIssueSnapshotTarget(
    { display_title: 'Release / Snapshot Artifacts', status: 'queued' }, title));
  assert.doesNotThrow(() => verifyIssueSnapshotTarget(
    { display_title: 'Release / Snapshot Artifacts', status: 'in_progress' }, title));
  assert.doesNotThrow(() => verifyIssueSnapshotTarget(
    { display_title: title, status: 'queued' }, title));
  assert.doesNotThrow(() => verifyIssueSnapshotTarget(
    { display_title: title, status: 'in_progress' }, title));
  assert.doesNotThrow(() => verifyIssueSnapshotTarget(
    { display_title: title, status: 'completed' }, title));

  // A wrong title is never tolerated, even before completion; a completed
  // bare name is also a failed binding.
  assert.throws(() => verifyIssueSnapshotTarget(
    { display_title: 'Snapshot ' + 'b'.repeat(40) + ' issue-comment:1', status: 'queued' }, title),
  /snapshot Run does not bind the exact Issue request/);
  assert.throws(() => verifyIssueSnapshotTarget(
    { display_title: 'Release / Snapshot Artifacts', status: 'completed' }, title),
  /snapshot Run does not bind the exact Issue request/);
  assert.throws(() => verifyIssueSnapshotTarget(
    { display_title: 'Snapshot ' + 'b'.repeat(40) + ' issue-comment:1', status: 'completed' }, title),
  /snapshot Run does not bind the exact Issue request/);
  assert.throws(() => verifyIssueSnapshotTarget({}, title),
    /snapshot Run does not bind the exact Issue request/);
});
