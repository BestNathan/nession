// Read the exact immutable GitHub archive whose metadata was authenticated by the caller.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export function readQualityArtifact(artifact,filename) {
  assert.ok(['chrome-extension-plan.json','quality-impact.json','quality-preflight.json','quality-review.json','quality-planner-qualification.json',
    'quality-publication.json','quality-bootstrap-publication.json','quality-automatic.json','registry.json','sha'].includes(filename),
    'unsupported Quality artifact');
  const zip = execFileSync('gh',['api','repos/BestNathan/nession/actions/artifacts/'+artifact.id+'/zip'],
    {maxBuffer:1024*1024,timeout:30000,stdio:['ignore','pipe','pipe']});
  assert.equal('sha256:' + createHash('sha256').update(zip).digest('hex'), artifact.digest);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),'quality-history-'));
  try {
    const file = path.join(dir,'plan.zip');
    fs.writeFileSync(file,zip,{mode:0o600});
    const limits = {encoding:'utf8',maxBuffer:1024*1024,timeout:15000};
    const files = execFileSync('unzip',['-Z1',file],limits).trimEnd().split('\n');
    assert.deepEqual(files.sort(),filename==='registry.json' ? ['registry.json','sha'] : [filename]);
    const content = execFileSync('unzip',['-p',file,filename],limits);
    return filename === 'sha' ? content : JSON.parse(content);
  } finally {
    fs.rmSync(dir,{recursive:true,force:true});
  }
}
