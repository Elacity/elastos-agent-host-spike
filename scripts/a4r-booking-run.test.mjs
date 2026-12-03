import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { boundedBytes, checkReceipt, dryAdapter, runBooking, hash, ROWS, TASKS, FILES, OFFER, MODEL, RESOURCE, main, startRelay, stopAgent, requireInstalledPlatform, HOSTED_REFUSAL, BOOKING_CEILING, modelTokensSpent } from './a4r-booking-run.mjs';

function fixture() {
  const r = { schema: 'elastos.a4r.model-run/v1', mode: 'installed', rows: ROWS.map(name => ({ name, status: 'matched' })),
    candidate: { platform: 'darwin', source_status: '', gateway_process: { listener_verified: true }, source_commit: 'a'.repeat(40), source_tree: 'b'.repeat(40), gateway_url: 'http://localhost:9000',
      runtime_sha256: hash('runtime'), model_provider_sha256: hash('provider'), agent_wasm_sha256: hash('wasm'), agent_manifest_sha256: hash('manifest'), components_sha256: hash('components') },
    endpoint: { offer_id: OFFER, offer_resource: RESOURCE, model: MODEL, runtime_url: 'http://127.0.0.1:18080/v1/chat/completions',
      upstream: 'http://sparks:8000/v1/chat/completions', relay: 'local byte relay', key_present: false },
    owner_principal_id: 'person:owner', agents: {}, negative: {}, audit_proof: { verified: true, sha256: hash('audit') }, egress_grants_before_success: 0,
    sparks: { new_requests: 2, authorization_header: 'absent', models: [MODEL], requests: [0, 1].map(i => ({
      method: 'POST', path: '/v1/chat/completions', authorization_present: false, body: { model: MODEL, messages: [{ content: TASKS[Object.keys(TASKS)[i]] }] }, status: 200 })) },
    provider_journal: { run_records: ['failed.json', 'a.json', 'b.json'] }, stopped_agents: [] };
  for (const [i, label] of ['agent-a', 'agent-b'].entries()) {
    const id = `agent:v2:${String(i + 1).repeat(32)}`;
    const text = i ? 'When? Where? How many?' : 'Three people plan a Friday booking in Bangkok.';
    const runId = `run:sha256:${hash(label)}`;
    const binding = { principal_id: id, capsule_id: `session-${label}`, grant_id: `grant-${label}`, request_id: `model-v1:1000:${hash(label)}` };
    const before = 0;
    r.agents[label] = { agent_id: id, root: `localhost://UsersAI/${label}/`, task_file_sha256: hash(TASKS[label]),
      model_grant_id: binding.grant_id, runtime_binding: binding,
      capability_audit: { event_type: 'capability_grant', token_id: binding.grant_id, capsule_id: binding.capsule_id, resource: RESOURCE, action: 'execute' }, egress_decision_id: 'decision-1',
      egress_grant: { run_id: runId, request_id: binding.request_id, decision_id: 'decision-1', expires_at_ms: 2000 },
      run: { run_id: runId, status: 'completed', output_text: text, output_sha256: hash(text), backend_report: {
        resolved_model: { status: 'reported', value: MODEL }, usage: { status: 'reported', value: { input_tokens: 10, output_tokens: 5, total_tokens: 15 } } } },
      budget: { ceiling: BOOKING_CEILING, held_before: before, held_after: before + 50176,
        model_tokens_spent_before: before, model_tokens_spent_after: before + 50176,
        spend_audit: { event_type: 'agent.record.spend', signature: 'signed', sequence: i + 1, spent: before + 50176 } },
      written: { path: FILES[label], sha256: hash(text) } };
    r.stopped_agents.push(id);
  }
  r.provider_journal.bindings_sha256 = hash(JSON.stringify(Object.values(r.agents).map(a => a.runtime_binding)));
  for (const [name, code, dispatched, count, runs] of [
    ['no_capability_grant', 'capability_denied', false, 0, 0],
    ['no_egress_grant', 'hosted_agent_run_refused', false, 0, 0],
    ['spending_limit', 'model_budget_exceeded', false, 2, 3],
  ]) r.negative[name] = { code, sentence: code, provider_dispatched: dispatched,
    relay_lines_before: count, relay_lines_after: count, provider_runs_before: runs, provider_runs_after: runs + Number(dispatched) };
  Object.assign(r.negative.no_egress_grant, { sentence: HOSTED_REFUSAL, model_tokens_spent_before: 0, model_tokens_spent_after: 0, model_tokens_spent_raw: null });
  r.owner_egress_probe = { status: 'failed', error: { code: 'hosted_access_pending' }, runtime_binding: { principal_id: 'person:owner' } };
  r.negative.spending_limit.sentence = 'model_budget_exceeded: run needs 50176 tokens; 50176 of 50176 held';
  return r;
}

