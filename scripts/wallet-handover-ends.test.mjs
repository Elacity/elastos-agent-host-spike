import test from 'node:test';
import assert from 'node:assert/strict';
import { requireProductSmokePlaywright } from './product-smoke-browser.mjs';
import { fixture } from './lib/wallet-extension-window-fixture.mjs';
import { runtimeView } from './lib/wallet-runtime-browser.mjs';

// Home hands a payment over to MetaMask. The table has every way in which that
// can end, and what Home is told about it. Only "surely nothing was signed" is
// told as declined, because that frees the payment. What MetaMask did not
// answer is never told as anything, so nobody pays for it twice.
const playwright = requireProductSmokePlaywright();
const OTHER = '0x' + '2'.repeat(40);
const set = value => f => f.top.evaluate(value => Object.assign(testState, value), value);
const answer = (method, error) => async f => {
  await f.top.waitForFunction(method => testState.pending.some(entry => entry.method === method), method);
  await f.top.evaluate(({ method, error }) => {
    const [entry] = testState.pending.splice(testState.pending.findIndex(entry => entry.method === method), 1);
    if (error) entry.reject(error); else entry.resolve(entry.result);
  }, { method, error });
};
const press = f => f.action('send-request').click();

// `told`: nothing, "not asked", "declined" or "sent". `state`: what Home still has.
const ENDS = [
  // Before the handover: the request waits as before, and the same press sends it.
  { name: 'another address is chosen in MetaMask', before: set({ walletAddress: OTHER }),
    window: 'request-unsendable', told: 'nothing', status: 'pending', asked: 0,
    after: async f => {
      await set({ walletAddress: null })(f);
      await f.action('refresh-status').click(); await f.state('transaction-waiting');
      await press(f); await f.state('transaction-done');
      return { told: 'sent', asked: 1 };
    } },
  { name: 'MetaMask is slow to name its address', before: f => f.top.evaluate(() => { testState.wallets[0].probePending = true; }),
    pass: f => f.top.clock.runFor(1000),
    window: 'request-unsendable', told: 'nothing', status: 'pending', asked: 0,
    after: async f => {
      await f.top.evaluate(() => { testState.wallets[0].probePending = false; });
      await f.action('refresh-status').click(); await f.state('transaction-waiting');
      await press(f); await f.state('transaction-done');
      return { told: 'sent', asked: 1 };
    } },
  { name: 'Home has no yes for it yet', before: set({ mode: 'unconfirmed' }),
    window: 'home-wallet-required', told: 'nothing', status: 'pending', asked: 0, ownWords: true },
  // After the handover and before MetaMask is asked: surely nothing.
  { name: 'the address changes during the handover', before: set({ accountDuringHandoff: OTHER }),
    window: 'request-consumed', told: 'not asked', status: 'rejected', asked: 0 },
  { name: 'MetaMask stays on another chain', before: set({ refuseSwitch: true }),
    window: 'request-consumed', told: 'not asked', status: 'rejected', asked: 0 },
  { name: 'MetaMask cannot change the chain', before: set({ refuseSwitch: 'reject', switchRejection: { code: -32002, message: 'Already pending' } }),
    window: 'transaction-wallet-error', told: 'not asked', status: 'rejected', asked: 0,
    says: /^Nothing was sent\. Home could not ask your wallet\./m },
  { name: 'the person says no to the other chain', before: set({ refuseSwitch: 'reject', switchRejection: { code: 4001, message: 'User rejected the request.' } }),
    window: 'transaction-declined', told: 'declined', status: 'rejected', asked: 0 },
  { name: 'the window is closed before MetaMask is asked',
    before: f => f.top.evaluate(() => { const send = runtimeFetch; window.runtimeFetch = async (url, init) => {
      const reply = await send(url, init);
      if (url.endsWith('/handoff')) document.querySelector('iframe').remove();
      return reply;
    }; }),
    window: null, told: 'not asked', status: 'rejected', asked: 0 },
  // MetaMask was asked.
  { name: 'the person says no to the payment', before: set({ mode: 'decline' }),
    window: 'transaction-declined', told: 'declined', status: 'rejected', asked: 1 },
  { name: 'MetaMask fails after it was asked', before: set({ requestError: { method: 'eth_sendTransaction', message: 'Internal JSON-RPC error.' } }),
    window: 'transaction-wallet-error', told: 'nothing', status: 'approved', asked: 1, says: /may have been sent/ },
  { name: 'MetaMask answers without a number', before: set({ mode: 'pending' }),
    pass: async f => { await f.top.waitForFunction(() => testState.pending.length); await f.top.evaluate(() => testState.pending.pop().resolve('0x12')); },
    window: 'transaction-wallet-error', told: 'nothing', status: 'approved', asked: 1, says: /may have been sent/ },
  { name: 'MetaMask does not answer', before: set({ mode: 'pending' }),
    pass: f => f.top.clock.runFor(61000),
    window: 'transaction-timeout', told: 'nothing', status: 'approved', asked: 1,
    // The late answer still counts, whichever it is.
    after: async f => { await answer('eth_sendTransaction')(f); await f.top.waitForFunction(() => testState.receipts.length); return { told: 'sent', asked: 1 }; } },
  { name: 'the window is closed while MetaMask asks, and the answer is no', before: set({ mode: 'pending' }),
    pass: async f => { await f.top.waitForFunction(() => testState.pending.length); await f.top.evaluate(() => document.querySelector('iframe').remove()); },
    window: null, told: 'nothing', status: 'approved', asked: 1,
    after: async f => { await answer('eth_sendTransaction', { code: 4001 })(f); await f.top.waitForFunction(() => testState.declines?.length); return { told: 'declined', asked: 1 }; } },
  { name: 'the window is closed while MetaMask asks, and the answer is yes', before: set({ mode: 'pending' }),
    pass: async f => { await f.top.waitForFunction(() => testState.pending.length); await f.top.evaluate(() => document.querySelector('iframe').remove()); },
    window: null, told: 'nothing', status: 'approved', asked: 1,
    after: async f => { await answer('eth_sendTransaction')(f); await f.top.waitForFunction(() => testState.receipts.length); return { told: 'sent', asked: 1 }; } },
  { name: 'the payment is made', before: async () => {}, window: 'transaction-done', told: 'sent', status: undefined, asked: 1 },
];

