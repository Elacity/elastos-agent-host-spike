#!/usr/bin/env node
// Installed P2-10 proof. Usage: node scripts/p210-installed-proof.mjs --config private.json --out receipt-dir
// Config (private, for an isolated installed Home): home, data, source, gateway,
// runtimeUrl, gatewayPid, runtimePid, install (install.json path), credentials (JSON path).
// manageHome: true starts and restarts owned `serve` and `gateway` CLI children.
// Otherwise attach to existing PIDs; the restart row fails with an ownership reason.
// stale: a signed provider fixture with a separate publisher and scheme. Row 6
// approves it, revokes that publisher, and tests its stale saved approval after restart.
// Credentials (reread for every request): inbox, admin, runtime (bearer), app,
// stepUp (map keyed by bundle CID). The operator supplies current passkey tokens.
// install.json: version, source_commit, source_tree, runtime_sha256,
// components_sha256, release_sha256, signer_did, key_deleted.
// Fixtures: provider/second/update = {folder, signature, cid}; app = {folder,
// signature, cid, capsule, interface, method, outsideMethod, expectedOutput}.
// provider also declares scheme, operation, expectedOutput, publisherDid.
// The lab fixture is discovered by default. It has manifest signatures, but its
// entry is plain text and it has no signed CID bundle: these are FAIL reasons.
// No production keys, trust stores, grants, or bundle slots are written here.
// CLI/HTTP own mutations; file reads only bind the installed artifact and state.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { gatewayOwnsListener } from './a15r-installed-journey-proof.mjs';

export const ROWS = [
  ['clean_home', 'Signed CID bundle; checked slot and signature; provider name absent from Runtime source'],
  ['inbox', 'One complete card; deny saves nothing; approve saves a signed grant'],
  ['operation', 'Provider starts; declared operation answers; undeclared operation is refused'],
  ['collision', 'Second scheme claim is refused; first provider still answers'],
  ['app_need', 'Declared app need produces a card and grant; outside-ceiling ask is refused'],
  ['restart', 'Restart rebuilds the saved claim without a prompt; stale or expired grant is refused'],
  ['update', 'Delta card adds needs; old scheme serves before approval and after denial'],
  ['uninstall', 'Uninstall or publisher revoke removes scheme, grants and slot; later start is refused'],
];
const sha = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const read = file => JSON.parse(fs.readFileSync(file, 'utf8'));
const requireValue = (value, reason) => { assert.ok(value, reason); return value; };
const equal = (a, b, reason) => assert.deepEqual(a, b, reason);
const text = value => JSON.stringify(value);
const successful = reply => requireValue(reply.status >= 200 && reply.status < 300, `HTTP ${reply.status}: ${text(reply.body)}`);
// An unavailable route, login refusal, timeout or server error proves no policy.
export function refused(reply, pattern) {
  const structuredError = reply.status === 200 && reply.body?.status === 'error' && reply.body?.code === 'provider_error';
  requireValue(structuredError || [400, 403, 409, 422].includes(reply.status), `Policy refusal required; HTTP ${reply.status}`);
  requireValue(pattern.test(text(reply.body)), 'Expected policy refusal reason is missing');
}
const cliOK = result => { equal(result.code, 0, `Installed CLI command failed: ${result.error || 'missing completed success exit'}`); return result.json; };
function cliRefused(result, pattern) {
  requireValue(Number.isInteger(result.code) && result.code !== 0, 'CLI must refuse with a completed error exit');
  requireValue(pattern.test(result.error || ''), 'Expected CLI refusal reason is missing');
}
function signedGrant(store, fixture) {
  const grant = requireValue(store.grants[fixture.cid], 'Saved provider grant is missing');
  equal(grant.request.bundle_cid, fixture.cid);
  equal(grant.request.publisher_did, fixture.publisherDid);
  equal(grant.request.scheme, fixture.scheme);
  requireValue(grant.granted_by_principal_id && grant.proof_binding_id, 'Grant owner and passkey binding required');
  equal(grant.signed_approval?.event_type, 'provider.install.approved');
  requireValue(grant.signed_approval?.signature, 'Signed approval is missing');
  return grant;
}
async function card(a, fixture) {
  const entries = await a.cards();
  const found = entries.filter(entry => entry.id === `provider-install-request:${fixture.cid}`);
  equal(found.length, 1, 'Exactly one provider card required');
  const c = found[0];
  equal(c.kind, 'provider_install_request');
  equal(c.action_ref?.action_id, `provider-install-approve:${fixture.cid}`);
  equal(c.request_binding?.bundle_cid, fixture.cid);
  equal(c.request_binding?.publisher_did, fixture.publisherDid);
  for (const field of ['scheme', 'operations', 'asks', 'rights']) {
    requireValue(Object.hasOwn(c.request_binding, field), `Card binding lacks ${field}`);
    requireValue(c.body.includes(`${field[0].toUpperCase() + field.slice(1)}:`), `Visible card lacks ${field}`);
  }
  equal(c.request_binding.scheme, fixture.scheme);
  const manifest = await a.manifest(fixture);
  const sorted = values => [...new Set(values)].sort();
  equal(manifest.provides, `elastos://${fixture.scheme}/*`, 'Scheme differs from signed manifest');
  const expected = {
    operations: sorted((manifest.authority?.capabilities || []).flatMap(cap => cap.operations || [])),
    asks: sorted((manifest.asks || []).map(ask => `${ask.resource} (${sorted(ask.actions).join(', ')})`)),
    rights: sorted((manifest.authority?.rights || []).map(right => right.id)),
  };
  for (const field of ['operations', 'asks', 'rights']) {
    equal(c.request_binding[field], expected[field], `Card ${field} differ from the signed manifest`);
    if (!c.title.startsWith('Update ')) {
      for (const value of expected[field]) requireValue(c.body.includes(value), `Visible card omits ${field}: ${value}`);
    }
  }
  return c;
}
async function answer(a, fixture) {
  requireValue(fixture.operation && fixture.expectedOutput !== undefined && fixture.expectedOutput !== null, 'Declared operation and explicit fixture answer required');
  const reply = await a.operation(fixture.operation, {});
  successful(reply);
  equal(reply.body, fixture.expectedOutput, 'Declared operation must return the fixture answer');
  return reply;
}
async function stage(a, fixture) {
  requireValue(fixture?.signature && fixture.cid, 'A signed CID bundle fixture is required; lab manifest signatures alone do not sign a bundle CID');
  const result = cliOK(await a.cli(['stage-bundle', fixture.folder, '--signature', fixture.signature]));
  equal(result.cid, fixture.cid, 'Staged CID differs from fixture');
  equal(result.signer_did, fixture.publisherDid, 'Staged signer differs from fixture');
  return result;
}

