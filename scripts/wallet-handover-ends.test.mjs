import test from 'node:test';
import assert from 'node:assert/strict';
import { requireProductSmokePlaywright } from './product-smoke-browser.mjs';
import { fixture } from './lib/wallet-home-question-fixture.mjs';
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
const press = f => f.press();
// Home cannot write down a result. A no still reaches it, so a false one would show.
const cannotRecord = f => f.top.evaluate(() => {
  const send = runtimeFetch;
  testState.tried = [];
  window.runtimeFetch = (url, init) => {
    const body = JSON.parse(init.body);
    if (!url.endsWith('/complete') || body.declined) return send(url, init);
    testState.tried.push(body);
    return Promise.reject(Error('fixture recording failed'));
  };
});
const UNSURE = /^Home could not confirm the result\./;
const NO = /^Your wallet said no\. Nothing was signed\./;
const OTHER_ADDRESS = /^Your wallet uses another address now\./;
const OTHER_CHAIN = /^Select this wallet address and chain, then try again\./;
const NOT_ASKED = /^Your wallet was not asked, so nothing was signed\./;
const NOT_OFFERED = /^No wallet in this browser offers this address now\. Unlock your wallet .* Nothing was signed\.$/;
const again = async f => { await f.again(); await press(f); assert.deepEqual(await f.ended(), { done: true }); return { told: 'sent', asked: 1 }; };
const stopWaiting = async f => {
  await f.top.waitForFunction(() => testState.pending.length);
  await f.leave();
};

// `told`: nothing, "not asked", "declined" or "sent". `status`: what Home still has.
// `says`: how Home's question ended.
const ENDS = [
  // Before the handover: the request waits as before, and the next question sends it.
  { name: 'another address is chosen in MetaMask', before: set({ walletAddress: OTHER }),
    says: NOT_OFFERED, told: 'nothing', status: 'pending', asked: 0,
    after: async f => { await set({ walletAddress: null })(f); return again(f); } },
  { name: 'MetaMask is slow to name its address', before: f => f.top.evaluate(() => { testState.wallets[0].probePending = true; }),
    pass: f => f.top.clock.runFor(1000),
    says: NOT_OFFERED, told: 'nothing', status: 'pending', asked: 0,
    after: async f => { await f.top.evaluate(() => { testState.wallets[0].probePending = false; }); return again(f); } },
  { name: 'Home has no yes for it yet', before: set({ mode: 'unconfirmed' }),
    says: NOT_ASKED, told: 'nothing', status: 'pending', asked: 0 },
  // After the handover and before MetaMask is asked: surely nothing.
  { name: 'the address changes during the handover', before: set({ accountDuringHandoff: OTHER }),
    says: OTHER_ADDRESS, told: 'not asked', status: 'rejected', asked: 0 },
  { name: 'MetaMask stays on another chain', before: set({ refuseSwitch: true }),
    says: OTHER_CHAIN, told: 'not asked', status: 'rejected', asked: 0 },
  { name: 'MetaMask cannot change the chain', before: set({ refuseSwitch: 'reject', switchRejection: { code: -32002, message: 'Already pending' } }),
    says: NOT_ASKED, told: 'not asked', status: 'rejected', asked: 0 },
  { name: 'the person says no to the other chain', before: set({ refuseSwitch: 'reject', switchRejection: { code: 4001, message: 'User rejected the request.' } }),
    says: NO, told: 'declined', status: 'rejected', asked: 0 },
  { name: 'the person cancels before MetaMask is asked',
    before: f => f.top.evaluate(() => { const send = runtimeFetch; window.runtimeFetch = async (url, init) => {
      const reply = await send(url, init);
      if (url.endsWith('/handoff')) document.querySelector('dialog.home-question .home-question-buttons > button:not(.home-question-yes)').click();
      return reply;
    }; }),
    says: /^You said no/, told: 'not asked', status: 'rejected', asked: 0 },
  // MetaMask was asked.
  { name: 'the person says no to the payment', before: set({ mode: 'decline' }),
    says: NO, told: 'declined', status: 'rejected', asked: 1 },
  { name: 'MetaMask fails after it was asked', before: set({ requestError: { method: 'eth_sendTransaction', message: 'Internal JSON-RPC error.' } }),
    says: UNSURE, told: 'nothing', status: 'approved', asked: 1 },
  { name: 'MetaMask answers without a number', before: set({ mode: 'pending' }),
    pass: async f => { await f.top.waitForFunction(() => testState.pending.length); await f.top.evaluate(() => testState.pending.pop().resolve('0x12')); },
    says: UNSURE, told: 'nothing', status: 'approved', asked: 1 },
  { name: 'MetaMask does not answer', before: set({ mode: 'pending' }),
    pass: async f => {
      await f.top.waitForFunction(() => testState.pending.length);
      await f.top.clock.runFor(61000);
      assert.equal(await f.top.evaluate(() => window.ended), null, 'Home keeps waiting for the wallet');
      await f.leave();
    },
    says: UNSURE, told: 'nothing', status: 'approved', asked: 1,
    // The late answer still counts, whichever it is.
    after: async f => { await answer('eth_sendTransaction')(f); await f.top.waitForFunction(() => testState.receipts.length); return { told: 'sent', asked: 1 }; } },
  { name: 'the person stops waiting while MetaMask asks, and the answer is no', before: set({ mode: 'pending' }),
    pass: stopWaiting, says: UNSURE, told: 'nothing', status: 'approved', asked: 1,
    after: async f => { await answer('eth_sendTransaction', { code: 4001 })(f); await f.top.waitForFunction(() => testState.declines?.length); return { told: 'declined', asked: 1 }; } },
  { name: 'the person stops waiting while MetaMask asks, and the answer is yes', before: set({ mode: 'pending' }),
    pass: stopWaiting, says: UNSURE, told: 'nothing', status: 'approved', asked: 1,
    after: async f => { await answer('eth_sendTransaction')(f); await f.top.waitForFunction(() => testState.receipts.length); return { told: 'sent', asked: 1 }; } },
  { name: 'Home cannot record the payment',
    before: cannotRecord,
    says: UNSURE, told: 'nothing', status: 'approved', asked: 1,
    after: async f => {
      assert.deepEqual(await f.top.evaluate(() => testState.tried.map(body => body.transaction_hash)), ['0x' + 'aa'.repeat(32)]);
      return { told: 'nothing', asked: 1 };
    } },
  { name: 'the payment is made', before: async () => {}, says: null, told: 'sent', status: undefined, asked: 1 },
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
    const f = await fixture(browser, 'metamask', { requests: 'transaction',
      wallets: [{ rdns: 'io.metamask', uuid: 'test', name: 'MetaMask', icon: null }] });
    try {
      await end.before(f);
      await press(f);
      await end.pass?.(f);
      const ended = await f.ended();
      // The last word to Home is spoken when Home's own work is over.
      if (end.told !== 'nothing') await f.top.waitForFunction(() => !homeWorks());
      assert.deepEqual(await known(f), { told: end.told, status: end.status, asked: end.asked });
      if (end.says) {
        assert.match(ended.says, end.says);
        assert.equal(ended.unsure, end.says === UNSURE);
      } else assert.deepEqual(ended, { done: true });
      if (end.after) {
        const { told, asked } = await end.after(f);
        const late = await known(f);
        assert.deepEqual({ told: late.told, asked: late.asked }, { told, asked });
      }
    } finally { await f.close(); }
  } finally { await browser.close(); }
});