async function known(f) {
  return f.top.evaluate(() => {
    const declines = testState.declines || [], sent = testState.receipts.filter(body => body.transaction_hash);
    if (declines.length + sent.length > 1) return { told: 'twice' };
    const [no] = declines;
    return { told: sent.length ? 'sent' : !no ? 'nothing' : no.not_asked ? 'not asked' : 'declined',
      status: testState.requests[0]?.status,
      asked: testState.calls.filter(call => call.method === 'eth_sendTransaction' && !call.wallet).length };
  });
}

for (const end of ENDS) test(`a handover to MetaMask ends: ${end.name}`, { timeout: 30000 }, async () => {
  const browser = await playwright.chromium.launch({ headless: true });
  try {
    const f = await fixture(browser, 'metamask', { saved: true, requests: 'transaction', pictures: false,
      wallets: [{ rdns: 'io.metamask', uuid: 'test', name: 'MetaMask', icon: null }] });
    try {
      await f.state('transaction-waiting');
      await end.before(f);
      await press(f);
      await end.pass?.(f);
      if (end.window) await f.state(end.window);
      else await f.top.waitForFunction(asked => document.querySelector('iframe') === null && (asked || !homeWorks()), end.asked > 0);
      // The last word to Home is spoken when Home's own work is over.
      if (end.told !== 'nothing') await f.top.waitForFunction(() => !homeWorks());
      assert.deepEqual(await known(f), { told: end.told, status: end.status, asked: end.asked });
      if (end.window && !end.ownWords) await f.assertShared();
      if (end.says) assert.match(await f.frame.locator('body').innerText(), end.says);
      if (end.told === 'not asked' && end.window) assert.doesNotMatch(await f.frame.locator('body').innerText(), /may have been sent/);
      if (end.after) {
        const { told, asked } = await end.after(f);
        const late = await known(f);
        assert.deepEqual({ told: late.told, asked: late.asked }, { told, asked });
      }
    } finally { await f.close(); }
  } finally { await browser.close(); }
});