// These functions consume raw CLI, HTTP and read-only state observations. They
// set no PASS from a supplied boolean. Tests replace transport, never verdicts.
export const checks = {
  async clean_home(a, o) {
    equal(await a.slots(), [], 'Clean Home requires an empty bundle store');
    const store = await a.store();
    equal(Object.keys(store.grants), []); equal(Object.keys(store.pending), []);
    const names = await a.sourceMatches(o.provider);
    equal(names, [], 'Runtime source names this third-party provider');
    const staged = await stage(a, o.provider);
    const slot = await a.slot(o.provider.cid);
    requireValue(slot.present && slot.signature, 'Installed slot or CID signature is missing');
    equal(cliOK(await a.cli(['stage-bundle', slot.path])).cid, o.provider.cid, 'Stored slot does not recompute to its CID');
    // Staging again checks the signature and existing slot through the CLI.
    equal((await stage(a, o.provider)).files_written, false, 'Stored slot was replaced during verification');
    return { staged, slot_cid: o.provider.cid, source_matches: names };
  },
  async inbox(a, o) {
    const c = await card(a, o.provider);
    successful(await a.decide(`provider-install-deny:${o.provider.cid}`));
    let store = await a.store();
    requireValue(!store.grants[o.provider.cid] && !store.pending[o.provider.cid], 'Deny retained a grant or request');
    const denied = await a.cli(['run', '--bundle', o.provider.cid]);
    cliRefused(denied, /approval|grant|approved/i);
    await stage(a, o.provider);
    await card(a, o.provider);
    successful(await a.decide(`provider-install-approve:${o.provider.cid}`, o.provider.cid));
    store = await a.store();
    const grant = signedGrant(store, o.provider);
    requireValue(!store.pending[o.provider.cid], 'Approval left a pending request');
    return { card: c, denial: { code: denied.code }, saved_grant: grant };
  },
  async operation(a, o) {
    signedGrant(await a.store(), o.provider);
    const started = cliOK(await a.cli(['run', '--bundle', o.provider.cid], { running: true }));
    equal(started.cid, o.provider.cid); equal(started.started, 'provider');
    const reply = await answer(a, o.provider);
    const manifest = await a.manifest(o.provider);
    requireValue(!(manifest.authority?.capabilities || []).some(cap => cap.operations?.includes('p210_undeclared_operation')), 'Negative probe is declared by this fixture');
    const denied = await a.operation('p210_undeclared_operation', {});
    refused(denied, /undeclared|not declared|operation.*(denied|refused|allowed)/i);
    return { started, answer: reply.body, undeclared: denied };
  },
  async collision(a, o) {
    requireValue(o.second && o.second.cid !== o.provider.cid, 'A second signed provider CID is required');
    equal(o.second.scheme, o.provider.scheme);
    await answer(a, o.provider);
    // Install refusal is also a valid collision gate when it reserves claims
    // before any second grant or process is made.
    const staged = await a.cli(['stage-bundle', o.second.folder, '--signature', o.second.signature]);
    let denied = staged;
    if (staged.code === 0) {
      await card(a, o.second);
      const decision = await a.decide(`provider-install-approve:${o.second.cid}`, o.second.cid);
      if (decision.status >= 200 && decision.status < 300) {
        denied = await a.cli(['run', '--bundle', o.second.cid]);
      } else {
        refused(decision, /scheme.*(held|claim|owner|conflict|already)|already.*scheme/i);
        denied = { code: decision.status, error: text(decision.body) };
      }
    }
    cliRefused(denied, /scheme.*(held|claim|owner|conflict|already)|already.*scheme/i);
    return { refusal: { code: denied.code }, first_answer: (await answer(a, o.provider)).body };
  },
  async app_need(a, o) {
    requireValue(o.app?.expectedOutput !== undefined, 'A runnable app fixture and expected output are required');
    await stage(a, o.app);
    const before = await a.cards();
    const pending = await a.invoke(o.app, o.app.method);
    // Explicit capability refusal, followed by a new card for this exact need.
    refused(pending, /capability|approval.*required|pending/i);
    const cards = (await a.cards()).filter(c => !before.some(b => b.id === c.id)
      && c.kind === 'capability_request' && c.body.includes(o.app.needResource));
    equal(cards.length, 1, 'Declared need must produce one new matching capability card');
    const action = cards[0].action_ref?.action_id;
    requireValue(action?.startsWith('capability-approve-request:'), 'Capability approval action required');
    successful(await a.decide(action));
    const granted = await a.invoke(o.app, o.app.method);
    successful(granted);
    equal(granted.body.output, o.app.expectedOutput, 'Approved app need did not answer');
    const denied = await a.invoke(o.app, o.app.outsideMethod);
    refused(denied, /ceiling|outside.*asks|ask.*(exceed|outside)|undeclared.*need/i);
    return { card: cards[0], granted: granted.body, outside: denied };
  },
  async restart(a, o) {
    requireValue(o.stale?.cid && o.stale.publisherDid !== o.provider.publisherDid
      && o.stale.scheme !== o.provider.scheme, 'A separate signed provider fixture is required for the stale-grant test');
    await stage(a, o.stale);
    await card(a, o.stale);
    successful(await a.decide(`provider-install-approve:${o.stale.cid}`, o.stale.cid));
    const stale = signedGrant(await a.store(), o.stale);
    successful(await a.http('/api/home/publisher-trust/revoke', { did: o.stale.publisherDid }, 'admin'));
    const grant = signedGrant(await a.store(), o.provider);
    await a.restart(); // Only owned installed CLI children can be restarted.
    equal(signedGrant(await a.store(), o.provider), grant, 'Restart changed saved approval');
    requireValue(!(await a.cards()).some(c => c.id === `provider-install-request:${o.provider.cid}`), 'Restart requested approval again');
    const served = await answer(a, o.provider);
    requireValue(!(await a.store()).grants[o.stale.cid], 'Restart restored a revoked saved approval');
    const denied = await a.cli(['run', '--bundle', o.stale.cid]);
    cliRefused(denied, /expired|stale|revoked|missing|not found|grant.*(invalid|refused)|approval.*invalid/i);
    return { saved_grant: grant, answer: served.body, stale_approval: stale, stale_refusal: { code: denied.code } };
  },
  async update(a, o) {
    requireValue(o.update?.cid && o.update.cid !== o.provider.cid, 'A signed update with added needs is required');
    equal(o.update.scheme, o.provider.scheme, 'Update must retain the served scheme');
    equal(o.update.publisherDid, o.provider.publisherDid, 'Update must retain the publisher');
    const old = signedGrant(await a.store(), o.provider);
    await answer(a, o.provider);
    await stage(a, o.update);
    const c = await card(a, o.update);
    requireValue(c.title.startsWith('Update '), 'Installed Home lacks the S5b delta card');
    requireValue(!c.body.includes('Update details could not be read'), 'Delta computation failed');
    const previousManifest = await a.manifest(o.provider);
    const nextManifest = await a.manifest(o.update);
    const added = (nextManifest.asks || []).map(ask => {
      const previousActions = new Set((previousManifest.asks || []).filter(oldAsk => oldAsk.resource === ask.resource).flatMap(oldAsk => oldAsk.actions));
      const actions = [...new Set(ask.actions.filter(action => !previousActions.has(action)))].sort();
      return actions.length ? `${ask.resource} (${actions.join(', ')})` : null;
    }).filter(Boolean).sort();
    requireValue(added.length > 0, 'Update must add needs');
    equal(c.body.split('\n').find(line => line.startsWith('Asks: ')), `Asks: ${added.join(', ')}`, 'Delta must show exactly the added needs');
    await answer(a, o.provider);
    successful(await a.decide(`provider-install-deny:${o.update.cid}`));
    equal(signedGrant(await a.store(), o.provider), old, 'Denied update replaced the old grant');
    requireValue(!(await a.store()).grants[o.update.cid], 'Denied update saved a new grant');
    return { delta_card: c, old_answer_after_denial: (await answer(a, o.provider)).body };
  },
  async uninstall(a, o) {
    await answer(a, o.provider);
    const route = o.revokePublisher ? '/api/home/publisher-trust/revoke' : '/api/home/provider-bundles/uninstall';
    const body = o.revokePublisher ? { did: o.provider.publisherDid } : { cid: o.provider.cid };
    successful(await a.http(route, body, 'admin'));
    const store = await a.store();
    const affected = [o.provider, o.second, o.update].filter(Boolean)
      .filter(f => o.revokePublisher ? f.publisherDid === o.provider.publisherDid : f.cid === o.provider.cid);
    for (const fixture of affected) {
      requireValue(!store.grants[fixture.cid] && !store.pending[fixture.cid], 'Removal retained a grant or pending request');
      const slot = await a.slot(fixture.cid);
      requireValue(!slot.present && !slot.signature, 'Removal left a slot or signature orphan');
    }
    const denied = await a.operation(o.provider.operation, {});
    // 404 is meaningful here only with the registry's missing-provider reason,
    // after this same operation succeeded before removal.
    requireValue(denied.status === 404 || (denied.status === 200 && denied.body?.status === 'error' && denied.body?.code === 'provider_error'), 'Registry refusal response required');
    requireValue(/no provider (for|registered for) scheme|provider.*not found|scheme.*unregistered/i.test(text(denied.body)), 'Registry removal reason is missing');
    const start = await a.cli(['run', '--bundle', o.provider.cid]);
    cliRefused(start, /missing|not found|revoked|approval|grant|not.*staged/i);
    return { removal: route, scheme_refusal: denied, start_refusal: { code: start.code } };
  },
};

