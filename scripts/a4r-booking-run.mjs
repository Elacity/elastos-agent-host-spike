#!/usr/bin/env node
// A dry run exercises the controller with a fake Runtime and an HTTP model.
// Only installed mode can produce a real acceptance receipt.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import { once } from 'node:events';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { agentIdV2 } from './a15r-installed-journey.mjs';
import { gatewayOwnsListener } from './a15r-installed-journey-proof.mjs';

export const OFFER = 'model:hosted-f574ed93bde0d6ba918744f8261a6d28';
export const MODEL = 'deepseek-v4.1-flash';
export const RESOURCE = `elastos://model/offers/sha256/${hash(OFFER)}/runs`;
export const TASKS = {
  'agent-a': 'Summarise the two-turn conversation after the system head in one short paragraph. Return only one short paragraph under 120 characters.',
  'agent-b': 'List the three questions the owner must answer before booking. Return only three short questions under 120 characters total.',
};
export const FILES = { 'agent-a': 'Documents/session-summary.txt', 'agent-b': 'Documents/booking-questions.txt' };
export const ROWS = ['owner_and_agents', 'seed_tasks', 'activate_a', 'no_capability_grant',
  'no_egress_grant', 'approve_egress', 'task_a', 'task_b', 'spending_limit', 'stop_agents'];
export function hash(bytes) { return crypto.createHash('sha256').update(bytes).digest('hex'); }
const read = file => JSON.parse(fs.readFileSync(file, 'utf8'));
const write = (file, value) => fs.writeFileSync(file, JSON.stringify(value, null, 2) + '\n', { mode: 0o600 });
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const nonempty = value => typeof value === 'string' && value.trim().length > 0;
const digest = value => /^[a-f0-9]{64}$/.test(value || '');