for (const kind of ['metamask', 'unisat']) {
  test(`Home cannot record a successful ${kind} signature`, { timeout: 30000 }, async () => {
    const browser = await playwright.chromium.launch({ headless: true });
    try {
      const f = await fixture(browser, kind, { requests: true });
      try {
        await cannotRecord(f);
        await press(f);
        const ended = await f.ended();
        await f.top.waitForFunction(() => !homeWorks());
        const method = kind === 'metamask' ? 'personal_sign' : 'signMessage';
        assert.match(ended.says, UNSURE);
        assert.equal(ended.unsure, true);
        assert.equal(await f.top.evaluate((method) => testState.calls.filter((call) => call.method === method).length, method), 1);
        assert.deepEqual(await f.top.evaluate((kind) => testState.tried.map((body) => body.signature === proofOf(kind, testState.address, 'Isolated app request')), kind), [true]);
        assert.equal(await f.top.evaluate(() => (testState.declines || []).length), 0);
        assert.equal(await f.top.evaluate(() => testState.receipts.length), 0);
        assert.equal(await f.top.evaluate(() => testState.requests[0]?.status), 'approved');
      } finally { await f.close(); }
    } finally { await browser.close(); }
  });
}

test('a wallet that was asked is never told as not asked, also when Home hears of its no late', { timeout: 30000 }, async () => {
  const browser = await playwright.chromium.launch({ headless: true });
  try {
    const f = await fixture(browser, 'metamask', { requests: 'transaction' });
    try {
      // Runtime took the handover, and its reply was lost: nothing is told, so it stays not known.
      await set({ lostHandoff: true })(f);
      await press(f);
      const ended = await f.ended();
      assert.deepEqual(await known(f), { told: 'nothing', status: 'approved', asked: 0 });
      assert.match(ended.says, UNSURE);
      assert.equal(ended.unsure, true);
    } finally { await f.close(); }
  } finally { await browser.close(); }
});

test('UniSat on another chain than Bitcoin asks for Bitcoin and connects after that', { timeout: 30000 }, async () => {
  const browser = await playwright.chromium.launch({ headless: true });
  try {
    const f = await fixture(browser, 'unisat');
    try {
      await set({ network: 'unknown' })(f);
      await press(f);
      await f.retry();
      assert.equal(await f.status.textContent(), 'Switch UniSat to Bitcoin, then try again.');
      assert.equal(await f.top.evaluate(() => testState.receipts.length), 0);
      await set({ network: 'livenet' })(f);
      await press(f);
      assert.deepEqual(await f.ended(), { done: true });
      assert.equal(await f.top.evaluate(() => testState.receipts.length), 1);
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
  const ended = rows.filter({ hasText: 'You said this was not sent' });
  await ended.waitFor();
  // The person's word is no proof: how much went to whom and the warning stay.
  assert.match(await ended.innerText(), new RegExp(`1 ELA on Elastos Smart Chain to ${OTHER}`));
  assert((await ended.innerText()).includes(WAITS));
  assert.equal(await ended.locator('.wallet-activity-icon').textContent(), '!');
  assert(!(await rows.filter({ hasText: 'but your wallet reported it as sent' }).innerText()).includes(WAITS), 'of that one it is known');
  assert.deepEqual(sent, [{ not_sent: true }, { not_sent: true }]);
  assert.equal(await frame.locator('[data-wallet-payment]').count(), 0);
});