test('a wallet that was asked is never told as not asked, also when Home hears of its no late', { timeout: 30000 }, async () => {
  const browser = await playwright.chromium.launch({ headless: true });
  try {
    const f = await fixture(browser, 'metamask', { saved: true, requests: 'transaction', pictures: false });
    try {
      // Runtime took the handover, and its reply was lost: nothing is told, so it stays not known.
      await set({ lostHandoff: true })(f);
      await press(f); await f.state('transaction-wallet-error');
      assert.deepEqual(await known(f), { told: 'nothing', status: 'approved', asked: 0 });
      assert.match(await f.frame.locator('body').innerText(), /may have been sent/);
    } finally { await f.close(); }
  } finally { await browser.close(); }
});

const now = () => Math.floor(Date.now() / 1000);
const HASH = '0x' + 'ab'.repeat(32), ME = '0x' + '1'.repeat(40);
const handedOver = (id, more = {}) => ({ request_id: id, status: 'approved', intent: 'transaction_intent', proof_type: 'siwe', connector_id: 'wallet-metamask',
  account_id: 'outside', capsule_id: 'browser', requesting_app_name: 'Browser', reason: 'Browser asks you to send a payment on Elastos Smart Chain.',
  address: ME, chain_namespace: 'eip155:20', created_at: now() - 900, approved_at: now() - 890, expires_at: now() - 300,
  review: { kind: 'payment', transaction: { chain_id: 20, from: ME, to: OTHER, value: '0xde0b6b3a7640000', data: '0x', nonce: '0x7', gas_limit: '0x5208', gas_price: '0x3b9aca00' } }, ...more });
const account = { account_id: 'managed', chain_namespace: 'eip155:20', address: '0x' + '3'.repeat(40), proof_type: 'managed_evm', label: 'Main' };
const WAITS = 'Your wallet got a request from Home, and nobody knows how it ended. If it was a payment and you pay again before you know, you could pay twice.';