// This is the success gate, shared by both modes. It never fills missing evidence.
export function checkReceipt(r, { allowDryRun = false } = {}) {
  assert.equal(r.schema, 'elastos.a4r.model-run/v1');
  assert.ok(r.mode === 'installed' || (allowDryRun && r.mode === 'dry-run'), 'installed evidence required');
  assert.deepEqual(r.rows.map(row => row.name), ROWS);
  assert.ok(r.rows.every(row => row.status === 'matched'), 'every observed row must match');
  assert.equal(r.endpoint.offer_id, OFFER);
  assert.equal(r.endpoint.offer_resource, RESOURCE);
  assert.equal(r.endpoint.model, MODEL);
  assert.equal(r.endpoint.key_present, false);
  const url = new URL(r.endpoint.runtime_url);
  assert.equal(url.hostname, '127.0.0.1');
  assert.equal(url.pathname, '/v1/chat/completions');
  assert.equal(url.protocol, 'http:');
  assert.ok(!url.username && !url.password && !url.search && !url.hash);
  assert.ok(nonempty(r.endpoint.relay) && nonempty(r.endpoint.upstream));
  for (const name of ['runtime_sha256', 'model_provider_sha256', 'agent_wasm_sha256', 'agent_manifest_sha256', 'components_sha256']) {
    assert.ok(digest(r.candidate[name]), name);
  }
  for (const name of ['source_commit', 'source_tree']) assert.match(r.candidate[name], /^[0-9a-f]{40}$/);
  assert.ok(nonempty(r.candidate.gateway_url));
  if (r.mode === 'installed') {
    assert.equal(r.candidate.source_status, '', 'clean source required');
    requireInstalledPlatform(r.candidate.platform);
  }
  assert.equal(r.sparks.new_requests, 2);
  assert.equal(r.sparks.authorization_header, 'absent');
  assert.ok(r.sparks.models.includes(MODEL));
  assert.equal(r.sparks.requests.length, 2);
  assert.deepEqual(Object.keys(r.agents).sort(), ['agent-a', 'agent-b']);
  for (const request of r.sparks.requests) {
    assert.equal(request.method, 'POST');
    assert.equal(request.path, '/v1/chat/completions');
    assert.equal(request.authorization_present, false);
    assert.equal(request.body.model, MODEL);
    assert.equal(request.status, 200);
    assert.equal(request.error, undefined, 'relay response completed within its cap');
  }
  assert.notEqual(r.agents['agent-a'].agent_id, r.agents['agent-b'].agent_id);
  assert.notEqual(r.agents['agent-a'].root, r.agents['agent-b'].root);
  const bindings = [];
  for (const [label, agent] of Object.entries(r.agents)) {
    assert.ok(Object.hasOwn(TASKS, label));
    assert.ok(agentIdV2(agent.agent_id));
    assert.ok(nonempty(agent.root));
    assert.equal(agent.task_file_sha256, hash(TASKS[label]));
    const run = agent.run;
    assert.equal(run.status, 'completed');
    assert.ok(nonempty(run.output_text));
    assert.equal(run.output_sha256, hash(run.output_text));
    assert.equal(run.backend_report.resolved_model.status, 'reported');
    assert.equal(run.backend_report.resolved_model.value, MODEL);
    const usage = run.backend_report.usage;
    assert.equal(usage.status, 'reported');
    for (const field of ['input_tokens', 'output_tokens', 'total_tokens']) {
      assert.ok(Number.isSafeInteger(usage.value[field]) && usage.value[field] > 0);
    }
    assert.equal(usage.value.total_tokens, usage.value.input_tokens + usage.value.output_tokens);
    const binding = agent.runtime_binding;
    assert.equal(binding.principal_id, agent.agent_id);
    assert.equal(binding.grant_id, agent.model_grant_id);
    assert.ok(nonempty(binding.grant_id));
    assert.match(binding.request_id, /^model-v1:\d+:[a-f0-9]+$/);
    assert.equal(agent.egress_grant.run_id, run.run_id);
    assert.equal(agent.egress_grant.request_id, binding.request_id);
    assert.equal(agent.egress_grant.decision_id, agent.egress_decision_id);
    assert.ok(agent.egress_grant.expires_at_ms > 0);
    assert.equal(agent.capability_audit.token_id, binding.grant_id);
    assert.equal(agent.capability_audit.event_type, 'capability_grant');
    assert.equal(agent.capability_audit.capsule_id, binding.capsule_id);
    assert.equal(agent.capability_audit.resource, RESOURCE);
    assert.equal(agent.capability_audit.action, 'execute');
    const request = r.sparks.requests[label === 'agent-a' ? 0 : 1];
    assert.ok(request.body.messages.some(message => typeof message.content === 'string' && message.content.includes(TASKS[label])), 'upstream received this agent task');
    assert.equal(agent.written.path, FILES[label]);
    assert.equal(agent.written.sha256, run.output_sha256);
    const budget = agent.budget;
    assert.equal(budget.ceiling, BOOKING_CEILING);
    assert.equal(budget.held_before, 0);
    assert.equal(budget.held_after, 50176);
    assert.equal(budget.model_tokens_spent_before, budget.held_before);
    assert.equal(budget.model_tokens_spent_after, budget.held_after);
    assert.equal(budget.held_after - budget.held_before, 50176);
    assert.equal(budget.model_tokens_spent_after - budget.model_tokens_spent_before, 50176);
    assert.equal(budget.spend_audit.event_type, 'agent.record.spend');
    assert.ok(nonempty(budget.spend_audit.signature));
    assert.equal(budget.spend_audit.spent, budget.model_tokens_spent_after);
    assert.ok(budget.spend_audit.sequence > 0);
    bindings.push(binding);
  }
  assert.equal(r.agents['agent-a'].egress_decision_id, r.agents['agent-b'].egress_decision_id);
  assert.notEqual(r.agents['agent-a'].run.run_id, r.agents['agent-b'].run.run_id);
  assert.notEqual(bindings[0].request_id, bindings[1].request_id);
  assert.equal(r.provider_journal.bindings_sha256, hash(JSON.stringify(bindings)));
  assert.equal(r.provider_journal.run_records.length, 3, 'one failed and two completed provider runs');
  for (const [name, code, dispatch, count] of [
    ['no_capability_grant', 'capability_denied', false, 0],
    ['no_egress_grant', 'hosted_agent_run_refused', false, 0],
    ['spending_limit', 'model_budget_exceeded', false, 2],
  ]) {
    const row = r.negative[name];
    assert.equal(row.code, code);
    assert.ok(nonempty(row.sentence));
    assert.equal(row.provider_dispatched, dispatch);
    assert.equal(row.relay_lines_before, count);
    assert.equal(row.relay_lines_after, count);
    assert.equal(row.provider_runs_after - row.provider_runs_before, dispatch ? 1 : 0);
  }
  assert.match(r.negative.no_capability_grant.sentence, /capability_denied|no model grant/);
  assert.equal(r.negative.no_capability_grant.provider_runs_before, 0);
  assert.equal(r.negative.no_egress_grant.provider_runs_before, 0);
  assert.equal(r.negative.spending_limit.provider_runs_before, 3);
  assert.equal(r.negative.no_egress_grant.sentence, HOSTED_REFUSAL);
  assert.equal(r.owner_egress_probe.status, 'failed');
  assert.equal(r.owner_egress_probe.error.code, 'hosted_access_pending');
  assert.ok(nonempty(r.owner_principal_id));
  assert.equal(r.owner_egress_probe.runtime_binding.principal_id, r.owner_principal_id);
  assert.equal(r.negative.no_egress_grant.model_tokens_spent_before, 0);
  assert.equal(r.negative.no_egress_grant.model_tokens_spent_after, 0);
  const spentRaw = r.negative.no_egress_grant.model_tokens_spent_raw;
  assert.ok(spentRaw === null || spentRaw === 0, 'raw model_tokens_spent');
  assert.ok(!Object.values(r.agents).some(a => a.agent_id === r.owner_egress_probe.runtime_binding.principal_id));
  assert.equal(r.negative.spending_limit.sentence,
    'model_budget_exceeded: run needs 50176 tokens; 50176 of 50176 held');
  if (r.mode === 'installed') {
    assert.equal(r.audit_proof.verified, true); assert.ok(digest(r.audit_proof.sha256));
    assert.equal(r.candidate.gateway_process.listener_verified, true);
  }
  assert.equal(r.egress_grants_before_success, 0);
  assert.equal(r.stopped_agents.length, 2);
  assert.deepEqual([...r.stopped_agents].sort(), Object.values(r.agents).map(a => a.agent_id).sort());
  return true;
}

// The adapter supplies observations. Only this controller sets row verdicts.
export async function runBooking(adapter, receipt) {
  receipt.rows = [];
  receipt.negative = {};
  try {
    for (const name of ROWS) {
      await adapter.row(name, receipt);
      receipt.rows.push({ name, status: 'matched' });
    }
    receipt.sparks = await adapter.sparks();
    receipt.provider_journal = await adapter.journal(receipt);
    checkReceipt(receipt, { allowDryRun: receipt.mode === 'dry-run' });
    receipt.result = receipt.mode === 'dry-run' ? 'DRY_RUN_PASS' : 'PASS';
  } catch (error) {
    receipt.result = 'FAIL';
    receipt.error = String(error.stack || error);
    receipt.rows.push({ name: ROWS[receipt.rows.length] || 'receipt_checks', status: 'failed' });
    throw error;
  } finally {
    try { await adapter.close(); }
    catch (error) {
      receipt.result = 'FAIL';
      receipt.cleanup_error = String(error.stack || error);
      if (!receipt.error) { receipt.error = receipt.cleanup_error; throw error; }
    }
  }
  return receipt;
}

