// Home's own question for the sealed Wallet asks a wallet extension without a
// connector window: Home's page is the only one that has the extension's object.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import { spawnSync } from 'node:child_process';
import '../capsules/home/browser/words.js';
import '../capsules/home/browser/home-wallet-question-words.js';
import { answerWallet, openConnection, proofOf } from './lib/wallet-home-answers.mjs';

const ADDRESS = `0x${'2'.repeat(40)}`;
const HASH = `0x${'a'.repeat(64)}`;
const BITCOIN = `bc1q${'a'.repeat(38)}`;

if (!vm.SourceTextModule) {
  test('Home asks an extension for the sealed Wallet', () => {
    const env = { ...process.env }; delete env.NODE_TEST_CONTEXT;
    const result = spawnSync(process.execPath, ['--experimental-vm-modules', '--test-reporter=tap', '--test', import.meta.filename], { env, encoding: 'utf8', timeout: 120000 });
    assert.match(result.stdout, /# tests 39/);
    assert.equal(result.status, 0, result.stdout + result.stderr);
  });
}

/** Ends when `check` holds. A call that never comes fails the test and does not hold it up. */
async function until(what, check) {
  const last = Date.now() + 5000;
  while (!check()) {
    assert.ok(Date.now() < last, `${what} never came`);
    await new Promise((resolve) => setImmediate(resolve));
  }
}

/** Home's page with these wallets in its browser. Home opened a connection for each of two questions.
 *  `during(url, answer)` sees each answer on its way: it can change it, or what the wallets do next. */
async function page(wallets, { intent = 'browser_personal_sign', chains = [], say = globalThis.say, unisat, during } = {}) {
  const posted = [], asked = [], listeners = new Map();
  const own = unisat ? { intent: 'bitcoin_bip322_proof', connector_id: 'wallet-unisat', address: BITCOIN }
    : { intent, connector_id: 'wallet-metamask', address: ADDRESS };
  const state = { requests: [{ request_id: 'r1', status: 'pending', ...own,
    ...(intent === 'transaction_intent' ? { evm_chains: chains, transaction: { from: ADDRESS, to: ADDRESS, value: '0x1', data: '0x',
      gas: '0x5208', gasPrice: '0x1', nonce: '0x0', chainId: '0x2105' } } : { message: 'Hello' }) }] };
  for (const token of ['token-1', 'token-2']) openConnection(state, token, unisat ? 'wallet-unisat' : 'wallet-metamask');
  let discoveries = 0;
  const window = {
    unisat,
    addEventListener: (name, act) => listeners.set(name, act),
    dispatchEvent: () => { discoveries += 1; announce(); },
  };
  const providers = wallets.map((wallet) => wallet.provider ?? { on() {}, request: async (call) => {
    asked.push([wallet.rdns, call.method]);
    if (wallet.accounts && call.method === 'eth_accounts') return wallet.accounts;
    return wallet.reply(call);
  } });
  const announce = () => wallets.forEach((wallet, at) => listeners.get('eip6963:announceProvider')({
    detail: { info: { rdns: wallet.rdns, uuid: wallet.uuid ?? `id-${at}`, name: wallet.name, icon: wallet.icon }, provider: providers[at] },
  }));
  const context = vm.createContext({ window, say, Event, Set, Map, WeakSet, Number, Object, TextEncoder, crypto, setTimeout, clearTimeout });
  const source = await readFile(new URL('../capsules/home/browser/home-wallet-connector-host.js', import.meta.url), 'utf8');
  const module = new vm.SourceTextModule(source, { context });
  await module.link(async () => new vm.SyntheticModule(['fetchJson'], function () {
    this.setExport('fetchJson', async (url, init) => {
      const body = JSON.parse(init.body);
      posted.push([url, body]);
      const answer = answerWallet(state, url, body);
      return during?.(url, answer) ?? answer;
    });
  }, { context }));
  await module.evaluate();
  return { effect: module.namespace.walletEffectForHome, posted, asked, state, discoveries: () => discoveries };
}

const signs = ({ params: [words, address] }) => proofOf('metamask', address, words);
const reply = (call) => call.method === 'personal_sign' ? signs(call)
  : ({ eth_requestAccounts: [ADDRESS], eth_accounts: [ADDRESS], eth_chainId: '0x14' })[call.method];
const metamask = { rdns: 'io.metamask', name: 'MetaMask', reply };
const link = { kind: 'link' };

if (vm.SourceTextModule) test('one wallet is linked with the token of this one question', async () => {
  const { effect, posted, asked } = await page([metamask]);
  const linked = await effect('wallet-metamask', 'token-1', link);
  assert.equal(linked.status, 'linked');
  assert.deepEqual(posted.map(([url, body]) => [url.split('/').at(-1), body.connector_token]), [['challenge', 'token-1'], ['verify', 'token-1']]);
  assert.ok(asked.some(([, method]) => method === 'personal_sign'));
});

if (vm.SourceTextModule) test('several wallets are a choice, good once and for the same question', async () => {
  const wallets = [{ rdns: 'io.rabby', name: 'Rabby', reply }, { rdns: 'com.brave.wallet', name: 'Brave Wallet', reply }];
  const { effect, asked } = await page(wallets);
  const choices = await effect('wallet-metamask', 'token-1', link).catch((error) => error.walletChoices);
  assert.deepEqual([...choices].map((choice) => choice.name), ['Brave Wallet', 'Rabby']);
  assert.deepEqual(asked, [], 'nobody is asked before the person chose');
  const walletChoiceId = choices[1].id;
  await assert.rejects(effect('wallet-metamask', 'token-2', { kind: 'link', walletChoiceId }), /not available/);
  const again = await effect('wallet-metamask', 'token-1', link).catch((error) => error.walletChoices);
  await effect('wallet-metamask', 'token-1', { kind: 'link', walletChoiceId: again[1].id });
  assert.ok(asked.length && asked.every(([rdns]) => rdns === 'io.rabby'));
  const used = asked.length;
  await assert.rejects(effect('wallet-metamask', 'token-1', { kind: 'link', walletChoiceId: again[1].id }), /not available/);
  assert.equal(asked.length, used, 'a used choice asks nobody again');
});

if (vm.SourceTextModule) test('a no of the wallet is a no', async () => {
  const no = () => { throw Object.assign(new Error('User rejected the request.'), { code: 4001 }); };
  const { effect, posted } = await page([{ ...metamask, reply: no }]);
  await assert.rejects(effect('wallet-metamask', 'token-1', link), /^Error: Your wallet declined to connect\.$/);
  assert.deepEqual(posted, []);
});

if (vm.SourceTextModule) test('one question at a time, and the next one after its end', async () => {
  let answer;
  const slow = (call) => call.method === 'eth_requestAccounts' ? new Promise((resolve) => { answer = resolve; }) : reply(call);
  const { effect } = await page([{ ...metamask, reply: slow }]);
  const first = effect('wallet-metamask', 'token-1', link);
  await new Promise((resolve) => setImmediate(resolve));
  await assert.rejects(effect('wallet-metamask', 'token-1', link), /already active/);
  answer([ADDRESS]);
  await first;
  const second = effect('wallet-metamask', 'token-1', link);
  await new Promise((resolve) => setImmediate(resolve));
  answer([ADDRESS]);
  await second;
});

const approve = { kind: 'approve', approvalRequestId: 'r1', linkedAddress: ADDRESS };
const said = (posted) => posted.filter(([url]) => url.endsWith('/complete')).map(([, body]) => [Boolean(body.declined), Boolean(body.not_asked)]);

if (vm.SourceTextModule) test('the wallet adds the selected public chain before sending once', async () => {
  const chain = { chainId: '0x2105', chainName: 'Base', rpcUrls: ['https://mainnet.base.org'],
    nativeCurrency: { name: 'Ether', symbol: 'ETH', decimals: 18 } };
  let active = '0x14';
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'eth_chainId') return active;
    if (call.method === 'wallet_switchEthereumChain') throw Object.assign(new Error('Unknown chain'), { code: 4902 });
    if (call.method === 'wallet_addEthereumChain') {
      assert.deepEqual(call.params[0], chain);
      active = chain.chainId;
      return null;
    }
    if (call.method === 'eth_sendTransaction') {
      assert.equal(active, chain.chainId);
      return HASH;
    }
    return reply(call);
  } };
  const { effect, asked } = await page([wallet], { intent: 'transaction_intent', chains: [chain] });
  assert.equal((await effect('wallet-metamask', 'token-1', approve)).effect, 'transaction');
  assert.equal(asked.filter(([, method]) => method === 'eth_sendTransaction').length, 1);
});

