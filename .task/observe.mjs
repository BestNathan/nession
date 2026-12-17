import { lstatSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';

const paths = ['/', '/opt', '/var', '/var/lib'];
const directories = paths.map(path => {
  const { uid, gid, mode } = lstatSync(path);
  const acl = spawnSync('/usr/bin/getfacl', ['-cp', '--', path], {
    encoding: 'utf8',
    timeout: 5000,
  });
  return {
    path,
    uid,
    gid,
    mode: (mode & 0o7777).toString(8),
    acl: acl.status === 0 ? acl.stdout.trim().split('\n') : null,
  };
});
const observation = {
  source: process.env.TASK_SOURCE_SHA,
  platform: process.platform,
  architecture: process.arch,
  directories,
};
console.log(JSON.stringify(observation));
writeFileSync(process.env.TASK_RESULT_PATH, JSON.stringify(observation) + '\n');