export function checkReceipt(r, { allowDryRun = false } = {}) {
  equal(r.schema, 'elastos.p210.installed-proof/v1');
  requireValue(r.mode === 'installed' || (allowDryRun && r.mode === 'dry-run'), 'Installed evidence required');
  equal(r.rows.map(row => row.name), ROWS.map(([name]) => name));
  for (const [i, row] of r.rows.entries()) {
    equal(row.expected, ROWS[i][1]);
    requireValue(['PASS', 'FAIL'].includes(row.status), 'Row verdict required');
    requireValue(row.observed && typeof row.observed === 'object', 'Observed evidence required');
    if (row.status === 'FAIL') requireValue(typeof row.reason === 'string' && row.reason.length, 'FAIL reason required');
  }
  const passed = r.rows.every(row => row.status === 'PASS');
  equal(r.result, passed ? (r.mode === 'installed' ? 'PASS' : 'DRY_RUN_PASS') : 'FAIL');
  if (passed) {
    requireValue(r.candidate?.installed_version, 'Installed version required');
    for (const field of ['source_commit', 'source_tree']) requireValue(/^[a-f0-9]{40}$/.test(r.candidate[field]), field);
    for (const field of ['runtime_sha256', 'components_sha256', 'runner_sha256']) requireValue(/^[a-f0-9]{64}$/.test(r.candidate[field]), field);
    equal(r.candidate.source_status, '');
    equal(r.candidate.dev_mode, false);
    equal(r.candidate.gateway_process.listener_verified, true);
  }
  return true;
}
export async function runProof(a, options, { mode = 'installed' } = {}) {
  const receipt = { schema: 'elastos.p210.installed-proof/v1', mode, result: 'FAIL', rows: [], candidate: {}, started_at: new Date().toISOString() };
  let gate;
  try { receipt.candidate = await a.identity(); }
  catch (error) { gate = error.message; receipt.error = gate; }
  try {
    for (const [name, expected] of ROWS) {
      const row = { name, expected, observed: {}, status: 'FAIL' };
      try {
        requireValue(!gate, `Installed identity gate: ${gate}`);
        row.observed = await checks[name](a, options);
        row.status = 'PASS';
      } catch (error) { row.reason = error.message; row.observed = { failure: error.message }; }
      receipt.rows.push(row);
    }
  } finally {
    try { await a.close(); }
    catch (error) { receipt.cleanup_error = error.message; receipt.rows.at(-1).status = 'FAIL'; receipt.rows.at(-1).reason = `Cleanup failed: ${error.message}`; }
    receipt.finished_at = new Date().toISOString();
  }
  receipt.result = receipt.rows.every(row => row.status === 'PASS') ? (mode === 'installed' ? 'PASS' : 'DRY_RUN_PASS') : 'FAIL';
  checkReceipt(receipt, { allowDryRun: mode === 'dry-run' });
  return receipt;
}