if (vm.SourceTextModule) test('a chain with no public address needs setup in the external wallet', async () => {
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'wallet_switchEthereumChain') throw Object.assign(new Error('Unknown chain'), { code: 4902 });
    return reply(call);
  } };
  const { effect, posted, asked } = await page([wallet], { intent: 'transaction_intent' });
  const refusal = effect('wallet-metamask', 'token-1', approve);
  await assert.rejects(refusal, /Add this chain in your wallet/);
  assert.deepEqual(said(posted), [[true, true]]);
  assert.ok(asked.some(([, method]) => method === 'wallet_switchEthereumChain'));
  assert.ok(!asked.some(([, method]) => ['wallet_addEthereumChain', 'eth_sendTransaction'].includes(method)));

  // Home's question says the same, and the request is over.
  const again = await page([wallet], { intent: 'transaction_intent' });
  const { ended, text } = await pressed(again.effect, globalThis.say, { connector: 'wallet-metamask', token: 'token-1', action: approve });
  assert.ok(ended, text);
  assert.equal(ended.message, 'Add this chain in your wallet, then start the payment again.');
  assert.equal(ended.unsure, false);
});

if (vm.SourceTextModule) test('a wallet that was never asked surely signed nothing, and the request can be opened again', async () => {
  const request = { connector: 'wallet-metamask', token: 'token-1', action: approve };
  const locked = { ...metamask, accounts: [] }, other = { ...metamask, accounts: [`0x${'3'.repeat(40)}`] };
  for (const [name, wallets] of [['locked', [locked]], ['another address', [other]], ['no wallet at all', []]]) for (const intent of ['browser_personal_sign', 'transaction_intent']) {
    const { effect, state, asked, posted } = await page(wallets, { intent });
    const { ended, text } = await pressed(effect, globalThis.say, request);
    assert.ok(ended, text);
    assert.match(ended.message, /Unlock your wallet or choose the address there.*Nothing was signed\.$/, name);
    assert.equal(ended.unsure, false, name);
    assert.equal(state.requests[0].status, 'pending', name);
    assert.ok(asked.every(([, method]) => method === 'eth_accounts'), name);
    assert.ok(!posted.some(([url]) => url.endsWith('/handoff')), name);
  }
  // The handover itself failed: Home may have given the request away, so this page knows nothing.
  const lost = await page([metamask], { during: (url) => { if (url.endsWith('/handoff')) throw new Error('the reply was lost'); } });
  assert.equal((await pressed(lost.effect, globalThis.say, request)).ended.unsure, true);
});

