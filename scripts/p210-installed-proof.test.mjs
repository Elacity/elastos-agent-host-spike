import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { ROWS, checks, publicAdapter, runProof, checkReceipt, validateInstall, refused, main } from './p210-installed-proof.mjs';

const fixture = (name, scheme = 'standin-swap', publisherDid = 'did:key:provider') => ({
  folder: `/fixtures/${name}`, signature: `/fixtures/${name}.sig.json`, cid: `b${name}`,
  scheme, publisherDid, operation: 'quote', expectedOutput: { quote: 'fixture-answer' },
});
function options() {
  return { isolated: true, provider: fixture('provider'), second: fixture('second', 'standin-swap', 'did:key:second'),
    stale: fixture('stale', 'other-swap', 'did:key:other'), update: fixture('update'),
    app: { ...fixture('app'), capsule: 'standin-swap-app', interface: 'lab.swap.app', method: 'quote',
      outsideMethod: 'outside', needResource: 'elastos://standin-swap/quote', expectedOutput: { app: 'answer' } } };
}
const candidate = () => ({ installed_version: '2.0.1-rc.1', source_commit: 'a'.repeat(40), source_tree: 'b'.repeat(40),
  runtime_sha256: 'c'.repeat(64), components_sha256: 'd'.repeat(64), runner_sha256: 'e'.repeat(64),
  source_status: '', dev_mode: false, binary: '/stable/home/elastos/bin/elastos', gateway_process: { listener_verified: true } });
const install = () => ({ ...candidate(), version: candidate().installed_version, signer_did: 'did:key:release', release_sha256: 'f'.repeat(64), key_deleted: true });

