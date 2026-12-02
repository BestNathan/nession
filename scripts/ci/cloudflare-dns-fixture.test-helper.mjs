// Test-only bridge for existing in-memory HTTP-shaped DNS fixtures.
// Production scripts never import this module. Assert exact native CLI arguments.
import assert from 'node:assert/strict';

export function fakeCfFromDnsFixture(fetchImpl, zoneId) {
  return async (args, token) => {
    const [group, resource, verb, ...rest] = args;
    const option = name => { const index = args.indexOf(name); return index < 0 ? null : args[index + 1]; };
    const prefix = '/client/v4/zones/' + zoneId;
    let pathname, method = 'GET', body;
    if (group === 'zones' && resource === 'get') {
      assert.deepEqual(args, ['zones', 'get', '--zone', zoneId]);
      pathname = prefix;
    } else if (group === 'ips' && resource === 'list') {
      assert.deepEqual(args, ['ips', 'list']);
      pathname = '/client/v4/ips';
    } else {
      assert.equal(group, 'dns');
      assert.equal(resource, 'records');
      assert.equal(option('--zone'), zoneId);
      pathname = prefix + '/dns_records';
      if (verb === 'list') {
        assert.equal(args.includes('--type'), false);
        assert.ok(option('--name-exact'));
        assert.equal(option('--per-page'), '100');
        assert.ok(option('--page'));
        pathname += '?' + new URLSearchParams({name: option('--name-exact'), per_page: '100', page: option('--page')});
      } else if (verb === 'create' || verb === 'edit') {
        method = verb === 'create' ? 'POST' : 'PATCH';
        if (verb === 'edit') pathname += '/' + rest[0];
        body = option('--body');
        assert.ok(body);
      } else if (verb === 'delete') {
        assert.ok(args.includes('--force'));
        method = 'DELETE';
        pathname += '/' + rest[0];
      } else {
        throw new Error('unexpected cf command');
      }
    }
    const response = await fetchImpl('https://fixture.invalid' + pathname, {
      method, headers: { Authorization: 'Bearer ' + token }, ...(body ? {body} : {})
    });
    if (!response.ok) throw new Error('fixture failure');
    const doc = await response.json();
    const info = doc.result_info;
    const stderr = verb === 'list' && group === 'dns'
      ? 'result_info: ' + JSON.stringify({
          page: Number(option('--page')), count: doc.result.length,
          total_count: doc.result.length, total_pages: 1, ...info
        }) + '\n'
      : '';
    return { stdout: JSON.stringify(doc.result), stderr };
  };
}