// Keep transport separate from row assertions so the tests can supply actual
// stub HTTP replies and CLI exits without starting an installed Home.
export function publicAdapter(o, io) {
  const credentials = () => io.credentials();
  const http = async (route, body, actor = 'inbox', extraHeaders = {}) => {
    const local = actor === 'runtime';
    const base = local ? o.runtimeUrl : o.gateway;
    const secret = credentials()[actor];
    requireValue(secret, `Missing private ${actor} credential`);
    const headers = { 'content-type': 'application/json', origin: new URL(o.gateway).origin, ...extraHeaders };
    headers[local ? 'authorization' : 'x-elastos-home-token'] = local ? `Bearer ${secret}` : secret;
    return io.http(new URL(route, base), body, headers);
  };
  return {
    ...io, http,
    async cards() {
      const r = await http('/api/apps/inbox/summary'); successful(r);
      requireValue(Array.isArray(r.body.notifications?.entries), 'Inbox entries are missing');
      return r.body.notifications.entries;
    },
    decide(action_id, cid) {
      const token = cid ? credentials().stepUp?.[cid] : undefined;
      if (cid) requireValue(token, 'Fresh passkey step-up token required for this CID');
      return http('/api/apps/inbox/actions', { action_id, ...(token ? { step_up_token: token } : {}) });
    },
    operation(op, body) {
      return http(`/api/provider/${encodeURIComponent(o.provider.scheme)}/${encodeURIComponent(op)}`, body, 'runtime');
    },
    invoke(app, method) {
      requireValue(method && app.capsule && app.interface, 'App interface fixture is incomplete');
      return http('/api/capsules/interfaces/invoke', { request_id: `p210:${crypto.randomUUID()}`, capsule: app.capsule,
        interface: app.interface, method, input: app.input || {} }, 'app');
    },
  };
}