// Only transport/state is faked. Stub public routes run in process so these
// tests also work in sandboxes that prohibit listen(). Each row uses the
// production public adapter and assertion functions.
async function stub(t, fault) {
  const o = options();
  const state = { grants: {}, pending: {}, slots: new Set(), serving: false, appGrant: false, appPending: false,
    revoked: new Set(), calls: [], commands: [], restarts: 0 };
  const all = [o.provider, o.second, o.update, o.stale, o.app];
  const binding = f => ({ bundle_cid: f.cid, publisher_did: f.publisherDid, scheme: f.scheme,
    operations: ['quote'], asks: f === o.update ? ['elastos://old/x (read)', 'elastos://new/x (write)'].sort() : ['elastos://old/x (read)'], rights: [] });
  const grant = f => ({ request: binding(f), granted_by_principal_id: 'owner', proof_binding_id: 'passkey:owner', granted_at: 1,
    signed_approval: { event_type: 'provider.install.approved', signature: 'signed-fixture-approval' } });
  const remove = f => {
    delete state.grants[f.cid]; delete state.pending[f.cid];
    if (fault !== 'uninstall') state.slots.delete(f.cid);
    if (f === o.provider) state.serving = false;
  };
  const cards = () => {
    const result = Object.keys(state.pending).map(cid => {
      const f = all.find(f => f.cid === cid);
      const b = binding(f);
      const update = f === o.update;
      return { id: `provider-install-request:${cid}`, kind: 'provider_install_request', title: `${update && fault !== 'update' ? 'Update' : 'Install'} ${f.scheme}`,
        body: `Scheme: ${update ? '' : f.scheme}\nOperations: ${update ? '' : 'quote'}\nAsks: ${update ? 'elastos://new/x (write)' : 'elastos://old/x (read)'}\n${fault === 'inbox' ? 'Missing' : 'Rights'}: \nBundle CID: ${cid}`,
        action_ref: { action_id: `provider-install-approve:${cid}` }, request_binding: b };
    });
    if (state.appPending) result.push({ id: 'capability-request:app-need', kind: 'capability_request',
      body: `A capsule requests read access to ${o.app.needResource}.`, action_ref: { action_id: 'capability-approve-request:app-need' } });
    if (fault === 'restart' && state.restarts) result.push({ id: `provider-install-request:${o.provider.cid}` });
    return result;
  };
  const route = async (req, body) => {
    state.calls.push({ path: req.url, body, method: req.method });
    // Tokens must travel in the correct header, never in request JSON or URL.
    assert.ok(req.headers['x-elastos-home-token'] || req.headers.authorization);
    let status = 200, value;
    if (req.url === '/api/apps/inbox/summary') value = { notifications: { entries: cards() } };
    else if (req.url === '/api/apps/inbox/actions') {
      const action = body.action_id;
      if (action === 'capability-approve-request:app-need') { state.appGrant = true; state.appPending = false; }
      else {
        const cid = action.split(':').at(-1), f = all.find(f => f.cid === cid);
        assert.ok(f && state.pending[cid]);
        if (action.startsWith('provider-install-approve:')) {
          assert.equal(body.step_up_token, `step-up-${cid}`);
          state.grants[cid] = grant(f);
        }
        delete state.pending[cid];
      }
      value = { message: 'Install request decided.' };
    } else if (req.url === '/api/capsules/interfaces/invoke') {
      assert.equal(body.capsule, o.app.capsule); assert.equal(body.interface, o.app.interface);
      if (body.method === 'outside') { status = fault === 'app_need' ? 200 : 403; value = { code: 'ask_outside_ceiling' }; }
      else if (!state.appGrant) { state.appPending = true; status = 403; value = { code: 'capability_denied' }; }
      else value = { output: o.app.expectedOutput };
    } else if (req.url === '/api/home/provider-bundles/uninstall') {
      assert.equal(body.cid, o.provider.cid); remove(o.provider); value = { uninstalled: body.cid };
    } else if (req.url === '/api/home/publisher-trust/revoke') {
      state.revoked.add(body.did);
      all.filter(f => f.publisherDid === body.did).forEach(remove);
      value = { revoked: body.did };
    } else if (req.url.startsWith('/api/provider/standin-swap/')) {
      assert.equal(req.headers.authorization, 'Bearer private-runtime-token');
      if (!state.serving) { value = { status: 'error', code: 'provider_error', message: 'no provider for scheme: standin-swap' }; }
      else if (req.url.endsWith('/p210_undeclared_operation')) {
        value = fault === 'operation' ? { status: 'ok', message: 'operation is not declared' }
          : { status: 'error', code: 'provider_error', message: 'operation is not declared' };
      } else value = o.provider.expectedOutput;
    } else { status = 404; value = { error: 'unknown stub route' }; }
    return new Response(JSON.stringify(value), { status, headers: { 'content-type': 'application/json' } });
  };
  o.gateway = o.runtimeUrl = 'http://127.0.0.1:18080/';
  const io = {
    async identity() { return validateInstall(o, install(), candidate()); },
    credentials: () => ({ inbox: 'private-inbox-token', admin: 'private-admin-token', app: 'private-app-token', runtime: 'private-runtime-token',
      stepUp: Object.fromEntries(all.map(f => [f.cid, `step-up-${f.cid}`])) }),
    async http(url, body, headers) {
      const request = new Request(url, { method: body === undefined ? 'GET' : 'POST', headers, body: body === undefined ? undefined : JSON.stringify(body) });
      const r = await route({ url: new URL(request.url).pathname, method: request.method, headers: Object.fromEntries(request.headers) }, body === undefined ? undefined : await request.json());
      return { status: r.status, body: await r.json() };
    },
    async cli(args) {
      state.commands.push(args);
      if (args[0] === 'stage-bundle') {
        if (args[1].startsWith('/slots/')) return { code: 0, json: { cid: fault === 'clean_home' ? 'wrong-slot-cid' : o.provider.cid } };
        const f = all.find(f => f.folder === args[1]); assert.ok(f);
        if (f === o.second) return { code: 1, error: fault === 'collision' ? 'host lock held' : 'scheme already claimed by first owner' };
        assert.equal(args[2], '--signature'); assert.equal(args[3], f.signature);
        const existed = state.slots.has(f.cid); state.slots.add(f.cid);
        if (!state.grants[f.cid]) state.pending[f.cid] = binding(f);
        return { code: 0, json: { cid: f.cid, signer_did: f.publisherDid, files_written: !existed } };
      }
      assert.deepEqual(args.slice(0, 2), ['run', '--bundle']);
      const f = all.find(f => f.cid === args[2]); assert.ok(f);
      if (state.revoked.has(f.publisherDid)) return { code: 1, error: 'publisher revoked; stale approval refused' };
      if (!state.grants[f.cid]) return { code: 1, error: 'provider approval grant required' };
      if (f === o.provider) state.serving = true;
      return { code: 0, json: { cid: f.cid, started: 'provider' } };
    },
    async slots() { return [...state.slots]; },
    async slot(cid) { return { path: `/slots/${cid}`, present: state.slots.has(cid), signature: state.slots.has(cid) }; },
    async store() { return structuredClone({ grants: state.grants, pending: state.pending }); },
    async manifest(f) {
      return { provides: `elastos://${f.scheme}/*`, authority: { capabilities: [{ operations: ['quote'] }], rights: [] },
        asks: f === o.update ? [{ resource: 'elastos://old/x', actions: ['read'] }, { resource: 'elastos://new/x', actions: ['write'] }]
          : [{ resource: 'elastos://old/x', actions: ['read'] }] };
    },
    async sourceMatches() { return []; },
    async restart() { state.restarts++; state.serving = !!state.grants[o.provider.cid]; },
    async close() { state.closed = true; },
  };
  return { a: publicAdapter(o, io), o, state };
}