if (vm.SourceTextModule) test('a request goes to the wallet once, and Home hears what became of it', async () => {
  const handed = [];
  const { effect, posted } = await page([metamask]);
  const done = await effect('wallet-metamask', 'token-1', approve, { handed: () => handed.push(said(posted).length) });
  assert.equal(done.status, 'completed');
  assert.deepEqual([handed, said(posted)], [[0], [[false, false]]], 'handed when the wallet is asked, before it answers');
  // The wallet's no, and an address that is not the one in Home: the request is over, and nothing was signed.
  const no = () => { throw Object.assign(new Error('no'), { code: 4001 }); };
  const away = `0x${'3'.repeat(40)}`;
  let looks = 0;
  for (const [answers, words, told] of [
    [(call) => call.method === 'personal_sign' ? no() : reply(call), /declined the request/, [true, false]],
    [(call) => call.method === 'eth_accounts' && (looks += 1) > 1 ? [away] : reply(call), /Switch to the connected account/, [true, true]],
  ]) {
    const { effect, posted } = await page([{ ...metamask, reply: answers }]);
    await assert.rejects(effect('wallet-metamask', 'token-1', approve), (error) => words.test(error.message) && error.over === true);
    assert.deepEqual(said(posted), [told]);
  }
});

/** The words of Home for a person who reads German. */
async function german() {
  const words = await readFile(new URL('../capsules/home/browser/words.js', import.meta.url), 'utf8');
  const document = { documentElement: { setAttribute() {}, removeAttribute() {} }, querySelectorAll: () => [], addEventListener() {} };
  const root = { document, navigator: { languages: ['de'] }, location: { search: '' }, addEventListener() {}, Intl, URL, URLSearchParams };
  root.parent = root;
  vm.createContext(root);
  vm.runInContext(words, root);
  return root.say;
}

/** Home's question over these wallets, pressed once: what stands there, and how it ended. */
async function pressed(effect, say, wallet) {
  const node = () => {
    const made = { children: [], own: '', listeners: {}, style: {}, setAttribute() {}, remove() {}, focus() {}, close() {}, showModal() {},
      append(...more) { made.children.push(...more); }, replaceChildren(...more) { made.children = more; },
      addEventListener(name, act) { made.listeners[name] = act; } };
    return Object.defineProperty(made, 'textContent', {
      get: () => made.own + made.children.map((child) => child.textContent).join(' '), set: (text) => { made.own = text; made.children = []; } });
  };
  const body = node();
  const document = { body, createElement: node, createTextNode: (textContent) => ({ textContent }) };
  const context = vm.createContext({ say, document, setTimeout, clearTimeout, AbortController, Event });
  const load = async (name) => new vm.SourceTextModule(await readFile(new URL(`../capsules/home/browser/${name}`, import.meta.url), 'utf8'), { context });
  const module = await load('home-wallet-question.js');
  await module.link(async (name) => name.includes('yes-no-sheet') ? load('yes-no-sheet.js')
    : name.includes('home-wallet-browser') ? load('home-wallet-browser.js')
      : new vm.SyntheticModule([], () => {}, { context }));
  await module.evaluate();
  const question = module.namespace.createWalletQuestion({ document, wallets: effect });
  let ended;
  question.ask({ title: 'Frage', parts: [], yes: 'Weiter', wallet }).catch((error) => { ended = error; });
  const find = (at) => at.own === 'Weiter' ? at : at.children?.map(find).find(Boolean);
  find(body).listeners.click({});
  await new Promise((resolve) => setTimeout(resolve, 20));
  return { text: body.textContent, ended };
}

if (vm.SourceTextModule) test('a no of the wallet is understood in every language of Home', async () => {
  const say = await german();
  assert.equal(say('home.cancel'), 'Abbrechen');
  const no = (call) => { if (call.method === 'personal_sign') throw Object.assign(new Error('User rejected the request.'), { code: 4001 }); return reply(call); };
  const request = { connector: 'wallet-metamask', token: 'token-1', action: approve };
  const signing = await page([{ ...metamask, reply: no }], { say });
  const { ended, text } = await pressed(signing.effect, say, request);
  assert.ok(ended, text);
  assert.equal(ended.message, say.english('home.your_wallet_said_no_nothing_was_signed'));
  assert.equal(ended.unsure, false);
  // The same no while an address is connected, and a UniSat that is locked: the question stays and says which.
  const linking = await page([{ ...metamask, reply: no }], { say });
  const declined = await pressed(linking.effect, say, { ...request, action: link });
  assert.ok(declined.text.includes(say('home.your_wallet_said_no_nothing_was_signed')), declined.text);
  const locked = await page([], { say, unisat: { on() {}, getAccounts() {}, getNetwork() {}, signMessage() {}, requestAccounts: async () => { throw new Error('Wallet is locked'); } } });
  const unlock = await pressed(locked.effect, say, { connector: 'wallet-unisat', token: 'token-1', action: link });
  assert.ok(unlock.text.includes(say('home.unlock_unisat_then_try_again')), unlock.text);
});