test('Activity says what nobody knows, looks at the chain, and lets only the person end it', { timeout: 60000 }, async t => {
  const looks = [{ body: { number_used: false } }, { body: { number_used: true } }, { body: { number_used: null } }, 'lost'], sent = [];
  let release, refuse = true;
  const state = { accounts: [account], approvals: [
    { ...handedOver('request:paid'), status: 'completed', created_at: now() - 60, transaction_hash: HASH },
    { ...handedOver('request:no'), status: 'rejected', created_at: now() - 70, wallet_outcome: 'not_asked' },
    { ...handedOver('request:wrong'), status: 'rejected', created_at: now() - 80, wallet_outcome: 'owner_not_sent', transaction_hash: HASH },
    { ...handedOver('request:early'), status: 'expired', created_at: now() - 90, approved_at: undefined },
    handedOver('request:open', { status: 'expired' }),
    // Another request waits, and Activity opens all the same.
    { ...handedOver('request:waits'), status: 'pending', created_at: now() - 100, approved_at: undefined, expires_at: now() + 600, intent: 'browser_personal_sign', review: undefined }] };
  state.answer = async (path, input) => {
    if (path === 'POST /api/apps/wallet/wallet/activity/check' && input?.request_id) {
      sent.push(input);
      await new Promise(resolve => { release = resolve; });
      return looks.shift();
    }
    if (path === 'POST /api/apps/wallet/wallet/approvals/request%3Aopen/reject') {
      sent.push(input);
      if (refuse) return { body: 'wallet approval request cannot be rejected', status: 400 };
      Object.assign(state.approvals[4], { status: 'rejected', wallet_outcome: 'owner_not_sent' });
      return { body: { receipt_status: 'not_sent' } };
    }
  };
  const { frame } = await runtimeView(t, 'wallet', state);
  await frame.locator('#wallet-total-balance:not(.is-loading)').waitFor();
  await frame.getByRole('button', { name: 'Activity, 1 pending', exact: true }).click();
  const rows = frame.locator('#wallet-activity-drawer .wallet-activity-row'), open = rows.nth(0);
  await rows.nth(5).waitFor();
  assert.deepEqual(await rows.locator('strong').allTextContents(), [
    'Browser · Home does not know whether your wallet sent this', 'Browser · Sent transaction', 'Browser · Not sent. Your wallet was not asked.',
    'Browser · You said it was not sent, but your wallet reported it as sent', 'Browser · Expired transaction request', 'Browser · Sign a message']);
  assert.match(await open.innerText(), new RegExp(`1 ELA on Elastos Smart Chain to ${OTHER}`));
  assert(( await open.innerText()).includes(WAITS));
  assert.equal(await frame.locator('[data-wallet-payment]').count(), 2, 'only what nobody knows can be ended');
  const look = open.getByRole('button', { name: 'Look at the chain', exact: true }), end = open.getByRole('button', { name: 'It was not sent', exact: true });
  for (const says of ['The chain does not have this request yet. If your wallet still asks you about it, say no there first.',
    'This address has sent something since then. It may be this request. Look for it in your wallet.',
    'Home could not look at the chain. Nothing changed. Try again.', 'Home could not look at the chain. Nothing changed. Try again.']) {
    release = null;
    await look.press('Enter');
    await open.getByRole('status').filter({ hasText: 'Home looks at the chain.' }).waitFor();
    assert(await look.isDisabled() && await end.isDisabled(), 'one look at a time');
    while (!release) await new Promise(resolve => setTimeout(resolve, 5));
    release();
    await open.getByRole('status').filter({ hasText: says }).waitFor();
    assert(await look.isEnabled() && await end.isEnabled());
  }
  assert.deepEqual(sent.splice(0), Array(4).fill({ request_id: 'request:open' }), 'a look ends nothing');
  assert.equal(await rows.locator('strong').first().textContent(), 'Browser · Home does not know whether your wallet sent this');

  const sheet = frame.locator('#wallet-modal');
  await end.click();
  await sheet.getByRole('heading', { name: 'Was this request not sent?' }).waitFor();
  assert.match(await sheet.innerText(), new RegExp(`1 ELA on Elastos Smart Chain to ${OTHER}`));
  assert.match(await sheet.innerText(), /you could pay twice/);
  await sheet.getByRole('button', { name: 'Go back', exact: true }).click();
  assert.deepEqual(sent, [], 'the first press ends nothing');
  await end.click();
  await sheet.getByRole('button', { name: 'It was not sent', exact: true }).click();
  await frame.locator('#wallet-status').filter({ hasText: 'Nothing was ended. Your wallet may have answered meanwhile. Look at the request again.' }).waitFor();
  await end.waitFor();
  refuse = false;
  await end.click();
  await sheet.getByRole('button', { name: 'It was not sent', exact: true }).click();
  await frame.locator('#wallet-status').filter({ hasText: 'Ended as not sent. You can start it again in the app that asked for it.' }).waitFor();
  await rows.filter({ hasText: 'You said this was not sent' }).waitFor();
  assert.deepEqual(sent, [{ not_sent: true }, { not_sent: true }]);
  assert.equal(await frame.locator('[data-wallet-payment]').count(), 0);
});