function command(bin, args, options = {}) {
  const result = spawnSync(bin, args, { encoding: 'utf8', timeout: 30000, maxBuffer: 1024 * 1024, ...options });
  requireValue(!result.error && result.status === 0, `Command failed: ${path.basename(bin)} ${args[0]}`);
  return result.stdout.trim();
}
export function validateInstall(o, install, facts) {
  requireValue(o.isolated === true, 'Use a named isolated installed Home');
  requireValue(install.signer_did && /^[a-f0-9]{64}$/.test(install.release_sha256 || '') && install.key_deleted === true, 'Signed release install.json and deleted fixture signing key required');
  equal(facts.dev_mode, false, 'Development or source Home is refused');
  equal(facts.source_status, '', 'Installed proof requires a clean pinned source candidate');
  equal(facts.runtime_sha256, install.runtime_sha256, 'Installed Runtime hash differs from install receipt');
  equal(facts.components_sha256, install.components_sha256, 'Installed components hash differs from install receipt');
  for (const field of ['source_commit', 'source_tree']) {
    requireValue(/^[a-f0-9]{40}$/.test(install[field] || ''), `Install receipt requires ${field}`);
    equal(facts[field], install[field], `Installed ${field} differs from checked source`);
  }
  requireValue(typeof facts.installed_version === 'string' && facts.installed_version.length, 'Installed version is missing');
  equal(facts.installed_version, install.version, 'Installed version differs from install receipt');
  requireValue(!/(^|\/)(target|tmp|private\/tmp)(\/|$)/.test(facts.binary), 'Installed Runtime must use a stable data path');
  equal(facts.gateway_process.listener_verified, true, 'Installed gateway must own its listener');
  return facts;
}