if (vm.SourceTextModule) test('who stops before the wallet is asked sends nothing, and after it only the wallet knows', async () => {
  const stop = new AbortController();
  const early = await page([{ ...metamask, reply: (call) => { stop.abort(); return reply(call); } }]);
  await assert.rejects(early.effect('wallet-metamask', 'token-1', approve, { signal: stop.signal }));
  assert.deepEqual(early.asked.map(([, method]) => method).filter((method) => method === 'personal_sign'), []);
  assert.equal(early.state.requests[0].status, 'pending', 'the request is not used up');

  let sign;
  const late = await page([{ ...metamask, reply: (call) => call.method === 'personal_sign' ? new Promise((resolve) => { sign = () => resolve(signs(call)); }) : reply(call) }]);
  const over = new AbortController();
  const answer = late.effect('wallet-metamask', 'token-1', approve, { signal: over.signal, handed: () => setImmediate(() => over.abort()) });
  await until('the signature', () => sign);
  await new Promise((resolve) => setImmediate(resolve));
  await assert.rejects(late.effect('wallet-metamask', 'token-1', approve), /already active/, 'it still has the first one');
  sign();
  assert.equal((await answer).status, 'completed');
  assert.deepEqual(said(late.posted), [[false, false]], 'what it signed late is told to Home');
});

if (vm.SourceTextModule) test('a wallet that does not answer holds up only its own next request, which it surely did not get', async () => {
  let answer;
  const slow = { ...metamask, reply: (call) => call.method === 'personal_sign' ? new Promise((resolve) => { answer = () => resolve(signs(call)); }) : reply(call) };
  const { effect, state, asked, posted } = await page([slow]);
  state.requests.push({ ...state.requests[0], request_id: 'r2' });
  const stop = new AbortController();
  const first = effect('wallet-metamask', 'token-1', approve, { signal: stop.signal, handed: () => setImmediate(() => stop.abort()) });
  await until('the first question', () => answer && stop.signal.aborted);
  // The next request and a new connection of the same wallet: it still has the first one.
  const second = { connector: 'wallet-metamask', token: 'token-2', action: { ...approve, approvalRequestId: 'r2' } };
  const refused = await pressed(effect, globalThis.say, second);
  assert.match(refused.ended.message, /still has an earlier request\. Answer it there\./);
  assert.equal(refused.ended.unsure, false, 'it surely did not get this one');
  assert.equal(state.requests.find((one) => one.request_id === 'r2').status, 'pending');
  assert.match((await pressed(effect, globalThis.say, { ...second, action: link })).text, /still has an earlier request/);
  assert.equal(asked.filter(([, method]) => method === 'personal_sign').length, 1, 'no second question beside one that nobody knows the end of');
  // The first request itself, opened once more: nobody knows its end.
  assert.equal((await pressed(effect, globalThis.say, { ...second, action: approve })).ended.unsure, true);
  // Another wallet has nothing to do with it.
  openConnection(state, 'token-u', 'wallet-unisat');
  await assert.rejects(effect('wallet-unisat', 'token-u', link), /UniSat was not found/, 'it is asked, not held up');
  answer();
  assert.equal((await first).status, 'completed');
  // The answer came, late, and the next request goes on.
  const next = effect('wallet-metamask', 'token-2', second.action);
  await until('the second question', () => asked.filter(([, method]) => method === 'personal_sign').length === 2);
  answer();
  assert.equal((await next).status, 'completed');
  assert.deepEqual(said(posted), [[false, false], [false, false]]);
});

if (vm.SourceTextModule) test('a connection that was stopped saves nothing and leaves room for the next', async () => {
  const stop = new AbortController();
  let answers;
  const { effect, posted } = await page([{ ...metamask, reply: (call) => call.method === 'eth_requestAccounts' ? new Promise((resolve) => { answers = resolve; }) : reply(call) }]);
  const first = effect('wallet-metamask', 'token-1', link, { signal: stop.signal });
  await until('the question for the address', () => answers);
  stop.abort();
  await assert.rejects(first, /cancelled/i);
  // The wallet's question still stands open. The next attempt takes its answer.
  let saving = 0;
  const second = effect('wallet-metamask', 'token-2', link, { saving: () => { saving += 1; } });
  answers([ADDRESS]);
  assert.equal((await second).status, 'linked');
  assert.equal(saving, 1);
  assert.deepEqual(posted.map(([, body]) => body.connector_token), ['token-2', 'token-2']);
});

const OTHER = `0x${'3'.repeat(40)}`;
const rabby = { rdns: 'io.rabby', name: 'Rabby Wallet', reply };
const FORGED = [
  'MetaMask', 'Brave Wallet', 'UniSat', 'WalletConnect', 'Home security', 'Wallet', 'Inbox notice', 'ElastOS help',
  '<b>Rabby</b>', 'Rabby\u202e', 'МetaMask', 'ΜetaMask', 'ＭetaМask', 'MetaMask Wallet', 'Use Brave Wallet',
  'UniSat account', 'WalletConnect Wallet', 'Your wallet', 'Activity', 'Account',
];