test('a complete installed receipt passes', () => assert.equal(checkReceipt(fixture()), true));
for (const [name, mutate] of [
  ['missing row', r => r.rows.pop()], ['reordered row', r => r.rows.reverse()],
  ['failed row', r => { r.rows[3].status = 'failed'; }],
  ['dry run presented as installed', r => { r.mode = 'dry-run'; }],
  ['model key', r => { r.endpoint.key_present = true; }],
  ['wrong offer', r => { r.endpoint.offer_id = 'model:openrouter'; }],
  ['wrong model', r => { r.sparks.requests[0].body.model = 'other'; }],
  ['authorization', r => { r.sparks.requests[0].authorization_present = true; }],
  ['relay stream failed after status 200', r => { r.sparks.requests[0].error = 'relay response exceeds byte cap'; }],
  ['extra upstream call', r => { r.sparks.new_requests = 3; }],
  ['hosted refusal claims provider dispatch', r => { r.negative.no_egress_grant.provider_dispatched = true; }],
  ['negative row reached upstream', r => { r.negative.no_capability_grant.relay_lines_after = 1; }],
  ['ceiling dispatched', r => { r.negative.spending_limit.provider_runs_after++; }],
  ['wrong refusal sentence', r => { r.negative.spending_limit.sentence = 'denied'; }],
  ['missing provider failure', r => { r.owner_egress_probe.status = 'completed'; }],
  ['agent used for owner probe', r => { r.owner_egress_probe.runtime_binding.principal_id = r.agents['agent-a'].agent_id; }],
  ['hosted refusal charged tokens', r => { r.negative.no_egress_grant.model_tokens_spent_after = 50176; }],
  ['hosted refusal raw spend', r => { r.negative.no_egress_grant.model_tokens_spent_raw = 50176; }],
  ['owner probe from another person', r => { r.owner_egress_probe.runtime_binding.principal_id = 'person:other'; }],
  ['hosted gate wrong sentence', r => { r.negative.no_egress_grant.sentence = 'allowed'; }],
  ['grant minted on approval', r => { r.egress_grants_before_success = 1; }],
  ['cross-agent binding', r => { r.agents['agent-a'].runtime_binding.principal_id = r.agents['agent-b'].agent_id; }],
  ['wrong capability token', r => { r.agents['agent-a'].capability_audit.token_id = 'another'; }],
  ['wrong capability resource', r => { r.agents['agent-a'].capability_audit.resource = 'elastos://other'; }],
  ['wrong capability action', r => { r.agents['agent-a'].capability_audit.action = 'read'; }],
  ['wrong egress request', r => { r.agents['agent-a'].egress_grant.request_id = 'another'; }],
  ['empty answer', r => { r.agents['agent-a'].run.output_text = ''; }],
  ['fake written answer', r => { r.agents['agent-a'].written.sha256 = hash('fallback'); }],
  ['unknown resolved model', r => { r.agents['agent-a'].run.backend_report.resolved_model.status = 'unknown'; }],
  ['zero usage', r => { r.agents['agent-a'].run.backend_report.usage.value.total_tokens = 0; }],
  ['wrong ceiling', r => { r.agents['agent-a'].budget.ceiling = 16000; }],
  ['Linux installed claim', r => { r.candidate.platform = 'linux'; }],
  ['missing installed platform', r => { delete r.candidate.platform; }],
  ['dirty candidate', r => { r.candidate.source_status = ' M runner'; }],
  ['no spend change', r => { r.agents['agent-a'].budget.model_tokens_spent_after = 0; }],
  ['unsigned spend', r => { r.agents['agent-a'].budget.spend_audit.signature = ''; }],
  ['wrong output path', r => { r.agents['agent-b'].written.path = 'Documents/note.txt'; }],
  ['missing stop', r => r.stopped_agents.pop()],
  ['extra run', r => r.provider_journal.run_records.push('extra.json')],
  ['wrong journal digest', r => { r.provider_journal.bindings_sha256 = hash('fake'); }],
]) test(`receipt refuses ${name}`, () => { const r = fixture(); mutate(r); assert.throws(() => checkReceipt(r)); });

