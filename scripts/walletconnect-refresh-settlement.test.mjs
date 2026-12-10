import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {runInNewContext} from 'node:vm';

const source = readFileSync(new URL('../capsules/wallet-walletconnect/browser/wallet-walletconnect.js', import.meta.url), 'utf8');

test('a background WalletConnect read cannot consume a named refresh settlement', {timeout: 1000}, async () => {
  const start = source.indexOf('let requestedWalletRefresh');
  const end = source.indexOf('function copyFeedbackKey', start);
  assert.ok(start >= 0 && end > start);
  const events = [], reads = [];
  const retryStarted = Promise.withResolvers();
  const refresh = runInNewContext(source.slice(start, end) + '\nrefreshWalletState', {
    frameHomeToken: 'fixture',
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