if (vm.SourceTextModule) test('a wallet that pretends to be another is not asked', async () => {
  for (const name of FORGED) {
    const { effect, asked, posted } = await page([{ ...rabby, name }]);
    await assert.rejects(effect('wallet-metamask', 'token-1', link), /ambiguous|could not find|not available/i, name);
    assert.deepEqual([asked, posted], [[], []], name);
  }
});

if (vm.SourceTextModule) test('more than 32 announced wallets stop the search', async () => {
  const wallets = Array.from({ length: 33 }, (_, i) => ({ rdns: `io.wallet${i}`, name: `Test wallet ${i}`, reply }));
  const { effect, asked } = await page(wallets);
  await assert.rejects(effect('wallet-metamask', 'token-1', link), /ambiguous/);
  assert.deepEqual(asked, []);
});

if (vm.SourceTextModule) test('only the first reported account can sign', async () => {
  const switched = { ...metamask, accounts: [OTHER, ADDRESS], reply };
  const alone = await page([switched]);
  await assert.rejects(alone.effect('wallet-metamask', 'token-1', approve), /cannot confirm access/);
  assert.equal(alone.asked.some(([, method]) => method === 'personal_sign'), false);
  assert.equal(alone.posted.some(([url]) => url.endsWith('/handoff')), false);

  const other = { ...rabby, accounts: [ADDRESS], reply };
  const both = await page([switched, other]);
  assert.equal((await both.effect('wallet-metamask', 'token-1', approve)).status, 'completed');
  assert.deepEqual(both.asked.filter(([, method]) => method === 'personal_sign').map(([rdns]) => rdns), ['io.rabby']);
});

if (vm.SourceTextModule) test('MetaMask signs when it and another wallet both have the account', async () => {
  const { effect, asked } = await page([
    { ...rabby, accounts: [ADDRESS], reply },
    { ...metamask, accounts: [ADDRESS], reply },
  ]);
  assert.equal((await effect('wallet-metamask', 'token-1', approve)).status, 'completed');
  assert.deepEqual(asked.filter(([, method]) => method === 'personal_sign').map(([rdns]) => rdns), ['io.metamask']);
});

if (vm.SourceTextModule) test('an approval asks at most eight wallets', async () => {
  const wallets = Array.from({ length: 10 }, (_, i) => ({
    rdns: `io.wallet${i}`, name: `Wallet ${i}`, reply: () => new Promise(() => {}),
  }));
  const { effect, asked, posted } = await page(wallets);
  const pending = effect('wallet-metamask', 'token-1', approve);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(asked.length, 8);
  assert.equal(new Set(asked.map(([rdns]) => rdns)).size, 8);
  assert.ok(asked.every(([, method]) => method === 'eth_accounts'));
  await assert.rejects(pending, /cannot confirm access/);
  assert.equal(asked.length, 8);
  assert.equal(posted.some(([url]) => url.endsWith('/handoff')), false);
});

if (vm.SourceTextModule) test('Add address takes the first address Wallet does not have', async () => {
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'wallet_requestPermissions') return null;
    if (call.method === 'eth_accounts') return [ADDRESS, OTHER];
    if (call.method === 'personal_sign') {
      assert.equal(call.params[1], OTHER);
      return signs(call);
    }
    return reply(call);
  } };
  const { effect, posted, asked } = await page([wallet]);
  assert.equal((await effect('wallet-metamask', 'token-1', { kind: 'link', known: [ADDRESS] })).status, 'linked');
  assert.equal(posted.find(([url]) => url.endsWith('/challenge'))[1].address, OTHER);
  assert.ok(asked.some(([, method]) => method === 'wallet_requestPermissions'));
});

if (vm.SourceTextModule) test('Add address refuses the address Wallet already has', async () => {
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'wallet_requestPermissions') return null;
    if (call.method === 'eth_accounts') return [ADDRESS];
    return reply(call);
  } };
  const { effect, posted, asked } = await page([wallet]);
  await assert.rejects(effect('wallet-metamask', 'token-1', { kind: 'link', known: [ADDRESS] }), /already connected/);
  assert.equal(asked.some(([, method]) => method === 'personal_sign'), false);
  assert.deepEqual(posted, []);
});

if (vm.SourceTextModule) test('Add address falls back when the wallet has no permissions question', async () => {
  for (const code of [4200, -32601]) {
    let askedForAccounts = false;
    const wallet = { ...metamask, reply(call) {
      if (call.method === 'wallet_requestPermissions') throw Object.assign(new Error('no'), { code });
      if (call.method === 'eth_requestAccounts') {
        askedForAccounts = true;
        return [OTHER];
      }
      if (call.method === 'eth_accounts') return askedForAccounts ? [OTHER] : [ADDRESS];
      if (call.method === 'personal_sign') {
        assert.equal(call.params[1], OTHER);
        return signs(call);
      }
      return reply(call);
    } };
    const { effect, posted, asked } = await page([wallet]);
    assert.equal((await effect('wallet-metamask', 'token-1', { kind: 'link', known: [ADDRESS] })).status, 'linked', String(code));
    assert.equal(posted.find(([url]) => url.endsWith('/challenge'))[1].address, OTHER);
    const methods = asked.map(([, method]) => method);
    const permissions = methods.indexOf('wallet_requestPermissions');
    const accounts = methods.indexOf('eth_requestAccounts');
    assert.ok(permissions >= 0 && accounts > permissions, String(code));
  }
});

