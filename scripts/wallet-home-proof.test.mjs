// Home's own question for a wallet of this browser. An empty proof is no
// connection, a cancelled request keeps a late yes from counting, and a wallet
// that keeps its address and chain is not told that the address changed.
import test from 'node:test';
import assert from 'node:assert/strict';
import { requireProductSmokePlaywright } from './product-smoke-browser.mjs';
import { fixture } from './lib/wallet-home-question-fixture.mjs';

const playwright = requireProductSmokePlaywright();
const SIGN = { metamask: 'personal_sign', unisat: 'signMessage' };

async function withQuestion(kind, options, check) {
  const browser = await playwright.chromium.launch({ headless: true });
  try {
    const f = await fixture(browser, kind, options);
    try {
      await check(f);
      assert.ok(await f.top.evaluate(() => testState.effects.length > 0), "the question must reach Home's wallet connector");
    } finally { await f.close(); }
  } finally { await browser.close(); }
}

async function signed(f, kind) {
  return f.top.evaluate((method) => testState.calls.filter((call) => call.method === method).length, SIGN[kind]);
}

async function readyAgain(f) {
  await f.top.evaluate(() => Object.defineProperty(testState, 'mode', {
    configurable: true, writable: true, value: 'approve',
  }));
}

for (const kind of ['metamask', 'unisat']) {
  test(`Home stops an empty signature from ${kind} before verification`, { timeout: 30000 }, async () => {
    await withQuestion(kind, {}, async (f) => {
      await f.top.evaluate(() => { window.proofOf = () => ''; });
      await f.press();
      await f.retry();
      assert.equal(await signed(f, kind), 1);
      assert.deepEqual(await f.top.evaluate(() => testState.runtimeCalls.map(({ url }) => url.split('/').at(-1))), ['challenge']);
      assert.deepEqual(await f.top.evaluate(() => [testState.linked, testState.receipts.length]), [false, 0]);
    });
  });

  test(`Cancel while Home prepares the proof of ${kind} asks for no signature`, { timeout: 30000 }, async () => {
    await withQuestion(kind, {}, async (f) => {
      await f.top.evaluate(() => {
        const send = runtimeFetch;
        window.runtimeFetch = async (url, init) => {
          const answer = await send(url, init);
          if (url.endsWith('/link/challenge')) await new Promise((resolve) => { testState.release = resolve; });
          return answer;
        };
      });
      await f.press();
      await f.top.waitForFunction(() => testState.release);
      await f.leave();
      await f.ended();
      await f.top.evaluate(() => testState.release());
      await f.top.waitForFunction(() => !homeWorks());
      assert.equal(await signed(f, kind), 0);
      assert.deepEqual(await f.top.evaluate(() => [testState.linked, testState.receipts.length]), [false, 0]);
    });
  });

  for (const [question, method] of [
    ['the address', kind === 'metamask' ? 'eth_requestAccounts' : 'requestAccounts'],
    ['the signature', kind === 'metamask' ? 'personal_sign' : 'signMessage'],
  ]) {
    test(`a late yes to ${question} after Cancel connects nothing for ${kind}`, { timeout: 30000 }, async () => {
      await withQuestion(kind, {}, async (f) => {
        await f.top.evaluate((method) => Object.defineProperty(testState, 'mode', {
          configurable: true,
          get() { return testState.calls.at(-1)?.method === method ? 'pending' : 'approve'; },
        }), method);
        await f.press();
        await f.top.waitForFunction((method) => testState.pending.some((entry) => entry.method === method), method);
        await f.leave();
        await f.ended();
        await f.top.evaluate(() => { const pending = testState.pending.shift(); pending.resolve(pending.result); });
        await f.top.waitForFunction(() => !homeWorks());
        assert.deepEqual(await f.top.evaluate(() => [testState.linked, testState.receipts.length]), [false, 0]);
        assert.equal(await f.top.evaluate(() => testState.challenges?.length ?? 0), question === 'the signature' ? 1 : 0, 'Home prepares nothing for a late address');
        assert.equal(await signed(f, kind), question === 'the signature' ? 1 : 0);
        await readyAgain(f);
        await f.again();
        await f.press();
        assert.deepEqual(await f.ended(), { done: true });
        assert.equal(await f.top.evaluate(() => testState.linked), true);
        assert.equal(await f.top.evaluate(() => testState.receipts.length), 1);
        assert.equal(await signed(f, kind), question === 'the signature' ? 2 : 1);
      });
    });

    test(`a late yes to ${question} after three minutes connects nothing for ${kind}`, { timeout: 30000 }, async () => {
      await withQuestion(kind, {}, async (f) => {
        await f.top.evaluate((method) => Object.defineProperty(testState, 'mode', {
          configurable: true,
          get() { return testState.calls.at(-1)?.method === method ? 'pending' : 'approve'; },
        }), method);
        await f.press();
        await f.top.waitForFunction((method) => testState.pending.some((entry) => entry.method === method), method);
        await f.top.clock.runFor(3 * 60 * 1000);
        await f.retry();
        await f.top.evaluate(() => { const pending = testState.pending.shift(); pending.resolve(pending.result); });
        await f.top.waitForFunction(() => !homeWorks());
        assert.deepEqual(await f.top.evaluate(() => [testState.linked, testState.receipts.length]), [false, 0]);
        assert.equal(await f.top.evaluate(() => testState.challenges?.length ?? 0), question === 'the signature' ? 1 : 0, 'Home prepares nothing for a late address');
        assert.equal(await signed(f, kind), question === 'the signature' ? 1 : 0);
        await readyAgain(f);
        await f.press();
        assert.deepEqual(await f.ended(), { done: true });
        assert.equal(await f.top.evaluate(() => testState.linked), true);
        assert.equal(await f.top.evaluate(() => testState.receipts.length), 1);
        assert.equal(await signed(f, kind), question === 'the signature' ? 2 : 1);
      });
    });
  }
}

test('MetaMask that stays on another chain is not told that the address changed', { timeout: 30000 }, async () => {
  await withQuestion('metamask', { requests: 'transaction' }, async (f) => {
    await f.top.evaluate(() => { testState.refuseSwitch = true; });
    await f.press();
    const ended = await f.ended();
    assert.match(ended.says, /address and chain/);
    assert.doesNotMatch(ended.says, /another address/);
    assert.equal(await f.top.evaluate(() => testState.receipts.filter((body) => body.transaction_hash).length), 0);
  });
});