export async function boundedBytes(stream, limit, label) {
  const chunks = [];
  let size = 0;
  for await (const chunk of stream) {
    size += chunk.length;
    assert.ok(size <= limit, `${label} exceeds byte cap`);
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

// Runtime sends the body to this relay. The relay records headers and bodies,
// forwards bytes unchanged, and owns the exact counters used by all rows.
export async function startRelay(upstream, requests = [], port = 0, observe = () => {}) {
  const target = new URL(upstream);
  assert.ok(['http:', 'https:'].includes(target.protocol));
  assert.equal(target.pathname, '/v1/chat/completions');
  assert.ok(!target.username && !target.password && !target.search && !target.hash);
  const server = http.createServer(async (req, res) => {
    let record;
    const abort = new AbortController();
    res.once('close', () => abort.abort());
    try {
      const bytes = await boundedBytes(req, 128 * 1024, 'relay request');
      assert.ok(['/v1/models', '/v1/chat/completions'].includes(req.url));
      const headers = { 'content-type': 'application/json' };
      // Fail before forwarding a credential. Its presence remains in evidence.
      if (req.method === 'POST') {
        record = { method: req.method, path: req.url, authorization_present: req.headers.authorization !== undefined,
          body: JSON.parse(bytes), body_sha256: hash(bytes), status: 0 };
        requests.push(record);
        assert.equal(record.authorization_present, false);
        await observe(record);
      }
      const response = await fetch(new URL(req.url, target.origin), {
        method: req.method, headers, body: req.method === 'POST' ? bytes : undefined,
        redirect: 'error', signal: AbortSignal.any([AbortSignal.timeout(130000), abort.signal]),
      });
      if (record) record.status = response.status;
      res.writeHead(response.status, { 'content-type': response.headers.get('content-type') || 'application/octet-stream' });
      let size = 0;
      for await (const chunk of response.body) {
        size += chunk.length;
        assert.ok(size <= 256 * 1024, 'relay response exceeds byte cap');
        if (!res.write(chunk)) await once(res, 'drain', { signal: abort.signal });
      }
      res.end();
    } catch (error) {
      if (record) record.error = error.message;
      if (res.headersSent) res.destroy();
      else { res.writeHead(502); res.end(JSON.stringify({ error: error.message })); }
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject); server.listen(port, '127.0.0.1', resolve);
  });
  return { url: `http://127.0.0.1:${server.address().port}/v1/chat/completions`, requests,
    close: () => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }) };
}

export async function stopAgent(call, list, agent) {
  const reply = await call('/api/apps/system/agents/stop', { agent_id: agent.agent_id });
  const ended = reply.status === 409 && ['agent_no_session', 'agent_already_stopped'].includes(reply.json?.code);
  assert.ok([200, 202].includes(reply.status) || ended, `stop refused: ${reply.status} ${reply.text}`);
  await waitFor(async () => {
    const rows = (await list()).capsules;
    return !rows.some(row => (agent.sessions || []).includes(row.session_id)
      && ['starting', 'running', 'stopping'].includes(row.status));
  }, 'agent stopped');
}

export const HOSTED_REFUSAL = "An agent's hosted run needs its stored owner to be an admin with a current approval of this offer.";
export const BOOKING_CEILING = 50176;

// A zero total is omitted from the agent file. Absent means zero. A present
// value is returned as stored, so a real spend cannot be read as zero.
export function modelTokensSpent(agent) {
  if (!Object.hasOwn(agent, 'model_tokens_spent')) return { raw: null, spent: 0 };
  const raw = agent.model_tokens_spent;
  return { raw, spent: raw };
}

export function requireInstalledPlatform(platform) {
  assert.equal(platform, 'darwin', 'A4-R installed hosted egress requires macOS; Linux acceptance is unavailable');
}

// The installed and fake controllers share these route contracts.
export function bookingRoutes(api) {
  const action = card => api('/api/apps/inbox/actions', {
    action_id: card.action_ref.action_id, request_binding: card.request_binding || null,
  });
  return {
    ownerProbe: () => api('/api/provider/model/runs_create', {
      offer_id: OFFER, operation: 'text.generate', request_id: `model-v1:${Date.now()}:${crypto.randomBytes(16).toString('hex')}`,
      input: { schema: 'elastos.model.input.text/v1', prompt: 'Request owner egress approval.' },
    }),
    summary: () => api('/api/apps/inbox/summary'),
    deny: card => action({ ...card, action_ref: { ...card.action_ref,
      action_id: card.action_ref.action_id.replace('capability-approve-request:', 'capability-deny-request:') } }),
    approveEgress: route => action({ action_ref: { action_id: `model-egress-approve:${route.id}` } }),
    document: (agent, file, content) => api('/api/apps/system/agents/document', {
      agent_id: agent, path: file, ...(content === undefined ? {} : { content }),
    }),
  };
}