if (vm.SourceTextModule) test('UniSat Add address refuses the address Wallet already has', async () => {
  const unisat = {
    on() {},
    requestAccounts: async () => [BITCOIN],
    getAccounts: async () => [BITCOIN],
    getNetwork: async () => 'livenet',
    signMessage: async (words) => proofOf('unisat', BITCOIN, words),
  };
  const { effect, posted } = await page([], { unisat });
  await assert.rejects(effect('wallet-unisat', 'token-1', { kind: 'link', known: [BITCOIN] }), /already connected/);
  assert.deepEqual(posted, []);
});

if (vm.SourceTextModule) test('UniSat does not search Ethereum wallets', async () => {
  const unisat = {
    on() {},
    requestAccounts: async () => [BITCOIN],
    getAccounts: async () => [BITCOIN],
    getNetwork: async () => 'livenet',
    signMessage: async (words) => proofOf('unisat', BITCOIN, words),
  };
  const seen = await page([{ ...rabby, reply }], { unisat });
  assert.equal((await seen.effect('wallet-unisat', 'token-1', link)).status, 'linked');
  assert.equal(seen.discoveries(), 0);
  assert.equal(seen.asked.some(([, method]) => method.startsWith('eth_')), false);
});

if (vm.SourceTextModule) test('a cancelled connection saves nothing when the wallet later says yes', async () => {
  let accounts, signature;
  const stop = new AbortController();
  const waiting = await page([{ ...metamask, reply: (call) => {
    if (call.method === 'eth_requestAccounts') return new Promise((resolve) => { accounts = resolve; });
    return reply(call);
  } }]);
  const first = waiting.effect('wallet-metamask', 'token-1', link, { signal: stop.signal });
  await until('the question for the address', () => accounts);
  stop.abort();
  await assert.rejects(first, /cancelled/i);
  accounts([ADDRESS]);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(waiting.posted, []);

  const later = new AbortController();
  const signing = await page([{ ...metamask, reply: (call) => {
    if (call.method === 'personal_sign') return new Promise((resolve) => { signature = () => resolve(signs(call)); });
    return reply(call);
  } }]);
  const second = signing.effect('wallet-metamask', 'token-1', link, { signal: later.signal });
  await until('the question for the signature', () => signature);
  later.abort();
  await assert.rejects(second, /cancelled/i);
  signature();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(signing.posted.some(([url]) => url.endsWith('/verify')), false);
});

if (vm.SourceTextModule) test('MetaMask is asked to connect when another wallet is also there', async () => {
  const { effect, asked } = await page([rabby, metamask]);
  assert.equal((await effect('wallet-metamask', 'token-1', link)).status, 'linked');
  assert.ok(asked.length && asked.every(([rdns]) => rdns === 'io.metamask'));
});

if (vm.SourceTextModule) test('conflicting announcements drop only that wallet', async () => {
  const askedShared = [];
  const shared = { on() {}, request: async (call) => {
    askedShared.push(call.method);
    return reply(call);
  } };
  const { effect, asked } = await page([
    { rdns: 'io.other', name: 'Other Wallet', reply },
    { rdns: 'io.rabby', uuid: 'r1', name: 'Rabby Wallet', provider: shared, reply },
    { rdns: 'io.rabby.alt', uuid: 'r2', name: 'Rabby alt', provider: shared, reply },
  ]);
  assert.equal((await effect('wallet-metamask', 'token-1', link)).status, 'linked');
  assert.ok(asked.length && asked.every(([rdns]) => rdns === 'io.other'));
  assert.deepEqual(askedShared, []);
});

if (vm.SourceTextModule) test('a wallet mark that is not a small image is left out of the choice', async () => {
  const prefix = 'data:image/png;base64,';
  const small = `${prefix}AAAA`;
  let oversized = 65537;
  while ((oversized - prefix.length) % 4) oversized += 1;
  const huge = prefix + 'A'.repeat(oversized - prefix.length);
  assert.ok(huge.length > 65536);
  const { effect } = await page([
    { rdns: 'io.rabby', name: 'Rabby Wallet', icon: '<svg></svg>', reply },
    { rdns: 'com.brave.wallet', name: 'Brave Wallet', icon: small, reply },
    { rdns: 'io.other', name: 'Other Wallet', icon: huge, reply },
    { rdns: 'io.none', name: 'No Mark Wallet', reply },
  ]);
  const choices = await effect('wallet-metamask', 'token-1', link).catch((error) => error.walletChoices);
  assert.deepEqual([...choices].map((choice) => [choice.name, choice.icon]), [
    ['Brave Wallet', small], ['No Mark Wallet', null], ['Other Wallet', null], ['Rabby Wallet', null],
  ]);
});

if (vm.SourceTextModule) test('UniSat Add address takes the new address', async () => {
  const other = `bc1q${'b'.repeat(38)}`;
  const unisat = {
    on() {},
    requestAccounts: async () => [other],
    getAccounts: async () => [other],
    getNetwork: async () => 'livenet',
    signMessage: async (words) => proofOf('unisat', other, words),
  };
  const { effect, posted } = await page([], { unisat });
  assert.equal((await effect('wallet-unisat', 'token-1', { kind: 'link', known: [BITCOIN] })).status, 'linked');
  assert.equal(posted.find(([url]) => url.endsWith('/challenge'))[1].address, other);
});

