import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve, extname, join } from 'node:path';
import { watchSteps } from './browser-standstill.mjs';
import { proofOf } from './wallet-home-answers.mjs';
const home = resolve('capsules/home/browser');
const ANSWERS = new URL('./wallet-home-answers.mjs', import.meta.url);
const A = '0x' + '1'.repeat(40), U = 'bc1q' + 'a'.repeat(38);
// Runtime handoff is one-use: wallet-provider/src/approval.rs:486-490 marks
// Approved, and :362 omits it from the pending list. Home checks the signer later.
// This provider exercises Home's own question with isolated test results. It signs
// the words it was given, and Home's answers (wallet-home-answers.mjs) look at that.
function installProvider({ kind, address, dualAlt = false, wallets }) {
  window.__ethereumDiscoveryRequests = 0;
  window.addEventListener('eip6963:requestProvider', () => window.__ethereumDiscoveryRequests++);
  if (window !== window.top) return;
  window.testState = { mode: 'approve', address, chain: '0x1', linked: false, requests: [], calls: [], receipts: [], effects: [], copies: [], pending: [] };
  const listeners = new Map();
  const provider = { on(name, callback) { listeners.set(name, callback); },
    async request({ method, params }) {
      const s = testState; s.calls.push({ method, params, chain: s.chain, signer: s.walletAddress ?? s.address });
      if (method === 'eth_accounts') return s.permitted ?? [s.walletAddress ?? s.address];
      if (method === 'wallet_requestPermissions') return ask(method, null);
      if (method === 'eth_chainId') return s.chain;
      if (method === 'wallet_switchEthereumChain') { if(s.refuseSwitch === 'reject') throw {...s.switchRejection}; if(s.refuseSwitch) return null; if (!s.added) throw {code:4902}; s.chain=params[0].chainId; return null; }
      if (method === 'wallet_addEthereumChain') { s.added=true; if(s.addSelectsChain!==false)s.chain=params[0].chainId; return null; }
      if (method === 'eth_sendTransaction') return ask(method,'0x'+'aa'.repeat(32));
      if (method === 'personal_sign') return ask(method, proofOf(kind, params[1], params[0]));
      if (method === 'eth_signTypedData_v4') return ask(method, proofOf(kind, params[0], params[1]));
      return ask(method, [s.walletAddress ?? s.address]);
    },
    async requestAccounts() { testState.calls.push({ method: 'requestAccounts' }); return ask('requestAccounts', [testState.walletAddress ?? testState.address]); },
    async getAccounts() { testState.calls.push({ method: 'getAccounts' }); return [testState.walletAddress ?? testState.address]; },
    async getNetwork() { testState.calls.push({ method: 'getNetwork' }); return testState.network ?? 'livenet'; },
    async signMessage(words) { testState.calls.push({ method: 'signMessage' }); return ask('signMessage', proofOf(kind, testState.walletAddress ?? testState.address, words)); },
  };
  function ask(method, result) {
    if (testState.requestError?.method === method) return Promise.reject(Object.assign(new Error(testState.requestError.message), {walletChoices:testState.requestError.walletChoices}));
    if (testState.mode === 'pending') return new Promise((resolve, reject) => testState.pending.push({ resolve, reject, method, result }));
    if (testState.mode === 'decline' || testState.mode === 'closed') return Promise.reject({ code: 4001, message: 'User rejected the request.' });
    return Promise.resolve(result);
  }
  window.emitWallet = (name, value) => listeners.get(name)?.(value);
  const icon = 'data:image/svg+xml;base64,' + btoa('<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" rx="8" fill="#7355ef"/></svg>');
  testState.wallets = wallets ?? (dualAlt ? [
    {rdns:'io.rabby', uuid:'rabby-1', name:'Rabby Wallet', icon},
    {rdns:'com.brave.wallet', uuid:'brave-1', name:'Brave Wallet', icon},
  ] : [{rdns:'io.metamask', uuid:'test', name:'MetaMask', icon}]);
  const providers = new Map();
  window.addEventListener('eip6963:requestProvider', () => {
    testState.discoveryRequests = (testState.discoveryRequests || 0) + 1;
    for (const info of testState.wallets) {
      if (!providers.has(info.uuid)) providers.set(info.uuid, {
        on: provider.on.bind(provider),
        request(call) {
          if (dualAlt || wallets) testState.calls.push({method:call.method,wallet:info.rdns});
          if (call.method === 'eth_accounts' && info.probePending) return new Promise(()=>{});
          if (call.method === 'eth_accounts' && info.accounts) return Promise.resolve(info.accounts);
          return provider.request(call);
        },
      });
      window.dispatchEvent(new CustomEvent('eip6963:announceProvider', {detail:{info,provider:providers.get(info.uuid)}}));
    }
  });
  if (kind === 'unisat') window.unisat = provider;
}