export async function dryAdapter(modelUrl, out, { relayFactory = startRelay, request = fetch } = {}) {
  const relay = await relayFactory(modelUrl);
  let models;
  try {
    const response = await request(new URL('/v1/models', relay.url), { signal: AbortSignal.timeout(10000) });
    assert.equal(response.status, 200);
    models = await response.json();
    assert.ok(models.data.some(model => model.id === MODEL));
  } catch (error) { await relay.close(); throw error; }
  const agents = {};
  const runs = [];
  let approved = false;
  let grants = 0;
  const documents = new Map();
  const routeCalls = [];
  let denied = false;
  const routes = bookingRoutes(async (route, body) => {
    routeCalls.push({ route, body });
    if (route === '/api/provider/model/runs_create') {
      assert.equal(approved, false);
      assert.equal(body.offer_id, OFFER);
      assert.equal(body.operation, 'text.generate');
      assert.match(body.request_id, /^model-v1:\d+:[a-f0-9]{32}$/);
      assert.deepEqual(body.input, { schema: 'elastos.model.input.text/v1', prompt: 'Request owner egress approval.' });
      const run = { run_id: `run:sha256:${hash(body.request_id)}`, status: 'failed',
        error: { code: 'hosted_access_pending' }, runtime_binding: { principal_id: 'person:dry-owner' } };
      runs.push(run);
      return { data: { run_id: run.run_id } };
    }
    if (route === '/api/apps/system/agents/document') {
      const agent = Object.values(agents).find(a => a.agent_id === body.agent_id);
      assert.ok(agent && !agent.retired, 'owned non-retired agent required');
      assert.match(body.path, /^Documents\/[^/\\%:\x00]{1,255}$/);
      assert.ok(Buffer.byteLength(body.path.slice('Documents/'.length)) <= 255);
      assert.ok(!['Documents/.', 'Documents/..'].includes(body.path));
      const key = `${body.agent_id}/${body.path}`;
      if (Object.hasOwn(body, 'content')) {
        assert.equal(body.path, 'Documents/task.txt');
        assert.ok(Buffer.byteLength(body.content) <= 16 * 1024);
        documents.set(key, body.content);
      }
      assert.ok(documents.has(key), 'protected document exists');
      assert.ok(Buffer.byteLength(documents.get(key)) <= 64 * 1024);
      return { path: body.path, content: documents.get(key) };
    }
    if (route === '/api/apps/inbox/summary') return {
      notifications: { entries: [{ body: RESOURCE, request_binding: { request_id: 'dry-model' },
        action_ref: { action_id: 'capability-approve-request:agent:dry-model' } }] },
      hosted_routes: approved ? [] : [{ id: 'dry-decision', status: 'pending' }],
    };
    if (route === '/api/apps/inbox/actions') {
      if (body.action_id === 'capability-deny-request:agent:dry-model') {
        assert.deepEqual(body.request_binding, { request_id: 'dry-model' }); denied = true;
      } else {
        assert.equal(body.action_id, 'model-egress-approve:dry-decision'); approved = true;
      }
      return { status: 'ok' };
    }
    throw Error(`unmounted fake Runtime route: ${route}`);
  });

  const negative = (code, sentence, before, dispatched, run) => ({ code, sentence,
    provider_dispatched: dispatched, relay_lines_before: before, relay_lines_after: relay.requests.length,
    provider_runs_before: runs.length - (dispatched ? 1 : 0), provider_runs_after: runs.length, ...(run ? { run } : {}) });
  return {
    routeCalls, routes, agentRecords: agents,
    endpoint: { offer_id: OFFER, offer_resource: RESOURCE, model: MODEL, runtime_url: relay.url,
      upstream: modelUrl, relay: 'runner HTTP byte relay (dry-run)', key_present: false },
    async row(name, r) {
      if (name === 'owner_and_agents') {
        r.owner_principal_id = 'person:dry-owner';
        for (const [i, label] of ['agent-a', 'agent-b'].entries()) {
          agents[label] = { agent_id: `agent:v2:${String(i + 1).repeat(32)}`, root: `localhost://UsersAI/dry-${label}/`, spent: 0, active: false, retired: false };
        }
      } else if (name === 'seed_tasks') {
        for (const label of Object.keys(agents)) {
          const seeded = await routes.document(agents[label].agent_id, 'Documents/task.txt', TASKS[label]);
          assert.equal(seeded.content, TASKS[label]);
        }
      } else if (name === 'activate_a') {
        agents['agent-a'].active = true;
      } else if (name === 'no_capability_grant') {
        await routes.deny((await routes.summary()).notifications.entries[0]);
        assert.equal(denied, true);
        r.negative[name] = negative('capability_denied', 'no model grant', 0, false);
      } else if (name === 'no_egress_grant') {
        assert.equal(approved, false);
        const reading = modelTokensSpent(agents['agent-a']);
        r.negative[name] = { ...negative('hosted_agent_run_refused', HOSTED_REFUSAL, 0, false),
          model_tokens_spent_before: 0, model_tokens_spent_after: reading.spent,
          model_tokens_spent_raw: reading.raw };
        assert.equal(reading.spent, 0);
        const probe = await routes.ownerProbe();
        r.owner_egress_probe = runs.find(run => run.run_id === probe.data.run_id);
        assert.ok(r.owner_egress_probe);
      } else if (name === 'approve_egress') {
        await routes.approveEgress((await routes.summary()).hosted_routes[0]);
        r.egress_grants_before_success = grants;
      } else if (name === 'task_a' || name === 'task_b') {
        assert.equal(approved, true);
        const label = name === 'task_a' ? 'agent-a' : 'agent-b';
        const a = agents[label];
        const before = a.spent;
        assert.ok(before + 50176 <= BOOKING_CEILING);
        a.active = true;
        const response = await request(relay.url, { method: 'POST', headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ model: MODEL, messages: [{ role: 'user', content: TASKS[label] }], max_tokens: 16384 }) });
        assert.equal(response.status, 200);
        const answer = await response.json();
        const text = answer.choices[0].message.content.trim();
        assert.ok(nonempty(text));
        const report = { resolved_model: { status: 'reported', value: answer.model },
          usage: { status: 'reported', value: { input_tokens: answer.usage.prompt_tokens,
            output_tokens: answer.usage.completion_tokens, total_tokens: answer.usage.total_tokens } } };
        a.spent += 50176;
        const runId = `run:sha256:${hash(label)}`;
        const binding = { principal_id: a.agent_id, capsule_id: `dry-session-${label}`, grant_id: `dry-grant-${label}`, request_id: `model-v1:${Date.now()}:${hash(label)}` };
        documents.set(`${a.agent_id}/${FILES[label]}`, text);
        const written = await routes.document(a.agent_id, FILES[label]);
        const run = { run_id: runId, status: 'completed', output_text: text, output_sha256: hash(text), backend_report: report };
        runs.push(run); grants++;
        r.agents ||= {};
        r.agents[label] = { agent_id: a.agent_id, root: a.root, task_file_sha256: hash(TASKS[label]),
          model_grant_id: binding.grant_id, runtime_binding: binding,
          capability_audit: { event_type: 'capability_grant', token_id: binding.grant_id, capsule_id: binding.capsule_id,
            resource: RESOURCE, action: 'execute' },
          egress_decision_id: 'dry-decision', egress_grant: { decision_id: 'dry-decision', run_id: runId,
            request_id: binding.request_id, expires_at_ms: Date.now() + 60000 }, run,
          budget: { ceiling: BOOKING_CEILING, held_before: before, held_after: a.spent,
            model_tokens_spent_before: before, model_tokens_spent_after: a.spent,
            spend_audit: { event_type: 'agent.record.spend', spent: a.spent, sequence: runs.length, signature: 'dry-signature' } },
          written: { path: FILES[label], sha256: hash(written.content) } };
      } else if (name === 'spending_limit') {
        assert.equal(agents['agent-a'].spent, BOOKING_CEILING);
        assert.ok(agents['agent-a'].spent + 50176 > BOOKING_CEILING);
        r.negative[name] = negative('model_budget_exceeded', 'model_budget_exceeded: run needs 50176 tokens; 50176 of 50176 held', 2, false);
      } else if (name === 'stop_agents') r.stopped_agents = Object.values(agents).map(a => a.agent_id);
    },
    sparks: async () => ({ new_requests: relay.requests.length, authorization_header: 'absent',
      requests: relay.requests, models: models.data.map(m => m.id) }),
    journal: async r => ({ run_records: runs.map((_, i) => `dry-run-${i}.json`),
      bindings_sha256: hash(JSON.stringify(Object.values(r.agents).map(a => a.runtime_binding))) }),
    close: relay.close,
  };
}