if (vm.SourceTextModule) test('who tries Add address again answers the question still open', async () => {
  let answer;
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'wallet_requestPermissions') return new Promise((resolve) => { answer = resolve; });
    if (call.method === 'eth_accounts') return [ADDRESS, OTHER];
    if (call.method === 'personal_sign') {
      assert.equal(call.params[1], OTHER);
      return signs(call);
    }
    return reply(call);
  } };
  const stop = new AbortController();
  const { effect, asked, posted } = await page([wallet]);
  const first = effect('wallet-metamask', 'token-1', { kind: 'link', known: [ADDRESS] }, { signal: stop.signal });
  await until('the question for permissions', () => answer);
  stop.abort();
  await assert.rejects(first, /cancelled/i);
  const second = effect('wallet-metamask', 'token-2', { kind: 'link', known: [ADDRESS] });
  answer(null);
  assert.equal((await second).status, 'linked');
  assert.equal(asked.filter(([, method]) => method === 'wallet_requestPermissions').length, 1);
  assert.equal(posted.find(([url]) => url.endsWith('/challenge'))[1].address, OTHER);
});

if (vm.SourceTextModule) test('an approval waits one second for a silent wallet', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const wallet = { ...metamask, reply: (call) => call.method === 'eth_accounts' ? new Promise(() => {}) : reply(call) };
  const { effect, asked, posted } = await page([wallet]);
  const pending = effect('wallet-metamask', 'token-1', approve);
  // The clock of the page stands still here.
  await until('the question to the silent wallet', () => asked.length);
  assert.equal(asked.length, 1);
  assert.equal(asked[0][1], 'eth_accounts');
  let settled = false;
  pending.then(() => { settled = true; }, () => { settled = true; });
  t.mock.timers.tick(999);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false, 'the wait is still open before one second');
  t.mock.timers.tick(1);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, true, 'the wait ends at one second');
  await assert.rejects(pending, /cannot confirm access/);
  assert.equal(posted.some(([url]) => url.endsWith('/handoff')), false);
});

const signedNothing = ({ asked }) => assert.equal(asked.some(([, method]) => ['personal_sign', 'eth_sendTransaction'].includes(method)), false);
/** UniSat of this browser. `now` is what it has selected, and `signs` what it was asked to sign. */
function unisatOf(now = {}) {
  Object.assign(now, { address: BITCOIN, network: 'livenet', signs: [], ...now });
  return { on() {}, requestAccounts: async () => [now.address], getAccounts: async () => [now.address], getNetwork: async () => now.network,
    signMessage: async (words) => { now.signs.push(words); return proofOf('unisat', now.address, words); } };
}
const approveUniSat = { kind: 'approve', approvalRequestId: 'r1' };

if (vm.SourceTextModule) test('a wallet that goes away before it is asked to sign gets nothing', async () => {
  const wallets = [metamask];
  const linking = await page(wallets, { during: (url) => { if (url.endsWith('/challenge')) wallets.length = 0; } });
  await assert.rejects(linking.effect('wallet-metamask', 'token-1', link), /not available/);
  signedNothing(linking);
  const signers = [{ ...metamask, reply: (call) => { if (call.method === 'eth_accounts') signers.length = 0; return reply(call); } }];
  const signing = await page(signers);
  await assert.rejects(signing.effect('wallet-metamask', 'token-1', approve), /not available/);
  signedNothing(signing);
  assert.equal(signing.state.requests[0].status, 'pending', 'the request is not used up');
});

if (vm.SourceTextModule) test('another address than the one that was shared is not asked to sign', async () => {
  let selected = ADDRESS;
  const switches = { ...metamask, reply: (call) => call.method === 'eth_accounts' ? [selected] : reply(call) };
  const evm = await page([switches], { during: (url) => { if (url.endsWith('/challenge')) selected = OTHER; } });
  await assert.rejects(evm.effect('wallet-metamask', 'token-1', link), /account changed before signing/);
  signedNothing(evm);
  const now = {}, unisat = unisatOf(now);
  const bitcoin = await page([], { unisat, during: (url) => { if (url.endsWith('/challenge')) now.address = `bc1q${'b'.repeat(38)}`; } });
  await assert.rejects(bitcoin.effect('wallet-unisat', 'token-1', link), /account changed before signing/);
  assert.deepEqual(now.signs, []);
});

if (vm.SourceTextModule) test('UniSat signs for Bitcoin only, also when it changes in between', async () => {
  const away = {};
  const first = await page([], { unisat: unisatOf(away) });
  away.network = 'unknown';
  await assert.rejects(first.effect('wallet-unisat', 'token-1', link), /Switch UniSat to Bitcoin mainnet/);
  assert.deepEqual([first.posted, away.signs], [[], []]);
  const later = {};
  const second = await page([], { unisat: unisatOf(later), during: (url) => { if (url.endsWith('/challenge')) later.network = 'testnet'; } });
  await assert.rejects(second.effect('wallet-unisat', 'token-1', link), /Switch UniSat to Bitcoin mainnet/);
  assert.deepEqual(later.signs, []);
});