/** Home's own page with its question for one wallet of this browser. */
export async function fixture(browser, kind, { requests = false, wallets, hostSource } = {}) {
  const address = kind === 'metamask' ? A : U;
  const steps = watchSteps(browser);
  const context = await steps.step('browser.newContext', browser.newContext({ viewport: { width: 1280, height: 900 }, logger: steps.logger }));
  await context.addInitScript({ content: `window.proofOf = ${proofOf};` });
  await context.addInitScript(installProvider, { kind, address, wallets });
  const errors = [];
  const top = await context.newPage();
  top.on('pageerror', e => errors.push(e.message));
  await top.clock.install();
  await context.route('**/*', async route => {
    const url = new URL(route.request().url());
    assert.equal(url.hostname, 'extensions.test', 'all harness traffic stays local');
    if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: `<!doctype html><body><script type="module">
import { walletEffectForHome } from '/apps/home/home-wallet-connector-host.js';
import { createWalletQuestion } from '/apps/home/home-wallet-question.js';
import { answerWallet, openConnection } from '/fixture/wallet-home-answers.mjs';
const kind=${JSON.stringify(kind)}, id='wallet-'+kind, requests=${JSON.stringify(requests)};
const state=window.testState;
if (requests) {
  const intent = requests === 'transaction' ? 'transaction_intent' : requests === 'typed' ? 'browser_typed_data_sign'
    : kind === 'metamask' ? 'browser_personal_sign' : 'bitcoin_bip322_proof';
  state.requests = [{
    request_id: 'approval-1', status: 'pending', intent, proof_type: kind === 'metamask' ? 'siwe' : 'bip322_simple',
    capsule_id: 'browser', reason: 'Test signing', requesting_origin: 'https://shop.example.com', connector_id: id, address: state.address,
    chain_namespace: kind === 'metamask' ? (requests === 'transaction' ? 'eip155:20' : 'eip155:1') : 'bip122:000000000019d6689c085ae165831e93',
    expires_at: Math.floor(Date.now() / 1000) + 300,
    ...(requests === 'transaction' ? {
      evm_chains: [{ chainId: '0x14', chainName: 'Elastos Smart Chain', nativeCurrency: { name: 'ELA', symbol: 'ELA', decimals: 18 }, rpcUrls: ['https://api.elastos.io/esc'] }],
      transaction: { from: state.address, to: '0x' + '2'.repeat(40), value: '0x1', data: '0x', gas: '0x5208', gasPrice: '0x1', nonce: '0x0', chainId: '0x14' },
    } : { message: 'Isolated app request' }),
  }];
}
window.runtimeFetch = async (url, init) => {
  const body = JSON.parse(init.body);
  (state.runtimeCalls ||= []).push({ url, body });
  for (const request of state.requests) {
    request.confirmed = state.mode !== 'unconfirmed';
    if (request.transaction && state.transactionValue) request.transaction.value = state.transactionValue;
  }
  const answer = answerWallet(state, url, body);
  if (url.endsWith('/link/challenge') && state.accountDuringChallenge) state.walletAddress = state.accountDuringChallenge;
  if (url.endsWith('/handoff')) {
    if (state.lostHandoff) throw Error('fixture: the reply of the handover was lost');
    if (state.accountDuringHandoff) { state.walletAddress = state.accountDuringHandoff; state.accountDuringHandoff = null; }
  }
  return answer;
};
let working = 0;
window.homeWorks = () => working > 0;
const question = createWalletQuestion({ document, wallets: async (...args) => {
  working += 1;
  state.effects.push({ connectorId: args[0], connectorToken: args[1], action: args[2] });
  try { return await walletEffectForHome(...args); } finally { working -= 1; }
} });
const action = requests
  ? { kind: 'approve', approvalRequestId: 'approval-1', ...(kind === 'metamask' ? { linkedAddress: state.address } : {}) }
  : { kind: 'link' };
// Home opens a connection of its own for each question.
let questions = 0;
window.ask = () => {
  window.ended = null;
  questions += 1;
  const token = openConnection(state, questions === 1 ? 'fixture-token' : 'fixture-token-' + questions, id);
  question.ask({ title: 'Wallet', parts: [], yes: 'Continue', wallet: { connector: id, token, action } })
    .then(() => { window.ended = { done: true }; },
      error => { window.ended = { says: error.message, unsure: error.unsure === true }; });
};
ask();
window.ready = true;
</script>` });
    if (url.pathname.endsWith('/shell-core.js')) return route.fulfill({ contentType: 'text/javascript', body: 'export const fetchJson=(...args)=>window.runtimeFetch(...args);' });
    if (url.pathname === '/fixture/wallet-home-answers.mjs') return route.fulfill({ contentType: 'text/javascript', body: await readFile(ANSWERS) });
    if (hostSource && url.pathname.endsWith('/home-wallet-connector-host.js')) return route.fulfill({ contentType: 'text/javascript', body: hostSource });
    assert(url.pathname.startsWith('/apps/home/'), url.pathname);
    const path = join(home, url.pathname.slice('/apps/home/'.length));
    return route.fulfill({ body: await readFile(path), contentType: ({ '.js': 'text/javascript', '.mjs': 'text/javascript' })[extname(path)] || 'application/octet-stream' });
  });
  await top.goto('https://extensions.test/');
  await top.waitForFunction(() => window.ready);
  const yes = top.getByRole('button', { name: 'Continue', exact: true });
  return {
    top, context, errors, yes,
    press: () => yes.click(),
    leave: () => top.locator('dialog.home-question .home-question-buttons > button:not(.home-question-yes)').click(),
    status: top.locator('dialog.home-question .home-question-status'),
    /** How the question ended. */
    ended: async () => (await top.waitForFunction(() => window.ended)).jsonValue(),
    /** The question stays and offers another try. */
    retry: async () => {
      await top.locator('dialog.home-question .home-question-yes:enabled').waitFor();
      assert.equal(await top.evaluate(() => window.ended), null);
    },
    again: () => top.evaluate(() => ask()),
    async close() {
      await context.unrouteAll({ behavior: 'ignoreErrors' });
      await context.close();
      assert.deepEqual(errors, []);
    },
  };
}