export function installedAdapter(o) {
  const children = new Set();
  let homeChildren = [];
  const data = path.resolve(o.data);
  const bin = path.join(data, 'bin/elastos');
  const env = { ...process.env, HOME: path.resolve(o.home), XDG_DATA_HOME: path.dirname(data) };
  const storeFile = path.join(data, 'ElastOS/System/Auth/provider-install-grants.json');
  const slotRoot = path.join(data, 'capsules/by-cid');
  const safeCID = cid => { requireValue(/^b[a-z2-7]+$/.test(cid), 'Expected base32 bundle CID'); return cid; };
  const stopChild = async child => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    await new Promise((resolve, reject) => {
      let forced = false;
      const timer = setTimeout(() => { forced = true; child.kill('SIGKILL'); }, 5000);
      child.once('close', () => {
        clearTimeout(timer);
        if (forced) reject(new Error('Installed CLI child required SIGKILL')); else resolve();
      });
      child.kill('SIGINT');
    });
  };
  const startHome = async () => {
    for (const base of [o.runtimeUrl, o.gateway]) {
      try {
        await fetch(new URL('/api/health', base), { signal: AbortSignal.timeout(1000) });
        throw new Error('Owned Home startup requires unused listener ports');
      } catch (error) {
        if (error.message === 'Owned Home startup requires unused listener ports') throw error;
      }
    }
    for (const [kind, base] of [['serve', o.runtimeUrl], ['gateway', o.gateway]]) {
      const url = new URL(base);
      const addr = `${url.hostname === 'localhost' ? '127.0.0.1' : url.hostname}:${url.port}`;
      const child = spawn(bin, [kind, '--addr', addr], { env, stdio: 'ignore' });
      children.add(child); homeChildren.push(child);
      let spawnError;
      child.on('error', error => { spawnError = error; });
      child.on('close', () => children.delete(child));
      if (kind === 'serve') o.runtimePid = child.pid; else o.gatewayPid = child.pid;
      let ready = false;
      for (let i = 0; i < 100; i++) {
        if (spawnError) throw spawnError;
        requireValue(child.exitCode === null && child.signalCode === null, `Installed ${kind} exited during startup`);
        try {
          const reply = await fetch(new URL('/api/health', base), { signal: AbortSignal.timeout(500) });
          if (reply.ok) { ready = true; break; }
        } catch { /* bounded readiness retry */ }
        await new Promise(resolve => setTimeout(resolve, 100));
      }
      requireValue(ready, `Installed ${kind} did not become healthy`);
    }
  };
  const io = {
    credentials: () => read(o.credentials),
    async identity() {
      for (const url of [o.gateway, o.runtimeUrl]) {
        const u = new URL(url); requireValue(['localhost', '127.0.0.1', '[::1]'].includes(u.hostname) && u.protocol === 'http:', 'Local installed Home URL required');
        requireValue(!u.username && !u.password && !u.search && !u.hash && u.pathname === '/', 'Home URL must contain only its origin');
      }
      const install = read(o.install);
      const config = fs.readFileSync(path.join(data, 'config.toml'), 'utf8');
      // Conservative: any explicit dev-mode enablement rejects the Home.
      const dev = /^\s*dev_mode\s*=\s*true\b/m.test(config);
      const source = path.resolve(o.source);
      const git = args => command('git', ['-C', source, ...args]);
      const binary = fs.realpathSync(bin);
      // Check admission and installed bytes before executing the candidate.
      requireValue(o.isolated === true && !dev, 'An isolated installed Home with dev_mode disabled is required');
      requireValue(!fs.existsSync(path.join(data, 'receipts/source-home-capsules.json')), 'Source Home is refused');
      requireValue(install.signer_did && /^[a-f0-9]{64}$/.test(install.release_sha256 || '') && install.key_deleted === true, 'Signed release receipt required');
      equal(sha(fs.readFileSync(bin)), install.runtime_sha256, 'Installed Runtime hash differs from install receipt');
      equal(sha(fs.readFileSync(path.join(data, 'components.json'))), install.components_sha256);
      equal(git(['status', '--porcelain']), '', 'Clean source candidate required');
      equal(git(['rev-parse', 'HEAD']), install.source_commit);
      equal(git(['rev-parse', 'HEAD^{tree}']), install.source_tree);
      requireValue(!/(^|\/)(target|tmp|private\/tmp)(\/|$)/.test(binary), 'Stable installed Runtime path required');
      if (o.manageHome) await startHome();
      const pid = Number(o.gatewayPid);
      const listener = gatewayOwnsListener(pid, Number(new URL(o.gateway).port));
      const boundToHome = processId => {
        let values;
        if (process.platform === 'linux') {
          values = fs.readFileSync(`/proc/${processId}/environ`, 'utf8').split('\0');
        } else {
          const output = command('ps', ['eww', '-p', String(processId), '-o', 'command=']);
          // Environment stays in memory. Only the binding verdict is recorded.
          values = [env.HOME, env.XDG_DATA_HOME].map((value, index) => {
            const key = index === 0 ? 'HOME' : 'XDG_DATA_HOME';
            return (` ${output} `).includes(` ${key}=${value} `) ? `${key}=${value}` : '';
          });
        }
        requireValue(values.includes(`HOME=${env.HOME}`) && values.includes(`XDG_DATA_HOME=${env.XDG_DATA_HOME}`), 'Listener process belongs to another Home');
      };
      boundToHome(pid);
      const args = command('ps', ['-p', String(pid), '-o', 'command=']);
      requireValue(args.startsWith(`${bin} gateway `) || args.startsWith(`${binary} gateway `), 'Gateway process uses another binary');
      const versionText = command(bin, ['--version'], { env });
      const version = /^(?:elastos|ElastOS Runtime v?)\s*(\S+)/.exec(versionText)?.[1];
      const candidate = { installed_version: version, source_commit: git(['rev-parse', 'HEAD']), source_tree: git(['rev-parse', 'HEAD^{tree}']),
        source_status: git(['status', '--porcelain']), dev_mode: dev, binary,
        runtime_sha256: sha(fs.readFileSync(bin)), components_sha256: sha(fs.readFileSync(path.join(data, 'components.json'))),
        runner_sha256: sha(fs.readFileSync(fileURLToPath(import.meta.url))), platform: process.platform,
        gateway_url: o.gateway, gateway_process: { listener_verified: listener } };
      requireValue(!fs.existsSync(path.join(data, '.a15r-publisher.key')), 'Disposable release signing key remains');
      validateInstall(o, install, candidate);
      // Bind the generic provider API to the same installed executable too.
      const runtimePid = Number(o.runtimePid);
      requireValue(gatewayOwnsListener(runtimePid, Number(new URL(o.runtimeUrl).port)), 'Installed Runtime must own the API listener');
      boundToHome(runtimePid);
      const runtimeArgs = command('ps', ['-p', String(runtimePid), '-o', 'command=']);
      requireValue(runtimeArgs.startsWith(`${bin} serve `) || runtimeArgs.startsWith(`${binary} serve `), 'Runtime API uses another binary');
      return candidate;
    },
    async http(url, body, headers) {
      const response = await fetch(url, { method: body === undefined ? 'GET' : 'POST', headers,
        body: body === undefined ? undefined : JSON.stringify(body), redirect: 'error', signal: AbortSignal.timeout(10000) });
      let size = 0; const chunks = [];
      for await (const chunk of response.body) { size += chunk.length; requireValue(size <= 1024 * 1024, 'HTTP response exceeds cap'); chunks.push(chunk); }
      const raw = Buffer.concat(chunks).toString('utf8');
      let bodyValue; try { bodyValue = JSON.parse(raw); } catch { bodyValue = raw; }
      return { status: response.status, body: bodyValue };
    },
    cli(args, { running = false } = {}) {
      return new Promise((resolve, reject) => {
        const child = spawn(bin, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
        children.add(child);
        let stdout = '', stderr = '', settled = false;
        const done = result => { if (!settled) { settled = true; clearTimeout(timer); resolve(result); } };
        const timer = setTimeout(() => { child.kill('SIGINT'); done({ code: null, error: 'Installed CLI timed out' }); }, 30000);
        child.stdout.on('data', chunk => {
          stdout += chunk;
          if (stdout.length > 1024 * 1024) { child.kill('SIGINT'); done({ code: null, error: 'CLI output exceeds cap' }); return; }
          if (running) {
            for (const line of stdout.split('\n')) {
              try { const value = JSON.parse(line); if (value.started === 'provider') done({ code: 0, json: value }); } catch { /* incomplete line */ }
            }
          }
        });
        child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-16384); });
        child.on('error', error => { children.delete(child); clearTimeout(timer); reject(error); });
        child.on('close', code => {
          children.delete(child);
          let json; for (const line of stdout.trim().split('\n').reverse()) { try { json = JSON.parse(line); break; } catch { /* log line */ } }
          done({ code, json, error: stderr });
        });
      });
    },
    async slots() { return fs.existsSync(slotRoot) ? fs.readdirSync(slotRoot).sort() : []; },
    async slot(cid) {
      const slot = path.join(slotRoot, safeCID(cid));
      return { path: slot, present: fs.existsSync(slot), signature: fs.existsSync(`${slot}.sig.json`) };
    },
    async store() { return fs.existsSync(storeFile) ? read(storeFile) : { grants: {}, pending: {} }; },
    async manifest(fixture) { return read(path.join(fixture.folder, 'capsule.json')); },
    async sourceMatches(fixture) {
      const manifest = read(path.join(fixture.folder, 'capsule.json'));
      const result = spawnSync('rg', ['--fixed-strings', '--files-with-matches', '-e', manifest.name, '-e', fixture.scheme,
        path.join(o.source, 'elastos/crates')], { encoding: 'utf8', timeout: 30000 });
      requireValue([0, 1].includes(result.status), 'Runtime source search failed');
      return result.stdout.trim() ? result.stdout.trim().split('\n').map(file => path.relative(o.source, file)) : [];
    },
    async restart() {
      requireValue(o.manageHome && homeChildren.length === 2, 'Home restart requires runner-owned installed serve and gateway CLI children (manageHome: true)');
      for (const child of homeChildren.slice().reverse()) await stopChild(child);
      homeChildren = [];
      // Stop stand-alone provider runs too. Only the saved grant may rebuild
      // the claim in the new Runtime process.
      for (const child of [...children]) await stopChild(child);
      await startHome();
      requireValue(gatewayOwnsListener(Number(o.runtimePid), Number(new URL(o.runtimeUrl).port)), 'Restarted Runtime listener owner differs');
      requireValue(gatewayOwnsListener(Number(o.gatewayPid), Number(new URL(o.gateway).port)), 'Restarted gateway listener owner differs');
    },
    async close() {
      const errors = [];
      for (const child of [...children].reverse()) {
        try { await stopChild(child); } catch (error) { errors.push(error.message); }
      }
      requireValue(errors.length === 0, errors.join('; '));
    },
  };
  return publicAdapter(o, io);
}

