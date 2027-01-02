// Connect in the sealed Wallet opens Home's own question in the same browser.
// The window of Wallet hands on only the number; Home's page asks the person.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFile } from 'node:fs/promises';
import { createHome, presentKept, serve, soon } from './lib/app-screen-fixture.mjs';
import { SCREEN_PAGE } from './lib/screen-page.mjs';
import { answerWallet, openConnection, proofOf } from './lib/wallet-home-answers.mjs';
import { importProductSmokePlaywright, productSmokeLaunchOptions } from './product-smoke-browser.mjs';

const SCREENS = JSON.parse(await readFile(new URL('../capsules/_next/wallet/tests/screens.json', import.meta.url), 'utf8'));
const NUMBER = '0123456789abcdef0123456789abcdef';
const ADDRESS = `0x${'2'.repeat(40)}`;
const BITCOIN = 'bc1q9vza2e8x573nczrlzms0wvx3gsqjx7vavgkx0l';
const ASKED = ['eth_requestAccounts', 'personal_sign', 'requestAccounts', 'signMessage'];

const DESKTOP = `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1">
<style>body{margin:0}iframe{border:0;width:100vw;height:100vh;display:block}</style>
<iframe id="app" title="Wallet" sandbox="allow-downloads allow-forms allow-modals allow-pointer-lock allow-scripts"></iframe>
<script type="module">
  import { answerWalletQuestion, createWalletQuestion, walletQuestionPost } from '/apps/home/home-wallet-question.js';
  import { walletEffectForHome } from '/apps/home/home-wallet-connector-host.js';
  import { fetchJson } from '/apps/home/shell-core.js';
  window.heard = [];
  const question = createWalletQuestion({ document, wallets: walletEffectForHome });
  addEventListener('message', (event) => {
    window.heard.push(event.data);
    if (event.data?.type !== 'elastos.home.wallet-question.request/v1') return;
    answerWalletQuestion(event.data.number, {
      question, post: walletQuestionPost(fetchJson),
    }).then(() => event.source.postMessage({
      type: 'elastos.home.wallet-question.result/v1', requestId: event.data.requestId,
    }, '*'));
  });
  document.querySelector('#app').src = '${SCREEN_PAGE}?app=wallet&title=Wallet&run=r1&home_origin='
    + encodeURIComponent(location.origin) + '#home_token=t1';
</script>`;

function installWallets({ kind, address }) {
  if (window !== window.top) return;
  window.testState = { address, calls: [], linked: false };
  const provider = {
    on() {},
    async request({ method, params }) {
      testState.calls.push({ method });
      if (method === 'eth_accounts' || method === 'eth_requestAccounts') return [testState.address];
      if (method === 'eth_chainId') return '0x1';
      return proofOf(kind, params[1], params[0]);
    },
    async requestAccounts() { testState.calls.push({ method: 'requestAccounts' }); return [testState.address]; },
    async getAccounts() { testState.calls.push({ method: 'getAccounts' }); return [testState.address]; },
    async getNetwork() { return 'livenet'; },
    async signMessage(words) { testState.calls.push({ method: 'signMessage' }); return proofOf(kind, testState.address, words); },
  };
  window.addEventListener('eip6963:requestProvider', () => {
    window.dispatchEvent(new CustomEvent('eip6963:announceProvider', {
      detail: { info: { rdns: 'io.metamask', uuid: 'mm', name: 'MetaMask' }, provider },
    }));
  });
  if (kind === 'unisat') window.unisat = provider;
}

function signersOf(screen) {
  return {
    ...screen,
    elements: screen.elements.map((it) => it.id === 'pages'
      ? { ...it, body: { tabs: { ...it.body.tabs, chosen: 'page.signers' } } }
      : it),
  };
}

/** Wallet reads its addresses again when Home's question is over. This is the
 *  screen that Wallet itself drew with this address in its list, or nothing new. */
function walletReads(home, state) {
  const has = ({ name, rows }) => name.startsWith('connected-')
    && Object.values(rows).some((list) => list.rows.some((row) => row.key.endsWith(`:${state.linkedAddress}`)));
  const screen = state.linked && SCREENS.find(has);
  if (screen) presentKept(home, screen);
}

async function answerHome({ url, send, bodyOf, request, state }) {
  if (url.pathname === '/api/apps/home/wallet-question') {
    const asked = JSON.parse(await bodyOf(request));
    if (asked.number !== NUMBER || !state.question) send(404, { error: 'This question has ended. Start again in Wallet.' });
    else send(200, state.question);
    return true;
  }
  if (url.pathname === '/api/apps/home/wallet-question/answer') {
    state.answers.push(JSON.parse(await bodyOf(request)));
    send(200, {});
    return true;
  }
  if (!url.pathname.startsWith('/api/apps/home/wallet-connector/')) return false;
  try {
    send(200, answerWallet(state, url.pathname, JSON.parse(await bodyOf(request))));
  } catch (error) {
    if (!error.status) throw error;
    send(error.status, { error: error.message });
  }
  return true;
}

async function closeQuietly(close) {
  try { await close?.(); } catch { /* the next close still runs */ }
}