for (const [index, [name]] of ROWS.entries()) {
  test(`${name}: public route observations prove PASS`, async t => {
    const { a, o } = await stub(t);
    for (const [step] of ROWS.slice(0, index)) await checks[step](a, o);
    const observed = await checks[name](a, o);
    assert.ok(observed && Object.keys(observed).length);
  });
  test(`${name}: incorrect installed observation produces FAIL`, async t => {
    const { a, o } = await stub(t, name);
    const r = await runProof(a, o, { mode: 'dry-run' });
    assert.equal(r.rows[index].status, 'FAIL');
    assert.ok(r.rows[index].reason.length);
    assert.equal(r.result, 'FAIL');
    assert.equal(checkReceipt(r, { allowDryRun: true }), true);
  });
}

test('complete receipt preserves shape, candidate identity and dry-run boundary', async t => {
  const { a, o, state } = await stub(t);
  const r = await runProof(a, o, { mode: 'dry-run' });
  assert.equal(r.result, 'DRY_RUN_PASS');
  assert.deepEqual(r.rows.map(row => row.name), ROWS.map(([name]) => name));
  assert.equal(r.rows.length, 8); assert.equal(r.candidate.installed_version, install().version);
  assert.equal(r.candidate.source_commit, install().source_commit);
  assert.ok(state.closed); assert.equal(state.restarts, 1);
  assert.throws(() => checkReceipt(r), /Installed evidence/);
  for (const row of r.rows) assert.deepEqual(Object.keys(row).sort(), ['expected', 'name', 'observed', 'status']);
  const encoded = JSON.stringify(r);
  assert.ok(!encoded.includes('private-')); assert.ok(!encoded.includes('step-up-'));
  const lost = structuredClone(r); lost.rows.pop(); assert.throws(() => checkReceipt(lost, { allowDryRun: true }));
  const incomplete = structuredClone(r); delete incomplete.candidate.source_commit;
  assert.throws(() => checkReceipt(incomplete, { allowDryRun: true }));
});

test('publisher revoke uses the real route and clears all affected slots and grants', async t => {
  const { a, o, state } = await stub(t); o.revokePublisher = true;
  const r = await runProof(a, o, { mode: 'dry-run' });
  assert.equal(r.result, 'DRY_RUN_PASS');
  assert.ok(state.calls.some(c => c.path === '/api/home/publisher-trust/revoke' && c.body.did === o.provider.publisherDid));
});

for (const [label, change] of [
  ['dev Home', f => { f.dev_mode = true; }],
  ['source Home', f => { f.binary = '/repo/target/release/elastos'; }],
  ['temporary binary', f => { f.binary = '/private/tmp/home/bin/elastos'; }],
  ['dirty source', f => { f.source_status = ' M source.rs'; }],
  ['wrong binary', f => { f.runtime_sha256 = '0'.repeat(64); }],
  ['wrong components', f => { f.components_sha256 = '0'.repeat(64); }],
  ['wrong installed commit', f => { f.source_commit = '0'.repeat(40); }],
  ['wrong installed version', f => { f.installed_version = 'unknown'; }],
  ['wrong listener', f => { f.gateway_process.listener_verified = false; }],
]) test(`${label}: identity gate fails every row before any route mutation`, async t => {
  const { a, o, state } = await stub(t);
  const facts = candidate(); change(facts);
  a.identity = async () => validateInstall(o, install(), facts);
  const r = await runProof(a, o, { mode: 'dry-run' });
  assert.equal(r.result, 'FAIL'); assert.ok(r.rows.every(row => row.status === 'FAIL' && row.reason.includes('identity gate')));
  assert.equal(state.calls.length, 0); assert.equal(state.commands.length, 0); assert.ok(state.closed);
});

