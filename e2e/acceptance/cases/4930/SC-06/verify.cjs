'use strict';
// #4930 SC-06: External OCI registry integration lane for a pinned published AGY
// artifact. Keeps Pending cleanly when no pinned AGY artifact or Linux FUSE
// runner is configured; never fabricates AGY versions or substitutes mocks.
const fs = require('node:fs');
const { spawnSync } = require('node:child_process');
const { pending } = require('../../../shared/sandbox-cases.cjs');

const pinnedRef = (process.env.NESSION_AGY_OCI_REF || '').trim();
const hasErofsFuse = spawnSync('which', ['erofsfuse'], { encoding: 'utf8' }).status === 0;

if (process.platform !== 'linux' || !fs.existsSync('/dev/fuse') || !hasErofsFuse || !pinnedRef) {
  pending(
    'SC-06 requires a Linux FUSE runner and a pinned NESSION_AGY_OCI_REF published AGY artifact',
    [
      {
        type: 'blocked',
        value: `platform=${process.platform} dev_fuse=${fs.existsSync('/dev/fuse')} erofsfuse=${hasErofsFuse} pinned_ref=${pinnedRef ? 'set' : 'unset'}`,
      },
    ],
  );
}