for (const [kind, button, title] of [
  ['metamask', 'connect.metamask', 'Connect a wallet of this browser'],
  ['unisat', 'connect.unisat', 'Connect UniSat'],
]) {
  test(`Connect for ${kind} opens Home's question in the same browser`, { timeout: 30000 }, async () => {
    const state = { question: null, answers: [], linked: false };
    let server, current, origin, browser, context;
    try {
      ({ server, current, origin } = await serve(async (request) => {
        if (request.url.pathname === '/') {
          request.send(200, DESKTOP, 'text/html; charset=utf-8');
          return true;
        }
        return answerHome({ ...request, state });
      }));
      const playwright = await importProductSmokePlaywright();
      browser = await playwright.chromium.launch({ ...productSmokeLaunchOptions(), headless: true });
      const home = createHome();
      home.answersRows = false;
      // Home tells Wallet that the question is over, and Wallet looks at its addresses again.
      Object.defineProperty(home.answers, 'push', { value(...given) {
        const length = Array.prototype.push.apply(this, given);
        walletReads(home, state);
        return length;
      } });
      current.home = home;
      context = await browser.newContext({ viewport: { width: 1100, height: 800 } });
      await context.addInitScript({ content: `window.proofOf = ${proofOf};` });
      await context.addInitScript(installWallets, { kind, address: kind === 'metamask' ? ADDRESS : BITCOIN });
      const page = await context.newPage();
      presentKept(home, SCREENS[0]);
      const hear = home.hear.bind(home);
      home.hear = (said) => {
        const answer = hear(said);
        if (said.did?.what?.pressed === 'connect') presentKept(home, signersOf(SCREENS[0]));
        if (said.did?.what?.pressed === button) {
          state.question = {
            title, parts: [], yes: 'Connect', danger: false, asks_for_key: false, app_token: 'launch',
            wallet: { connector: `wallet-${kind}`, token: openConnection(state, 'connector', `wallet-${kind}`), action: { kind: 'link' }, confirms: null },
          };
          home.question({
            number: 7, title, text: 'Home shows you the whole of it.', yes: 'Connect', danger: false,
            passkey: { wallet_question: NUMBER },
          });
        }
        return answer;
      };
      await page.goto(origin);
      const frame = page.frameLocator('#app');
      await soon('Wallet', () => frame.getByRole('button', { name: 'Connect a wallet', exact: true }).isVisible());
      await frame.getByRole('button', { name: 'Connect a wallet', exact: true }).click();
      await soon('the wallets page', () => frame.getByRole('button', { name: 'Connect', exact: true }).first().isVisible());
      const connect = kind === 'metamask'
        ? frame.getByRole('button', { name: 'Connect', exact: true }).first()
        : frame.getByRole('button', { name: 'Connect', exact: true }).nth(1);
      await connect.click();
      await soon("Home's question", () => page.locator('dialog.home-question').isVisible());
      assert.equal(await page.evaluate(() => testState.calls.length), 0, "the wallet waits for Home's yes");
      const asked = (await page.evaluate(() => window.heard)).filter((said) => said.type === 'elastos.home.wallet-question.request/v1');
      assert.equal(asked.length, 1);
      assert.equal(asked[0].number, NUMBER);
      await page.getByRole('button', { name: 'Connect', exact: true }).click();
      await soon('the connection', () => state.linked && state.answers.length > 0 && home.answers.length > 0);
      const methods = await page.evaluate((names) => testState.calls.map(({ method }) => method).filter((method) => names.includes(method)), ASKED);
      assert.equal(methods.length, 2, `the address, then the proof: ${methods}`);
      assert.equal(state.answers.at(-1)?.yes, true);
      assert.deepEqual(home.answers, [{ question: { number: 7, consent: { wallet_question: NUMBER } } }]);
      const address = kind === 'metamask' ? ADDRESS : BITCOIN;
      assert.equal(state.linkedAddress, address);
      const row = frame.getByText(`${address.slice(0, 6)}…${address.slice(-4)}`).filter({ visible: true });
      await soon('the connected address in Wallet', async () => await row.count() > 0);
      await soon("Wallet's own words", () => frame.getByText('Your wallet is connected.', { exact: true }).isVisible());
      const presses = home.heard.filter(([, what]) => what.pressed).length;
      assert.equal(presses + state.answers.length + methods.length, 5, 'Wallet, Connect, Home\'s yes, and two in the other wallet');
    } finally {
      await closeQuietly(() => context?.close());
      await closeQuietly(() => browser?.close());
      if (server) {
        server.closeAllConnections();
        await new Promise((resolve) => server.close(resolve));
      }
    }
  });
}

test('the Connect fixture keeps its proof for this one connection', { timeout: 10000 }, async () => {
  const state = { question: null, answers: [], linked: false };
  openConnection(state, 'connector', 'wallet-metamask');
  let server;
  try {
    const started = await serve(async (request) => answerHome({ ...request, state }));
    server = started.server;
    const post = async (step, connector_token, more) => {
      const response = await fetch(`${started.origin}/api/apps/home/wallet-connector/evm/link/${step}`, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ schema: 'elastos.home.wallet-connector.effect.request/v1', connector_id: 'wallet-metamask', connector_token, ...more }),
      });
      return { status: response.status, body: await response.json() };
    };
    const early = { message: `Isolated account proof 1\n${ADDRESS}` };
    early.signature = proofOf('metamask', ADDRESS, early.message);
    assert.equal((await post('verify', 'connector', early)).status, 400, 'Home has not asked yet');
    assert.equal(state.linked, false);
    const { message } = (await post('challenge', 'connector', { address: ADDRESS, chain_id: 1 })).body.challenge;
    const signature = proofOf('metamask', ADDRESS, message);
    assert.equal((await post('verify', 'connector', { message, signature: `0x${'cd'.repeat(65)}` })).status, 400);
    assert.equal((await post('verify', 'other-connection', { message, signature })).status, 403);
    assert.equal(state.linked, false);
    assert.equal((await post('verify', 'connector', { message, signature })).status, 200);
    assert.equal(state.linked, true);
    assert.equal((await post('verify', 'connector', { message, signature })).status, 400, 'it counts once');
  } finally {
    if (server) {
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    }
  }
});
