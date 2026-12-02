// Real pinned cf binary against a disposable loopback API; no live authority.
// This tests CLI stdout/stderr, pagination, auth and mutation method shape,
// independently of the mocked subprocess business-policy tests.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { cfErrorStatus } from './cloudflare-ssl-readback.mjs';
import { listExactRecords } from './configure-cloudflare-site.mjs';

const execute = promisify(execFile);
const zone = 'a'.repeat(32);
const token = 'x'.repeat(40);
const host = 'fixture.example.com';
const id = 'b'.repeat(32);
const other = 'c'.repeat(32);
const dns = '/zones/' + zone + '/dns_records';
const phase = '/zones/' + zone + '/rulesets/phases/http_config_settings/entrypoint';
const home = mkdtempSync(path.join(tmpdir(), 'cf-native-fixture-'));
let status = 404;
let fixtureFailure = null;
const calls = [];
const srv = createServer(async (req, res) => {
  try {
    const url = new URL(req.url, 'http://127.0.0.1');
    const route = url.pathname.replace(/^\/client\/v4/, '');
    assert.equal(req.headers.authorization, 'Bearer ' + token);
    calls.push([req.method, route]);
    res.setHeader('Content-Type', 'application/json');
    if (route === '/zones' && req.method === 'GET') {
      assert.equal(url.searchParams.get('name'), host);
      assert.equal(url.searchParams.get('status'), 'active');
      assert.equal(url.searchParams.get('page'), '1');
      assert.equal(url.searchParams.get('per_page'), '50');
      res.end(JSON.stringify({success:true,errors:[],messages:[],
        result:[{id:zone,name:host,status:'active'}],
        result_info:{page:1,per_page:50,count:1,total_pages:1,total_count:1}}));
    } else if (route === dns && req.method === 'GET') {
      const page = Number(url.searchParams.get('page'));
      assert.ok(page === 1 || page === 2);
      assert.equal(url.searchParams.get('name.exact'), host);
      assert.equal(url.searchParams.get('type'), null);
      const records = [{id: page === 1 ? id : other, name: host, type: page === 1 ? 'A' : 'AAAA'}];
      res.end(JSON.stringify({success:true,errors:[],messages:[],result:records,
        result_info:{page,per_page:100,count:1,total_pages:2,total_count:2}}));
    } else if (route === phase && req.method === 'GET') {
      res.statusCode = status;
      res.end(JSON.stringify({success:false,errors:[{code:1000,message:'fixture error'}],messages:[]}));
    } else if (route === dns + '/' + id && req.method === 'PATCH') {
      let raw = '';
      for await (const chunk of req) raw += chunk;
      const body = JSON.parse(raw);
      assert.equal(body.content, '192.0.2.1');
      res.end(JSON.stringify({success:true,errors:[],messages:[],result:{id,...body}}));
    } else {
      throw new Error('unexpected fixture request: ' + req.method + ' ' + route);
    }
  } catch (error) {
    fixtureFailure = error;
    res.statusCode = 500;
    res.end(JSON.stringify({success:false,errors:[{code:1000,message:'fixture assertion failed'}]}));
  }
});

try {
  await new Promise((resolve,reject) => {
    srv.once('error',reject);
    srv.listen(0,'127.0.0.1',resolve);
  });
  const endpoint = 'http://127.0.0.1:' + srv.address().port + '/client/v4';
  // The production subprocess helper deliberately strips endpoint overrides.
  // Only this explicitly synthetic fixture sets the loopback API override.
  const cf = (args, secret = token) => execute('cf', args, {
    cwd: home, env: {
      PATH: process.env.PATH, HOME: home, XDG_CONFIG_HOME: home,
      XDG_CACHE_HOME: home, CLOUDFLARE_API_TOKEN: secret,
      CLOUDFLARE_API_BASE_URL: endpoint, CI:'1', NO_COLOR:'1',
      DO_NOT_TRACK:'1', CF_NO_UPDATE_NOTIFIER:'1'
    }, timeout:15000,maxBuffer:1024*1024,encoding:'utf8'
  });
  const zoneList = await cf(['zones','list','--name',host,'--status','active','--page','1','--per-page','50']);
  assert.deepEqual(JSON.parse(zoneList.stdout),[{id:zone,name:host,status:'active'}]);
  const zoneInfo = zoneList.stderr.split(/\r?\n/).find(line => line.startsWith('result_info: '));
  assert.equal(JSON.parse(zoneInfo.slice('result_info: '.length)).total_count,1);
  const rows = await listExactRecords({hostname:host},{token,zoneId:zone},cf);
  assert.deepEqual(rows.map(row=>row.type),['A','AAAA']);
  for (status of [404,403]) {
    await assert.rejects(cf(['rulesets','entrypoint','get','http_config_settings','--zone',zone]),
      error => cfErrorStatus(error.stderr,phase) === status);
  }
  const result = await cf(['dns','records','edit',id,'--zone',zone,'--body',
    JSON.stringify({type:'A',name:host,content:'192.0.2.1'})]);
  assert.equal(JSON.parse(result.stdout).id,id);
  assert.ifError(fixtureFailure);
  assert.deepEqual(calls,[['GET','/zones'],['GET',dns],['GET',dns],['GET',phase],['GET',phase],['PATCH',dns+'/'+id]]);
  console.log('Pinned cf native loopback contract passed: pagination, 403/404 and PATCH');
} finally {
  await new Promise(resolve=>srv.close(resolve));
  rmSync(home,{recursive:true,force:true});
}