test('controller closes adapter and keeps failure when a row fails', async () => {
  let closed = false;
  const r = fixture();
  await assert.rejects(runBooking({ row: async name => { if (name === 'no_capability_grant') throw Error('wrong observation'); },
    close: async () => { closed = true; } }, r), /wrong observation/);
  assert.equal(closed, true); assert.equal(r.result, 'FAIL');
  assert.equal(r.rows.at(-1).name, 'no_capability_grant');
});

test('dry-run full row sequence uses a test-owned OpenAI HTTP server', async t => {
  const observed = [];
  const server = http.createServer(async (req, res) => {
    assert.equal(req.headers.authorization, undefined);
    res.setHeader('content-type', 'application/json');
    if (req.url === '/v1/models') return res.end(JSON.stringify({ data: [{ id: MODEL }] }));
    const chunks = []; for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks)); observed.push(body);
    const content = observed.length === 1 ? 'Three people plan a Friday booking in Bangkok.' : 'When? Where? How many?';
    res.end(JSON.stringify({ id: `chat-${observed.length}`, object: 'chat.completion', model: MODEL,
      choices: [{ message: { role: 'assistant', content }, finish_reason: 'stop' }],
      usage: { prompt_tokens: 30, completion_tokens: 15, total_tokens: 45 } }));
  });
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  t.after(() => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'a4r-booking-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  await main(['--dry-run', '--out', dir, '--model-url', `http://127.0.0.1:${server.address().port}/v1/chat/completions`]);
  const receipt = JSON.parse(fs.readFileSync(path.join(dir, 'receipt.json')));
  assert.equal(receipt.result, 'DRY_RUN_PASS');
  assert.equal(checkReceipt(receipt, { allowDryRun: true }), true);
  assert.deepEqual(observed.map(body => body.messages[0].content), Object.values(TASKS));
  assert.deepEqual(receipt.rows.map(row => row.name), ROWS);
  assert.throws(() => checkReceipt(receipt));
});

// Covers the same controller when the host sandbox cannot bind a socket.
// This transport is explicitly injected; CLI dry-run always uses real HTTP.
test('dry controller exercises all rows with an injected HTTP transport', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'a4r-controller-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const requests = [];
  const url = 'http://127.0.0.1:18080/v1/chat/completions';
  const adapter = await dryAdapter(url, dir, {
    relayFactory: async () => ({ url, requests, close: async () => {} }),
    request: async (url, init) => {
      if (new URL(url).pathname === '/v1/models') return Response.json({ data: [{ id: MODEL }] });
      const body = JSON.parse(init.body);
      requests.push({ method: init.method, path: '/v1/chat/completions', body, authorization_present: false, status: 200 });
      return Response.json({ model: MODEL, choices: [{ message: { content: requests.length === 1 ? 'A useful summary.' : 'When? Where? How many?' } }],
        usage: { prompt_tokens: 20, completion_tokens: 10, total_tokens: 30 } });
    },
  });
  const r = fixture(); r.mode = 'dry-run'; r.endpoint = adapter.endpoint;
  await runBooking(adapter, r);
  assert.equal(r.result, 'DRY_RUN_PASS');
  assert.deepEqual(r.rows.map(row => row.name), ROWS);
  assert.equal(requests.length, 2);
  assert.ok(adapter.routeCalls.some(call => call.body?.action_id === 'capability-deny-request:agent:dry-model'));
  assert.ok(adapter.routeCalls.some(call => call.body?.action_id === 'model-egress-approve:dry-decision'));
  assert.equal(adapter.routeCalls.filter(call => call.route === '/api/apps/system/agents/document').length, 4);
  const probes = adapter.routeCalls.filter(call => call.route === '/api/provider/model/runs_create');
  assert.equal(probes.length, 1);
  assert.equal(probes[0].body.offer_id, OFFER);
  assert.equal(probes[0].body.operation, 'text.generate');
  assert.equal(r.owner_egress_probe.error.code, 'hosted_access_pending');
  assert.equal(r.negative.no_egress_grant.model_tokens_spent_raw, null);
  assert.equal(r.negative.no_egress_grant.model_tokens_spent_after, 0);
  assert.deepEqual(requests.map(request => request.body.messages[0].content), Object.values(TASKS));
  assert.throws(() => checkReceipt(r));
});

