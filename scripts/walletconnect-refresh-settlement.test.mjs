import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {runInNewContext} from 'node:vm';
import {refreshWalletWindow} from './lib/walletconnect-window-refresh.mjs';
import { spoken } from "./words.mjs";

const source = spoken(readFileSync(new URL('../capsules/wallet-walletconnect/browser/wallet-walletconnect.js', import.meta.url), 'utf8'));

function refreshFrame() {
  const window = new EventTarget(), document = new EventTarget();
  const frame = {evaluate: (fn, id) => runInNewContext(`(${fn})(id)`, {
    window, document, id, CustomEvent, setTimeout, clearTimeout,
  })};
  return {window, document, frame};
}

test('the window harness requests a fresh settlement after both named reads lose to background reads', {timeout: 1000}, async () => {
  const {window, document, frame} = refreshFrame();
  const events = [], ids = [];
  const state = {
    document, CustomEvent, frameHomeToken: 'fixture', launchExpired: false,
    walletStateRevision: 0, linkedAccounts: [],
    async loadWalletState(generation) {
      if (generation === 1 || generation === 3) await refresh();
      return generation === state.walletStateRevision;
    },
  };
  const start = source.indexOf('let requestedWalletRefresh');
  const end = source.indexOf('async function loadWalletState', start);
  const refresh = runInNewContext(source.slice(start, end) + '\nrefreshWalletState', state);
  document.addEventListener('elastos-walletconnect-connection-settled', ({detail}) => events.push(detail));
  window.addEventListener('focus', ({detail}) => {
    ids.push(detail.requestId);
    refresh(detail.requestId);
  });
  await refreshWalletWindow(frame);
  assert.equal(ids.length, 2);
  assert.notEqual(ids[0], ids[1]);
  assert.deepEqual(events.map(e => [e.requestId, e.generation, e.applied]), [
    [undefined, 2, true], [undefined, 4, true], [ids[0], 3, false], [ids[1], 5, true],
  ]);
});

test('the window harness rejects repeated unapplied reads and a wrong account count', async () => {
  const {window, document, frame} = refreshFrame();
  let attempts = 0, applied = false;
  window.addEventListener('focus', ({detail}) => {
    attempts++;
    document.dispatchEvent(new CustomEvent('elastos-walletconnect-connection-settled', {
      detail: {requestId: detail.requestId, applied, accounts: 1},
    }));
  });
  await assert.rejects(refreshWalletWindow(frame), /expected applied=true/);
  assert.equal(attempts, 3);
  await refreshWalletWindow(frame, {applied: false});
  assert.equal(attempts, 4, 'an expected failure is read once');
  applied = true;
  await assert.rejects(refreshWalletWindow(frame, {applied: true, accounts: 2}), /expected accounts=2/);
  assert.equal(attempts, 5);
});

test('a background WalletConnect read cannot consume a named refresh settlement', {timeout: 1000}, async () => {
  const start = source.indexOf('let requestedWalletRefresh');
  const end = source.indexOf('function copyFeedbackKey', start);
  assert.ok(start >= 0 && end > start);
  const events = [], reads = [];
  const retryStarted = Promise.withResolvers();
  const refresh = runInNewContext(source.slice(start, end) + '\nrefreshWalletState', {
    frameHomeToken: 'fixture',
    launchExpired: false,
    CONNECTOR_ID: 'wallet-walletconnect',
    walletStateRevision: 0,
    accountsLoaded: true,
    linkedAccounts: [],
    requests: [],
    selectedId: undefined,
    activeRequest: undefined,
    outcome: undefined,
    requestOutcomes: new Map(),
    homeReadFailed: false,
    shellHeaders: () => ({}),
    fetchJson: path => path.endsWith('/accounts')
      ? new Promise(resolve => {
          reads.push(accounts => resolve({accounts}));
          if (reads.length === 3) retryStarted.resolve();
        })
      : Promise.resolve({approval_requests: []}),
    signableRequest: () => false,
    draw() {},
    document: {dispatchEvent: event => events.push(event)},
    CustomEvent,
  });

  const action = refresh('action');
  await Promise.resolve();
  const background = refresh();
  assert.equal(reads.length, 2);
  reads[1]([{address: 'background'}]);
  await background;
  reads[0]([{address: 'stale'}]);
  await retryStarted.promise;
  assert.deepEqual(events.map(event => [event.detail.requestId, event.detail.generation]), [[undefined, 2]]);
  assert.equal(reads.length, 3);
  reads[2]([{address: 'first'}, {address: 'second'}]);
  await action;
  assert.deepEqual(events.map(event => [event.type, event.detail.requestId, event.detail.generation, event.detail.applied, event.detail.accounts]), [
    ['elastos-walletconnect-connection-settled', undefined, 2, true, 1],
    ['elastos-walletconnect-connection-settled', 'action', 3, true, 2],
  ]);
});

for (const scenario of ['retry limit', 'expired launch', 'missing token']) {
  test(`a superseded WalletConnect refresh stops at the ${scenario}`, async () => {
    const start = source.indexOf('let requestedWalletRefresh');
    const end = source.indexOf('async function loadWalletState', start);
    assert.ok(start >= 0 && end > start);
    const events = [], reads = [];
    const state = {
      frameHomeToken: 'fixture',
      launchExpired: false,
      walletStateRevision: 0,
      linkedAccounts: [],
      loadWalletState: generation => new Promise(resolve => {
        reads.push(() => resolve(generation === state.walletStateRevision));
      }),
      document: {dispatchEvent: event => events.push(event.detail)},
      CustomEvent,
    };
    const refresh = runInNewContext(source.slice(start, end) + '\nrefreshWalletState', state);
    const named = refresh('named');
    await Promise.resolve();
    async function overtake(index) {
      const background = refresh();
      reads[index + 1]();
      await background;
      if (scenario === 'expired launch') state.launchExpired = true;
      if (scenario === 'missing token') state.frameHomeToken = '';
      reads[index]();
      await Promise.resolve();
    }
    await overtake(0);
    if (scenario === 'retry limit') await overtake(2);
    assert.equal(reads.length, scenario === 'retry limit' ? 4 : 2);
    await named;
    assert.deepEqual(events.filter(event => event.requestId === 'named').map(event => event.applied), [false]);
  });
}
