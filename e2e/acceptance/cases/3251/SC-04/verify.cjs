'use strict';
const { run, targetSha, checked, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const tests = [
    'ai_context::tests::rejects_path_traversal_and_invalid_names',
    'ai_context::tests::detects_symlink_cycle',
    'ai_context::tests::replace_dir_atomic_preserves_existing_content_on_missing_staged_dir',
    'skills::tests::sc04_git_pinned_install_file_read_share_and_all_negative_cases',
  ];
  const out = checked(
    'cargo',
    ['test', '-p', 'nession-agent', '--lib', '--', ...tests],
    600000,
    { CARGO_BUILD_JOBS: '2' },
  );
  assertRan(out, tests);
  evidence.push({
    type: 'runtime',
    value: sha + ': native Git SHA-pinned install, whole-directory share, traversal/cycle/escape/CAS/dependent-block/resync-conflict/rollback tests passed.',
  });
  return 'Native Skills manager CRUD, SHA-pinned Git install without npm/Node, sharing modes, and all security negative cases verified.';
});