test('lab manifest-only fixture fails instead of claiming installed CID proof', async t => {
  const { a, o } = await stub(t); delete o.provider.signature;
  const r = await runProof(a, o, { mode: 'dry-run' });
  assert.equal(r.rows[0].status, 'FAIL'); assert.match(r.rows[0].reason, /signed CID bundle/);
});

test('missing restart ownership and absent stale fixture fail row 6', async t => {
  const { a, o } = await stub(t);
  for (const [name] of ROWS.slice(0, 5)) await checks[name](a, o);
  a.restart = async () => { throw new Error('runner-owned Home required'); };
  await assert.rejects(checks.restart(a, o), /runner-owned Home/);
  delete o.stale; await assert.rejects(checks.restart(a, o), /separate signed provider/);
});

test('cleanup failure changes final receipt to FAIL', async t => {
  const { a, o } = await stub(t); a.close = async () => { throw new Error('child still running'); };
  const r = await runProof(a, o, { mode: 'dry-run' });
  assert.equal(r.result, 'FAIL'); assert.match(r.cleanup_error, /child still running/);
});

test('404, auth errors, server errors and timeouts cannot prove a policy refusal', () => {
  for (const status of [200, 401, 404, 500, 503, 0]) assert.throws(() => refused({ status, body: 'undeclared operation' }, /undeclared/));
  assert.throws(() => refused({ status: 403, body: 'bad authentication token' }, /undeclared/));
});

test('main writes all eight FAIL rows on configuration failure', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'p210-proof-test-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'private.json'); fs.writeFileSync(file, '{}');
  const r = await main(['--config', file, '--out', path.join(dir, 'out')]);
  assert.equal(r.result, 'FAIL'); assert.equal(r.rows.length, 8);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, 'out/receipt.json'))), r);
  assert.equal(fs.statSync(path.join(dir, 'out/receipt.json')).mode & 0o777, 0o600);
});


test('generic provider HTTP 200 error envelope proves only its specific policy refusal', () => {
  assert.doesNotThrow(() => refused({ status: 200, body: { status: 'error', code: 'provider_error', message: 'operation is not declared' } }, /not declared/));
  assert.throws(() => refused({ status: 200, body: { status: 'ok', code: 'provider_error', message: 'operation is not declared' } }, /not declared/));
  assert.throws(() => refused({ status: 200, body: { status: 'error', code: 'provider_error', message: 'provider failed to start' } }, /not declared/));
});


test('main redacts reflected credentials and keeps existing receipts private', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'p210-redact-test-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const credentials = path.join(dir, 'credentials.json');
  fs.writeFileSync(credentials, JSON.stringify({ inbox: 'private-secret-value' }));
  const config = path.join(dir, 'config.json');
  fs.writeFileSync(config, JSON.stringify({ data: dir, home: dir, gateway: 'http://localhost:18080/', runtimeUrl: 'http://localhost:18081/',
    credentials, install: path.join(dir, 'private-secret-value') }));
  fs.mkdirSync(path.join(dir, 'out'));
  fs.writeFileSync(path.join(dir, 'out/receipt.json'), '{}', { mode: 0o644 });
  const r = await main(['--config', config, '--out', path.join(dir, 'out')]);
  assert.equal(r.result, 'FAIL');
  const body = fs.readFileSync(path.join(dir, 'out/receipt.json'), 'utf8');
  assert.ok(body.includes('[REDACTED]')); assert.ok(!body.includes('private-secret-value'));
  assert.equal(fs.statSync(path.join(dir, 'out/receipt.json')).mode & 0o777, 0o600);
});