export async function main(args = process.argv.slice(2)) {
  const options = {};
  for (let i = 0; i < args.length; i += 2) {
    requireValue(['--config', '--out'].includes(args[i]) && args[i + 1], 'Usage: --config private.json --out receipt-dir');
    options[args[i].slice(2)] = args[i + 1];
  }
  requireValue(options.config && options.out, '--config and --out required');
  const out = path.resolve(options.out);
  fs.mkdirSync(out, { recursive: true, mode: 0o700 });
  let receipt;
  try {
    const o = read(options.config);
    o.source ||= path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
    o.provider ||= { folder: path.join(o.source, 'lab/third-party-standin/fixtures/provider'), scheme: 'standin-swap', operation: 'quote' };
    receipt = await runProof(installedAdapter(o), o);
  } catch (error) {
    receipt = { schema: 'elastos.p210.installed-proof/v1', mode: 'installed', result: 'FAIL', candidate: {}, error: error.message,
      rows: ROWS.map(([name, expected]) => ({ name, expected, observed: {}, status: 'FAIL', reason: error.message })) };
  }
  // Receipt contains selected observations only; private credentials are never
  // copied wholesale. Redact also values accidentally reflected by a server.
  let output = JSON.stringify(receipt, null, 2);
  try {
    const o = read(options.config); const c = read(o.credentials);
    const scrub = value => {
      if (typeof value === 'string' && value) output = output.split(JSON.stringify(value).slice(1, -1)).join('[REDACTED]');
      else if (value && typeof value === 'object') Object.values(value).forEach(scrub);
    };
    scrub(c);
  } catch { /* Identity failure can precede credential loading. */ }
  fs.writeFileSync(path.join(out, 'receipt.json'), output + '\n', { mode: 0o600 });
  fs.chmodSync(path.join(out, 'receipt.json'), 0o600);
  return JSON.parse(output);
}
if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().then(receipt => { console.log(receipt.result); process.exitCode = receipt.result === 'PASS' ? 0 : 1; })
    .catch(error => { console.error(error.message); process.exitCode = 1; });
}