async function waitFor(check, label, timeout = 150000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    const value = await check();
    if (value) return value;
    await delay(250);
  }
  throw new Error(`Timed out: ${label}`);
}
function jsonFiles(dir) {
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const file = path.join(dir, entry.name);
    return entry.isDirectory() ? jsonFiles(file) : entry.name.endsWith('.json') ? [{ file, value: read(file) }] : [];
  });
}

async function installedAdapter(options) {
  requireInstalledPlatform(process.platform);
  const data = path.resolve(options.data);
  const out = path.resolve(options.out);
  const gateway = options.gateway;
  assert.equal(new URL(gateway).hostname, 'localhost', 'passkeys require the localhost gateway URL');
  const install = read(path.join(out, 'install.json'));
  const manifest = read(path.join(data, 'capsules/agent-host/capsule.json'));
  assert.equal(manifest.resources.model_tokens, BOOKING_CEILING);
  const config = read(path.join(data, 'providers/model-provider/config.json'));
  assert.equal(config.offers.length, 1);
  assert.equal(config.offers[0].id, OFFER);
  assert.equal(config.offers[0].adapter.model, MODEL);
  assert.equal(config.offers[0].adapter.api_url, options.modelUrl);
  assert.equal(config.offers[0].policy.input_bytes_limit, 32768);
  assert.equal(config.offers[0].policy.inline_output_bytes_limit, 65536);
  assert.equal(JSON.stringify(config).includes('secret'), false);
  assert.equal(fs.existsSync(path.join(data, 'providers/model-provider/secrets')), false);
  // The Home is staged with this fixed relay URL. The listener starts before
  // owner setup and agent requests; an occupied port fails here.
  const requests = [];
  const providerDir = path.join(data, 'providers/model-provider');
  const capturedGrants = [];
  const egressGrants = () => fs.existsSync(path.join(providerDir, 'egress-grants.json')) ? read(path.join(providerDir, 'egress-grants.json')).grants : [];
  const fixedRelay = await startRelayAt(options.upstream, options.modelUrl, requests, () => {
    const grants = egressGrants();
    assert.equal(grants.length, 1, 'one active per-request egress grant at relay entry');
    capturedGrants.push(structuredClone(grants[0]));
    write(path.join(out, 'inflight-egress-grants.json'), capturedGrants);
  });
  try {
  const modelsResponse = await fetch(new URL('/v1/models', options.modelUrl), { signal: AbortSignal.timeout(10000) });
  assert.equal(modelsResponse.status, 200);
  const models = await modelsResponse.json();
  assert.ok(models.data.some(m => m.id === MODEL));
  Object.assign(process.env, { A15R_ROOT: path.resolve('.'), A15R_DATA: data, A15R_OUT: out,
    A15R_HOME: options.home, A15R_GATEWAY: gateway, A15R_SERVE_BIN: path.join(data, 'bin/elastos') });
  // Import a fresh helper module after binding its isolated Home environment.
  const helpers = await import(`./a15r-installed-journey.mjs?booking=${Date.now()}`);
  const gatewayPid = Number(fs.readFileSync(path.join(out, 'serve.pid'), 'utf8').trim());
  assert.equal(gatewayOwnsListener(gatewayPid, Number(new URL(gateway).port)), true, 'staged gateway owns the listener');
  const processes = helpers.homeExecutables();
  assert.equal(processes.ok, true);
  const processRow = processes.rows.find(row => row.pid === gatewayPid);
  assert.ok(processRow);
  assert.equal(fs.realpathSync(processRow.exe), fs.realpathSync(path.join(data, 'bin/elastos')));
  let owner, system, inbox, assistant;
  const agents = {};
  const runs = () => jsonFiles(path.join(providerDir, 'journal/runs'));
  const stored = id => read(path.join(data, 'ElastOS/System/Auth/agent-records.json')).agents.find(a => a.record.principal_id === id);
  const api = async (urlPath, body, token = system) => {
    const reply = await helpers.call(body === undefined ? 'GET' : 'POST', urlPath, token, body);
    assert.equal(reply.status, 200, `${urlPath}: ${reply.status} ${reply.text}`);
    return reply.json;
  };
  const planeApi = async (route, body) => {
    const auth = await helpers.runtimeToken('agent-runtime-coords.json');
    const reply = await fetch(auth.api + route, { method: body === undefined ? 'GET' : 'POST',
      headers: { authorization: `Bearer ${auth.token}`, 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body) });
    assert.equal(reply.status, 200, `${route}: ${reply.status}`);
    return reply.json();
  };
  const routes = bookingRoutes((route, body) => api(route, body, route.startsWith('/api/provider/') ? assistant : route.includes('/inbox/') ? inbox : system));
  const summary = routes.summary;
  const cards = async () => (await summary()).notifications.entries;
  const action = async card => {
    const actionId = card.action_ref.action_id;
    const body = { action_id: actionId, request_binding: card.request_binding || null };
    if (actionId.startsWith('agent-plan-approve-request:')) {
      body.step_up_token = await helpers.stepUp(inbox, 'agent_plan.approve', { request_id: actionId.split(':').slice(1).join(':') });
    }
    return api('/api/apps/inbox/actions', body, inbox);
  };
  const pump = async deny => {
    for (const card of await cards()) {
      const id = card.action_ref?.action_id || '';
      if (!id.startsWith('capability-approve-request:')) continue;
      if (deny && String(card.body).includes(RESOURCE)) {
        const reply = await routes.deny(card);
        return reply;
      }
      await action(card);
    }
    return null;
  };
  const stop = id => stopAgent(
    (route, body) => helpers.call('POST', route, system, body),
    () => planeApi('/api/capsules'), Object.values(agents).find(a => a.agent_id === id));
  const launch = async label => {
    const id = agents[label].agent_id;
    await api('/api/apps/system/agents/activate', { agent_id: id, active: true });
    const step = await helpers.stepUp(system, 'agent.start', { agent_id: id });
    const session = await api('/api/apps/system/agents/launch', { agent_id: id, step_up_token: step });
    agents[label].sessions ||= [];
    agents[label].sessions.push(session.session_id);
    return session;
  };
  const failureText = async session => {
    const listed = await planeApi('/api/capsules');
    const row = listed.capsules.find(c => c.session_id === session.session_id);
    // Read the current instance's terminal error, never an earlier log line.
    return row && JSON.stringify(row);
  };
  const observeNegative = (code, sentence, before, beforeRuns, run) => ({ code, sentence,
    provider_dispatched: runs().length !== beforeRuns, relay_lines_before: before,
    relay_lines_after: requests.length, provider_runs_before: beforeRuns, provider_runs_after: runs().length,
    ...(run ? { run } : {}) });
  const complete = async (label, r) => {
    const agent = agents[label];
    const beforeReading = modelTokensSpent(stored(agent.agent_id));
    const before = beforeReading.spent;
    const beforeRuns = runs().length;
    await launch(label);
    const document = (file, content) => routes.document(agent.agent_id, file, content);
    let written;
    await waitFor(async () => {
      await pump(false);
      for (const card of await cards()) {
        if (card.action_ref?.action_id?.startsWith('agent-plan-approve-request:')) await action(card);
      }
      const file = path.join(data, agent.root.replace('localhost://', ''), FILES[label]);
      if (!fs.existsSync(file)) return false;
      written = await document(FILES[label]);
      return true;
    }, `${label} approved write`);
    assert.equal(runs().length, beforeRuns + 1);
    const row = runs().find(row => row.value.runtime_binding.principal_id === agent.agent_id && row.value.status === 'completed');
    assert.ok(row, `${label} completed provider journal`);
    const run = row.value;
    assert.equal(run.offer.id, OFFER);
    assert.equal(run.runtime_binding.offer_id, OFFER);
    const grant = capturedGrants.find(g => g.run_id === run.run_id && g.request_id === run.runtime_binding.request_id);
    assert.ok(grant, 'per-run egress grant');
    const audit = await planeApi('/api/audit?limit=1000&type=capability_grant');
    const capEvent = audit.events.find(event => (event.event?.token_id || event.token_id) === run.runtime_binding.grant_id);
    assert.ok(capEvent, 'capability grant audit');
    assert.equal(capEvent.type, 'capability_grant');
    assert.equal(capEvent.capsule_id, run.runtime_binding.capsule_id);
    const resource = capEvent.event?.resource ?? capEvent.resource;
    const capAction = capEvent.event?.action ?? capEvent.action;
    assert.equal(resource, RESOURCE);
    assert.equal(capAction, 'execute');
    const afterReading = modelTokensSpent(stored(agent.agent_id));
    const after = afterReading.spent;
    const spend = helpers.auditEvents().filter(event => event.event_type === 'agent.record.spend' && event.principal_id === agent.agent_id).at(-1);
    assert.ok(spend?.signature);
    const text = run.output.text.trim();
    r.agents ||= {};
    r.agents[label] = { ...agent, task_file_sha256: hash((await document('Documents/task.txt')).content),
      runtime_binding: run.runtime_binding, model_grant_id: run.runtime_binding.grant_id,
      capability_audit: { ...capEvent, event_type: capEvent.type, token_id: capEvent.event?.token_id ?? capEvent.token_id,
        resource, action: capAction },
      egress_decision_id: grant.decision_id, egress_grant: grant,
      run: { run_id: run.run_id, status: run.status, output_text: text, output_sha256: hash(text), backend_report: run.events.at(-1).backend_report },
      budget: { ceiling: BOOKING_CEILING, held_before: before, held_after: after, model_tokens_spent_before: before,
        model_tokens_spent_after: after, model_tokens_spent_before_raw: beforeReading.raw,
        model_tokens_spent_after_raw: afterReading.raw, spend_audit: { ...spend,
          spent: Number(spend.reason.match(/spent=(\d+)/)?.[1]), sequence: Number(spend.reason.match(/seq=(\d+)/)?.[1]) } },
      written: { path: FILES[label], sha256: hash(written.content) } };
    await stop(agent.agent_id);
  };
  return {
    install,
    gatewayProcess: { pid: gatewayPid, executable: processRow.exe, listener_verified: true },
    endpoint: { offer_id: OFFER, offer_resource: RESOURCE, model: MODEL, runtime_url: options.modelUrl,
      upstream: options.upstream, relay: 'a4r-booking-run HTTP byte relay; private validate-fixtures.json lab seam', key_present: false },
    async row(name, r) {
      if (name === 'owner_and_agents') {
        owner = await helpers.bookingOwner();
        r.owner_principal_id = owner.principal_id;
        await api('/api/apps/home/runtime/ensure', {}, owner.home_token);
        system = (await helpers.launchApp(owner.home_token, 'system')).token;
        inbox = (await helpers.launchApp(owner.home_token, 'inbox')).token;
        assistant = (await helpers.launchApp(owner.home_token, 'assistant')).token;
        assert.ok(nonempty(assistant), 'owner Assistant token');
        const allow = await helpers.stepUp(system, 'agents.enable', { enabled: true });
        await api('/api/apps/system/agents/enable', { step_up_token: allow });
        for (const [label, display] of [['agent-a', 'Agent A'], ['agent-b', 'Agent B']]) {
          const created = await api('/api/apps/system/agents/create', { display_name: display, agent_host: 'agent-host', request_id: `a4r-${label}` });
          const record = stored(created.agent_id);
          assert.ok(record);
          agents[label] = { agent_id: created.agent_id, root: record.record.localhost_root };
        }
      } else if (name === 'seed_tasks') {
        for (const [label, agent] of Object.entries(agents)) {
          const seeded = await routes.document(agent.agent_id, 'Documents/task.txt', TASKS[label]);
          assert.equal(seeded.content, TASKS[label], 'protected task readback');
        }
      } else if (name === 'activate_a') {
        agents['agent-a'].session = await launch('agent-a');
      } else if (name === 'no_capability_grant') {
        const before = requests.length, count = runs().length;
        await waitFor(() => pump(true), 'denied model execute grant');
        const sentence = await waitFor(async () => {
          const text = await failureText(agents['agent-a'].session);
          return /model grant refused|capability_denied|no model grant/.test(text || '') && text;
        }, 'guest capability refusal');
        await stop(agents['agent-a'].agent_id);
        r.negative[name] = observeNegative('capability_denied', `no model grant: ${sentence}`, before, count);
      } else if (name === 'no_egress_grant') {
        const before = requests.length, count = runs().length;
        await launch('agent-a');
        const sentence = await waitFor(async () => {
          await pump(false);
          const text = await failureText({ session_id: agents['agent-a'].sessions.at(-1) });
          return text?.includes(HOSTED_REFUSAL) && HOSTED_REFUSAL;
        }, 'hosted owner approval refusal before dispatch');
        await stop(agents['agent-a'].agent_id);
        const reading = modelTokensSpent(stored(agents['agent-a'].agent_id));
        r.negative[name] = { ...observeNegative('hosted_agent_run_refused', sentence, before, count),
          model_tokens_spent_before: 0, model_tokens_spent_after: reading.spent,
          model_tokens_spent_raw: reading.raw };
        assert.equal(reading.spent, 0);
        // A separate owner request stages the real broker decision. It cannot
        // pass the broker before Inbox approval and must send zero relay POSTs.
        const probe = await routes.ownerProbe();
        const runId = probe.data?.run_id;
        assert.ok(nonempty(runId), 'owner probe run id');
        const failed = await waitFor(() => runs().find(row => row.value.run_id === runId
          && row.value.status === 'failed' && row.value.error?.code === 'hosted_access_pending'), 'owner broker pending refusal');
        assert.equal(requests.length, before);
        assert.equal(runs().length, count + 1);
        assert.equal(failed.value.runtime_binding.principal_id, owner.principal_id);
        r.owner_egress_probe = failed.value;
      } else if (name === 'approve_egress') {
        const route = await waitFor(async () => (await summary()).hosted_routes.find(route => route.status === 'pending'), 'egress decision');
        await routes.approveEgress(route);
        r.egress_grants_before_success = egressGrants().length;
      } else if (name === 'task_a' || name === 'task_b') {
        await complete(name === 'task_a' ? 'agent-a' : 'agent-b', r);
      } else if (name === 'spending_limit') {
        const before = requests.length, count = runs().length;
        const session = await launch('agent-a');
        const text = await waitFor(async () => {
          await pump(false);
          const text = await failureText(session);
          return /model_budget_exceeded: run needs \d+ tokens; \d+ of 50176 held/.test(text || '') && text;
        }, 'exact budget refusal');
        const sentence = text.match(/model_budget_exceeded: run needs \d+ tokens; \d+ of 50176 held/)[0];
        await stop(agents['agent-a'].agent_id);
        r.negative[name] = observeNegative('model_budget_exceeded', sentence, before, count);
      } else if (name === 'stop_agents') {
        r.stopped_agents = [];
        for (const agent of Object.values(agents)) {
          await stop(agent.agent_id);
          await waitFor(async () => {
            const listed = await planeApi('/api/capsules');
            return !listed.capsules.some(row => agent.sessions.includes(row.session_id) && ['starting', 'running', 'stopping'].includes(row.status));
          }, 'agent stopped');
          r.stopped_agents.push(agent.agent_id);
        }
      }
    },
    sparks: async () => ({ new_requests: requests.length, authorization_header: requests.some(r => r.authorization_present) ? 'present' : 'absent', requests, models: models.data.map(m => m.id) }),
    journal: async r => {
      const auth = read(path.join(data, 'ElastOS/System/Auth/auth-state.json'));
      const runtimeDid = helpers.runtimeIdentityDid();
      const verified = helpers.verifyInstalledAudit(auth, runtimeDid);
      assert.equal(verified.ok, true, verified.reason);
      const proof = { audit: auth.audit, audit_chain: auth.audit_chain, audit_chain_state: auth.audit_chain_state };
      write(path.join(out, 'audit-proof.json'), proof);
      r.audit_proof = { runtime_did: runtimeDid, verified: true, sha256: hash(JSON.stringify(proof)) };
      for (const row of runs()) fs.copyFileSync(row.file, path.join(out, path.basename(row.file)));
      return { run_records: runs().map(row => path.relative(data, row.file)),
        bindings_sha256: hash(JSON.stringify(Object.values(r.agents).map(a => a.runtime_binding))) };
    },
    async close() {
      try {
      write(path.join(out, 'relay-requests.json'), requests);
      for (const row of runs()) fs.copyFileSync(row.file, path.join(out, path.basename(row.file)));
      for (const name of ['egress-grants.json', 'egress-decisions.json']) {
        const file = path.join(providerDir, name);
        if (fs.existsSync(file)) fs.copyFileSync(file, path.join(out, name));
      }
      write(path.join(out, 'agent-spend-audit.json'), helpers.auditEvents().filter(e => e.event_type === 'agent.record.spend'));
      } finally {
        try { for (const a of Object.values(agents)) await stop(a.agent_id); }
        finally { try { await helpers.closeBookingBrowser(); } finally { await fixedRelay.close(); } }
      }
    },
  };
  } catch (error) { await fixedRelay.close(); throw error; }
}