test('cleanup failure voids a completed dry-run receipt', async () => {
  const r = fixture(); r.mode = 'dry-run';
  await assert.rejects(runBooking({ row: async name => { if (fixture().negative[name]) r.negative[name] = fixture().negative[name]; }, sparks: async () => r.sparks,
    journal: async () => r.provider_journal, close: async () => { throw Error('stop failed'); } }, r), /stop failed/);
  assert.equal(r.result, 'FAIL');
});


test('relay body cap accepts the boundary and rejects the first excess byte', async () => {
  async function* chunks() { yield Buffer.from('abc'); yield Buffer.from('de'); }
  assert.equal((await boundedBytes(chunks(), 5, 'request')).toString(), 'abcde');
  await assert.rejects(boundedBytes(chunks(), 4, 'request'), /request exceeds byte cap/);
  await assert.rejects(boundedBytes(chunks(), 4, 'response'), /response exceeds byte cap/);
});


test('row failure keeps its cause when cleanup also fails', async () => {
  const r = fixture();
  await assert.rejects(runBooking({ row: async () => { throw Error('seed task refused'); },
    close: async () => { throw Error('cleanup also refused'); } }, r), /seed task refused/);
  assert.match(r.error, /seed task refused/);
  assert.match(r.cleanup_error, /cleanup also refused/);
  assert.equal(r.rows[0].status, 'failed');
  assert.equal(r.result, 'FAIL');
});

test('stop accepts only named terminal refusals and checks session state', async () => {
  const agent = { agent_id: 'agent:v2:test', sessions: ['owned-session'] };
  for (const code of ['agent_no_session', 'agent_already_stopped']) {
    let checks = 0;
    await stopAgent(async () => ({ status: 409, json: { code } }), async () => {
      checks++;
      return { capsules: [{ session_id: 'owned-session', status: 'stopped' }] };
    }, agent);
    assert.equal(checks, 1);
  }
  for (const reply of [{ status: 409, json: { code: 'agent_record_unavailable' } },
    { status: 403 }, { status: 500 }]) {
    await assert.rejects(stopAgent(async () => reply, async () => { throw Error('unexpected list'); }, agent), /stop refused/);
  }
  let checks = 0;
  await stopAgent(async () => ({ status: 202 }), async () => ({
    capsules: [{ session_id: 'owned-session', status: ++checks === 1 ? 'running' : 'stopped' }],
  }), agent);
  assert.equal(checks, 2);
});

test('a stored agent with no model_tokens_spent spent zero tokens', () => {
  const absent = { record: { principal_id: `agent:v2:${'1'.repeat(32)}` }, active: true };
  assert.equal(Object.hasOwn(absent, 'model_tokens_spent'), false);
  const reading = modelTokensSpent(absent);
  assert.equal(reading.raw, null);
  assert.equal(reading.spent, 0);
  const explicit = modelTokensSpent({ model_tokens_spent: 0 });
  assert.equal(explicit.raw, 0);
  assert.equal(explicit.spent, 0);
  const charged = modelTokensSpent({ model_tokens_spent: 50176 });
  assert.equal(charged.raw, 50176);
  assert.equal(charged.spent, 50176);
  assert.notEqual(charged.spent, 0);
});

