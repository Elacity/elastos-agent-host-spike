import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { boundedBytes, checkReceipt, dryAdapter, runBooking, hash, ROWS, TASKS, FILES, OFFER, MODEL, RESOURCE, main } from './a4r-booking-run.mjs';

function fixture() {
  const r = { schema: 'elastos.a4r.model-run/v1', mode: 'installed', rows: ROWS.map(name => ({ name, status: 'matched' })),
    candidate: { source_status: '', gateway_process: { listener_verified: true }, source_commit: 'a'.repeat(40), source_tree: 'b'.repeat(40), gateway_url: 'http://localhost:9000',
      runtime_sha256: hash('runtime'), model_provider_sha256: hash('provider'), agent_wasm_sha256: hash('wasm'), components_sha256: hash('components') },
    endpoint: { offer_id: OFFER, offer_resource: RESOURCE, model: MODEL, runtime_url: 'http://127.0.0.1:18080/v1/chat/completions',
      upstream: 'http://sparks:8000/v1/chat/completions', relay: 'local byte relay', key_present: false },
    agents: {}, negative: {}, audit_proof: { verified: true, sha256: hash('audit') }, egress_grants_before_success: 0,
    sparks: { new_requests: 2, authorization_header: 'absent', models: [MODEL], requests: [0, 1].map(i => ({
      method: 'POST', path: '/v1/chat/completions', authorization_present: false, body: { model: MODEL, messages: [{ content: TASKS[Object.keys(TASKS)[i]] }] }, status: 200 })) },
    provider_journal: { run_records: ['failed.json', 'a.json', 'b.json'] }, stopped_agents: [] };
  for (const [i, label] of ['agent-a', 'agent-b'].entries()) {
    const id = `agent:v2:${String(i + 1).repeat(32)}`;
    const text = i ? 'When? Where? How many?' : 'Three people plan a Friday booking in Bangkok.';
    const runId = `run:sha256:${hash(label)}`;
    const binding = { principal_id: id, capsule_id: `session-${label}`, grant_id: `grant-${label}`, request_id: `model-v1:1000:${hash(label)}` };
    const before = i ? 0 : 50176;
    r.agents[label] = { agent_id: id, root: `localhost://UsersAI/${label}/`, task_file_sha256: hash(TASKS[label]),
      model_grant_id: binding.grant_id, runtime_binding: binding,
      capability_audit: { event_type: 'capability_grant', token_id: binding.grant_id, capsule_id: binding.capsule_id }, egress_decision_id: 'decision-1',
      egress_grant: { run_id: runId, request_id: binding.request_id, decision_id: 'decision-1', expires_at_ms: 2000 },
      run: { run_id: runId, status: 'completed', output_text: text, output_sha256: hash(text), backend_report: {
        resolved_model: { status: 'reported', value: MODEL }, usage: { status: 'reported', value: { input_tokens: 10, output_tokens: 5, total_tokens: 15 } } } },
      budget: { ceiling: 100352, held_before: before, held_after: before + 50176,
        model_tokens_spent_before: before, model_tokens_spent_after: before + 50176,
        spend_audit: { event_type: 'agent.record.spend', signature: 'signed', sequence: i + 1, spent: before + 50176 } },
      written: { path: FILES[label], sha256: hash(text) } };
    r.stopped_agents.push(id);
  }
  r.provider_journal.bindings_sha256 = hash(JSON.stringify(Object.values(r.agents).map(a => a.runtime_binding)));
  for (const [name, code, dispatched, count, runs] of [
    ['no_capability_grant', 'capability_denied', false, 0, 0],
    ['no_egress_grant', 'hosted_access_pending', true, 0, 0],
    ['spending_limit', 'model_budget_exceeded', false, 2, 3],
  ]) r.negative[name] = { code, sentence: code, provider_dispatched: dispatched,
    relay_lines_before: count, relay_lines_after: count, provider_runs_before: runs, provider_runs_after: runs + Number(dispatched) };
  r.negative.no_egress_grant.run = { status: 'failed', error: { code: 'hosted_access_pending' } };
  r.negative.spending_limit.sentence = 'model_budget_exceeded: run needs 50176 tokens; 100352 of 100352 held';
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
  ['extra upstream call', r => { r.sparks.new_requests = 3; }],
  ['pending provider dispatched claimed false', r => { r.negative.no_egress_grant.provider_dispatched = false; }],
  ['negative row reached upstream', r => { r.negative.no_capability_grant.relay_lines_after = 1; }],
  ['ceiling dispatched', r => { r.negative.spending_limit.provider_runs_after++; }],
  ['wrong refusal sentence', r => { r.negative.spending_limit.sentence = 'denied'; }],
  ['missing provider failure', r => { r.negative.no_egress_grant.run.status = 'completed'; }],
  ['grant minted on approval', r => { r.egress_grants_before_success = 1; }],
  ['cross-agent binding', r => { r.agents['agent-a'].runtime_binding.principal_id = r.agents['agent-b'].agent_id; }],
  ['wrong capability token', r => { r.agents['agent-a'].capability_audit.token_id = 'another'; }],
  ['wrong egress request', r => { r.agents['agent-a'].egress_grant.request_id = 'another'; }],
  ['empty answer', r => { r.agents['agent-a'].run.output_text = ''; }],
  ['fake written answer', r => { r.agents['agent-a'].written.sha256 = hash('fallback'); }],
  ['unknown resolved model', r => { r.agents['agent-a'].run.backend_report.resolved_model.status = 'unknown'; }],
  ['zero usage', r => { r.agents['agent-a'].run.backend_report.usage.value.total_tokens = 0; }],
  ['wrong ceiling', r => { r.agents['agent-a'].budget.ceiling = 16000; }],
  ['dirty candidate', r => { r.candidate.source_status = ' M runner'; }],
  ['no spend change', r => { r.agents['agent-a'].budget.model_tokens_spent_after = 50176; }],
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
  assert.deepEqual(requests.map(request => request.body.messages[0].content), Object.values(TASKS));
  assert.throws(() => checkReceipt(r));
});

test('cleanup failure voids a completed dry-run receipt', async () => {
  const r = fixture(); r.mode = 'dry-run';
  await assert.rejects(runBooking({ row: async () => {}, sparks: async () => r.sparks,
    journal: async () => r.provider_journal, close: async () => { throw Error('stop failed'); } }, r), /stop failed/);
  assert.equal(r.result, 'FAIL');
});


test('relay body cap accepts the boundary and rejects the first excess byte', async () => {
  async function* chunks() { yield Buffer.from('abc'); yield Buffer.from('de'); }
  assert.equal((await boundedBytes(chunks(), 5, 'request')).toString(), 'abcde');
  await assert.rejects(boundedBytes(chunks(), 4, 'request'), /request exceeds byte cap/);
  await assert.rejects(boundedBytes(chunks(), 4, 'response'), /response exceeds byte cap/);
});