async function startRelayAt(upstream, modelUrl, requests, observe) {
  return startRelay(upstream, requests, Number(new URL(modelUrl).port), observe);
}

export async function main(args = process.argv.slice(2)) {
  const options = {};
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--dry-run') options.dryRun = true;
    else {
      assert.ok(['--out', '--model-url', '--upstream', '--home', '--data', '--gateway'].includes(args[i]), `unknown option ${args[i]}`);
      assert.ok(args[i + 1], `value required for ${args[i]}`);
      options[args[i].slice(2).replace(/-([a-z])/g, (_, c) => c.toUpperCase())] = args[++i];
    }
  }
  assert.ok(options.out && options.modelUrl, '--out and --model-url required');
  fs.mkdirSync(options.out, { recursive: true, mode: 0o700 });
  const receiptPath = path.join(options.out, 'receipt.json');
  fs.rmSync(receiptPath, { force: true });
  const receipt = { schema: 'elastos.a4r.model-run/v1', mode: options.dryRun ? 'dry-run' : 'installed', result: 'FAIL', rows: [] };
  let adapter;
  let controllerStarted = false;
  try {
    adapter = options.dryRun ? await dryAdapter(options.modelUrl, options.out) : await installedAdapter(options);
    const git = field => {
      const result = spawnSync('git', ['rev-parse', field], { encoding: 'utf8' });
      assert.equal(result.status, 0); return result.stdout.trim();
    };
    const i = adapter.install;
    receipt.candidate = { source_commit: git('HEAD'), source_tree: git('HEAD^{tree}'), platform: process.platform,
      gateway_url: options.gateway || 'http://localhost:1/dry-runtime',
      runtime_sha256: i?.runtime_sha256 || hash('dry-runtime'), model_provider_sha256: i?.model_provider_sha256 || hash('dry-provider'),
      agent_wasm_sha256: i?.wasm_sha256 || hash('dry-wasm'), agent_manifest_sha256: i?.agent_manifest_sha256 || hash('dry-manifest'),
      components_sha256: i?.components_sha256 || hash('dry-components') };
    if (!options.dryRun) {
      receipt.candidate.gateway_process = adapter.gatewayProcess;
      assert.equal(hash(fs.readFileSync(path.join(options.data, 'bin/elastos'))), i.runtime_sha256);
      assert.equal(hash(fs.readFileSync(path.join(options.data, 'bin/model-provider'))), i.model_provider_sha256);
      assert.equal(hash(fs.readFileSync(path.join(options.data, 'components.json'))), i.components_sha256);
      assert.equal(hash(fs.readFileSync(path.join(options.data, 'capsules/agent-host/agent-host.component.wasm'))), i.wasm_sha256);
      assert.equal(hash(fs.readFileSync(path.join(options.data, 'capsules/agent-host/capsule.json'))), i.agent_manifest_sha256);
    }
    const status = spawnSync('git', ['status', '--porcelain'], { encoding: 'utf8' });
    const diff = spawnSync('git', ['diff', 'HEAD', '--binary'], { encoding: 'utf8' });
    assert.equal(status.status, 0); assert.equal(diff.status, 0);
    receipt.candidate.source_status = status.stdout;
    if (!options.dryRun) assert.equal(status.stdout, '', 'installed run requires a clean source candidate');
    receipt.candidate.source_patch_sha256 = hash(diff.stdout);
    receipt.candidate.runner_sha256 = hash(fs.readFileSync(new URL(import.meta.url)));
    receipt.endpoint = adapter.endpoint;
    controllerStarted = true;
    await runBooking(adapter, receipt);
  } catch (error) {
    receipt.result = 'FAIL'; receipt.error = String(error.stack || error);
    throw error;
  } finally {
    if (adapter && !controllerStarted) {
      try { await adapter.close(); } catch (error) { receipt.result = 'FAIL'; receipt.cleanup_error = String(error.message || error); }
    }
    write(receiptPath, receipt);
  }
  return receipt;
}
if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().then(receipt => console.log(receipt.result)).catch(error => { console.error(error.message); process.exitCode = 1; });
}