if (vm.SourceTextModule) test('UniSat signs a request once with its own address, and with no other', async () => {
  const now = {};
  const own = await page([], { unisat: unisatOf(now) });
  assert.equal((await own.effect('wallet-unisat', 'token-1', approveUniSat)).status, 'completed');
  assert.deepEqual([now.signs, said(own.posted)], [['Hello'], [[false, false]]]);
  const other = {}, unisat = unisatOf(other);
  other.address = `bc1q${'b'.repeat(38)}`;
  const away = await page([], { unisat });
  await assert.rejects(away.effect('wallet-unisat', 'token-1', approveUniSat), (error) => /Switch to the connected Bitcoin account/.test(error.message) && error.over === true);
  assert.deepEqual([other.signs, said(away.posted)], [[], [[true, true]]]);
});

if (vm.SourceTextModule) test('only an answer of Home that says so is a connection or a finished request', async () => {
  const pending = (step) => (url, answer) => url.endsWith(step) ? { ...answer, status: 'pending' } : undefined;
  const pays = { ...metamask, reply: (call) => call.method === 'eth_chainId' ? '0x2105' : call.method === 'eth_sendTransaction' ? HASH : reply(call) };
  for (const [connector, action, wallets, more] of [
    ['wallet-metamask', link, [metamask], {}],
    ['wallet-unisat', link, [], { unisat: unisatOf() }],
    ['wallet-metamask', approve, [metamask], {}],
    ['wallet-metamask', approve, [pays], { intent: 'transaction_intent' }],
    ['wallet-unisat', approveUniSat, [], { unisat: unisatOf() }],
  ]) {
    const { effect } = await page(wallets, { ...more, during: pending(action === link ? '/verify' : '/complete') });
    await assert.rejects(effect(connector, 'token-1', action), /Runtime returned an invalid/, `${connector} ${action.kind} ${more.intent ?? ''}`);
  }
});

if (vm.SourceTextModule) test('Home says that it saves an address of UniSat before it does', async () => {
  const { effect, posted } = await page([], { unisat: unisatOf() }), saving = [];
  await effect('wallet-unisat', 'token-1', link, { saving: () => saving.push(posted.map(([url]) => url.split('/').at(-1))) });
  assert.deepEqual(saving, [['challenge']]);
});

if (vm.SourceTextModule) test('a payment without the yes in Home asks no wallet for anything', async () => {
  const { effect, asked, state } = await page([metamask], { intent: 'transaction_intent' });
  state.requests[0].confirmed = false;
  await assert.rejects(effect('wallet-metamask', 'token-1', approve), /Confirm in Home first/);
  assert.deepEqual([asked, state.requests[0].status], [[], 'pending']);
});

if (vm.SourceTextModule) test('an address that changes with the chain does not pay', async () => {
  let active = '0x14', selected = ADDRESS;
  const wallet = { ...metamask, reply(call) {
    if (call.method === 'eth_chainId') return active;
    if (call.method === 'eth_accounts') return [selected];
    if (call.method === 'wallet_switchEthereumChain') { active = call.params[0].chainId; selected = OTHER; return null; }
    return reply(call);
  } };
  const moved = await page([wallet], { intent: 'transaction_intent' });
  await assert.rejects(moved.effect('wallet-metamask', 'token-1', approve), (error) => /Switch to the connected account/.test(error.message) && error.over === true);
  signedNothing(moved);
  assert.deepEqual(said(moved.posted), [[true, true]]);
});

if (vm.SourceTextModule) test('a payment of another address, and a result that is no payment, go nowhere', async () => {
  const wallet = { ...metamask, reply: (call) => call.method === 'eth_chainId' ? '0x2105' : call.method === 'eth_sendTransaction' ? '0x12' : reply(call) };
  const foreign = await page([wallet], { intent: 'transaction_intent', during: (url, answer) => url.endsWith('/handoff')
    ? { ...answer, handoff: { ...answer.handoff, transaction: { ...answer.handoff.transaction, from: OTHER } } } : undefined });
  await assert.rejects(foreign.effect('wallet-metamask', 'token-1', approve), /invalid EVM transaction/);
  signedNothing(foreign);
  const odd = await page([wallet], { intent: 'transaction_intent' });
  await assert.rejects(odd.effect('wallet-metamask', 'token-1', approve), /invalid transaction hash/);
  assert.deepEqual(said(odd.posted), [], 'Home is told nothing that is not true');
});

if (vm.SourceTextModule) test('anything else is refused before a wallet hears of it', async () => {
  const { effect, asked, posted } = await page([metamask]);
  for (const [connector, token, action] of [
    ['wallet-walletconnect', 'token-1', link],
    ['wallet-metamask', '', link],
    ['wallet-metamask', 'token-1', { kind: 'approve', approvalRequestId: 'r1' }],
    ['wallet-metamask', 'token-1', { kind: 'link', more: 1 }],
    ['wallet-metamask', 'token-1', { kind: 'other' }],
    ['wallet-unisat', 'token-1', { kind: 'approve', approvalRequestId: 'r1', linkedAddress: ADDRESS }],
  ]) await assert.rejects(effect(connector, token, action), /denied/);
  assert.deepEqual([asked, posted], [[], []]);
});