test('installed hosted acceptance is explicitly macOS only', () => {
  requireInstalledPlatform('darwin');
  for (const platform of ['linux', 'win32']) assert.throws(() => requireInstalledPlatform(platform), /requires macOS/);
});

test('booking offer and manifest use the hosted gate and the same digest', () => {
  assert.match(OFFER, /^model:hosted-[a-f0-9]{32}$/);
  assert.equal(RESOURCE, `elastos://model/offers/sha256/${hash(OFFER)}/runs`);
  const manifest = JSON.parse(fs.readFileSync(new URL('../examples/agent-host/capsule.json', import.meta.url)));
  assert.deepEqual(manifest.asks[7], { resource: RESOURCE, actions: ['execute'] });
  assert.equal(manifest.resources.model_tokens, 100352, 'general ceiling stays unchanged');
});

test('dry document route permits inactive owners and enforces document policy', async () => {
  const url = 'http://127.0.0.1:18080/v1/chat/completions';
  const adapter = await dryAdapter(url, '', {
    relayFactory: async () => ({ url, requests: [], close: async () => {} }),
    request: async () => Response.json({ data: [{ id: MODEL }] }),
  });
  try {
    await adapter.row('owner_and_agents', {});
    const agent = adapter.agentRecords['agent-a'];
    assert.equal(agent.active, false);
    await adapter.routes.document(agent.agent_id, 'Documents/task.txt', 'inactive task');
    for (const active of [true, false]) {
      agent.active = active;
      assert.equal((await adapter.routes.document(agent.agent_id, 'Documents/task.txt')).content, 'inactive task');
    }
    for (const file of ['Documents/..', 'Documents/sub/task.txt', 'Documents/%2e', '.AppData/private', `Documents/${'é'.repeat(128)}`]) {
      await assert.rejects(adapter.routes.document(agent.agent_id, file, 'bad'));
    }
    await assert.rejects(adapter.routes.document(agent.agent_id, 'Documents/output.txt', 'bad'));
    await assert.rejects(adapter.routes.document(agent.agent_id, 'Documents/task.txt', 'x'.repeat(16385)));
    await assert.rejects(adapter.routes.document(agent.agent_id, 'Documents/missing.txt'));
    agent.retired = true;
    await assert.rejects(adapter.routes.document(agent.agent_id, 'Documents/task.txt'), /non-retired/);
  } finally { await adapter.close(); }
});

test('relay streams SSE content and usage before upstream completion', async t => {
  let release;
  const finish = new Promise(resolve => { release = resolve; });
  const first = 'data: {"choices":[{"delta":{"content":"hello"}}]}\n\n';
  const last = 'data: {"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}\n\ndata: [DONE]\n\n';
  const upstream = http.createServer(async (req, res) => {
    for await (const chunk of req) { /* drain request */ }
    res.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8' });
    res.write(first);
    await finish;
    res.end(last);
  });
  t.after(() => { release(); upstream.close(); upstream.closeAllConnections(); });
  await new Promise((resolve, reject) => { upstream.once('error', reject); upstream.listen(0, '127.0.0.1', resolve); });
  const relay = await startRelay(`http://127.0.0.1:${upstream.address().port}/v1/chat/completions`);
  t.after(relay.close);
  const response = await fetch(relay.url, { method: 'POST', body: JSON.stringify({ model: MODEL, stream: true }),
    signal: AbortSignal.timeout(5000) });
  assert.equal(response.headers.get('content-type'), 'text/event-stream; charset=utf-8');
  const reader = response.body.getReader();
  const chunk = await reader.read();
  assert.equal(Buffer.from(chunk.value).toString(), first, 'first event arrives while upstream waits');
  release();
  let tail = '';
  for (;;) { const chunk = await reader.read(); if (chunk.done) break; tail += Buffer.from(chunk.value).toString(); }
  assert.equal(tail, last);
  assert.equal(relay.requests[0].body.stream, true);
  assert.equal(relay.requests[0].error, undefined);
});
