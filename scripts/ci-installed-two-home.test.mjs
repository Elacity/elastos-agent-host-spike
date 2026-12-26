import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {assertCommunityMessage, assertReceivedDirect, assertSenderDelivery, assertMessageOrigins, registrationRefusal, browserOptions, pagesAtFailure} from './ci-installed-two-home-journey.mjs';

test('Each namespace browser keeps Playwright control on its pipe and reaches its own loopback', () => {
  const chromium = {executablePath:()=> '/fixture/chromium'};
  const a = browserOptions(chromium,'namespace-a','fixture', {PATH:'/fixture/bin'});
  const b = browserOptions(chromium,'namespace-b','fixture', {PATH:'/fixture/bin'});
  assert(a.executablePath.endsWith('/ci-two-home-browser.sh'));
  assert.equal(a.env.ELASTOS_BROWSER_NAMESPACE,'namespace-a');
  assert.equal(b.env.ELASTOS_BROWSER_NAMESPACE,'namespace-b');
  assert.equal(a.env.ELASTOS_BROWSER_EXECUTABLE,'/fixture/chromium');
  assert.deepEqual(browserOptions(chromium,null,'fixture'),{headless:true,args:['--two-home-fixture=fixture']});
});

test('Registration refusal retains a plain-text reason within the receipt bound', async () => {
  const response = {url:()=> 'http://localhost/api/auth/passkey/register/begin', ok:()=>false,
    request:()=>({method:()=> 'POST'}), status:()=>403, text:async()=> 'local owner required'};
  assert.deepEqual(await registrationRefusal(response,0), {home:0,method:'POST',
    path:'/api/auth/passkey/register/begin',status:403,reason:'local owner required'});
  assert.equal((await registrationRefusal({...response,text:async()=> 'x'.repeat(1000)},1)).reason.length,512);
  assert.equal(await registrationRefusal({...response,ok:()=>true},0),undefined);
  assert.equal(await registrationRefusal({...response,url:()=> 'http://localhost/api/other'},0),undefined);
});

test('A failure keeps what stood on every open page, and tells no answer from an empty page', async () => {
  let asked = 0;
  const frame = text => ({isDetached:() => false, evaluate:async() => {
    if (text === null || text === 'after a load' && ++asked < 3) throw new Error('page is loading');
    return text;
  }});
  const page = (url, texts, broken) => ({url:() => url, frames:() => texts.map(frame),
    screenshot:async({path}) => {if (broken) throw new Error('page is loading'); return Buffer.from(path);}});
  const pictures = [];
  const seen = await pagesAtFailure([
    {name:'a', context:{pages:() => [page('http://localhost:1/home/?x=1#home_token=secret', ['Good morning', '\n\n  Chat \n']), page('about:blank', [''])]}},
    {name:'b', context:{pages:() => [page('http://localhost:2/home/', [null], true), page('http://localhost:2/home/', ['after a load']), page('http://localhost:2/home/', ['x'.repeat(50000)])]}},
  ], file => {pictures.push(file); return '/evidence/'+file;}, 1000);
  assert.deepEqual(seen.map(({text, ...rest}) => rest), [
    {home:'a', path:'/home/', picture:'failed-a-0.png'}, {home:'a', path:'blank', picture:'failed-a-1.png'},
    {home:'b', path:'/home/', picture:null}, {home:'b', path:'/home/', picture:'failed-b-1.png'},
    {home:'b', path:'/home/', picture:'failed-b-2.png'}]);
  assert.deepEqual(seen.map(row => row.text), ['Good morning\nChat\n', '', null, 'after a load', 'x'.repeat(20000)]);
  assert.equal(pictures.length, 5);
  assert(!JSON.stringify(seen).includes('secret'));
});

test('A page that never answers is recorded in time, and its late refusal ends nothing', {timeout:20000}, async () => {
  const waiting = [];
  const hangs = () => new Promise((_, reject) => waiting.push(reject));
  const page = {url:() => 'http://localhost:1/home/', frames:() => [{isDetached:() => true, evaluate:hangs}], screenshot:hangs};
  assert.deepEqual(await pagesAtFailure([{name:'b', context:{pages:() => [page]}}], file => file, 200),
    [{home:'b', path:'/home/', picture:null, text:null}]);
  // Closing the browser refuses what still waits. The test runner fails a test that leaves a refusal unhandled.
  assert.equal(waiting.length, 2);
  for (const reject of waiting) reject(new Error('Target page, context or browser has been closed'));
  await new Promise(resolve => setTimeout(resolve, 50));
});

const journeyFile = fileURLToPath(new URL('./ci-installed-two-home-journey.mjs', import.meta.url));

for (const [fails, failedStep] of [['launch', 'open chat-room at a'], ['Community', 'open Community at a']])
test(`A journey that fails at ${fails} names that step and keeps its record when a browser does not close`, () => {
  const root = mkdtempSync(join(tmpdir(), 'two-home-record-'));
  try {
    for (const name of ['evidence', 'control']) mkdirSync(join(root, name));
    // Both Homes sign in. Then A's Home does not open Chat, or Chat opens and its Community does not.
    writeFileSync(join(root, 'playwright.cjs'), `
      const locator = name => ({fill:async() => {}, waitFor:async() => {}, click:async() => {
        if (${fails === 'Community'} && name.includes('data-conversation-choice')) throw new Error('Community does not open');}});
      const page = () => ({on() {}, goto:async() => {}, locator, waitForFunction:async() => {},
        waitForResponse:async() => ({status:() => 200, ok:() => true}), evaluate:async() => {
          if (${fails === 'launch'}) throw new Error('Chat does not open'); return {route:'/apps/chat-room/'};},
        url:() => 'http://localhost/home/', frames:() => [], screenshot:async() => Buffer.from('')});
      const context = () => {const pages = []; return {route:async() => {}, pages:() => pages,
        newPage:async() => {const next = page(); pages.push(next); return next;}, newCDPSession:async() => ({send:async() => {}})};};
      exports.chromium = {launch:async() => ({newContext:async() => context(), close:async() => {throw new Error('browser does not close');}})};
    `);
    const ran = spawnSync(process.execPath, [journeyFile, 'http://localhost:1', 'http://localhost:2', join(root, 'evidence'), join(root, 'control'), 'localhost'],
      {encoding:'utf8', timeout:30000, env:{...process.env, BROWSER_OPERATOR_PLAYWRIGHT_CORE:join(root, 'playwright.cjs'),
        ELASTOS_TWO_HOME_NAMESPACES:'[]', ELASTOS_TWO_HOME_PASSPHRASE:'none'}});
    assert.match(ran.stderr, /browser does not close/);
    assert.notEqual(ran.status, 0);
    const record = JSON.parse(readFileSync(join(root, 'evidence/two-home-ui.json'), 'utf8'));
    assert.deepEqual([record.status, record.failed_step, record.pages_at_failure.length], ['failed', failedStep, fails === 'launch' ? 2 : 4]);
  } finally {rmSync(root, {recursive:true});}
});

test('A restarted Home that does not open is named by what it shows: a passphrase question, or a page that loads', async () => {
  const source = readFileSync(journeyFile, 'utf8');
  const from = source.indexOf("await runtime('start_b');"), to = source.indexOf('const restarted=', from);
  assert(from > 0 && to > from);
  const AsyncFunction = (async () => {}).constructor;
  const reopen = new AsyncFunction('runtime', 'b', 'asksPassphrase', 'homeReady',
    `let step='start_b'; try {${source.slice(from, to)}} catch {return step;} return 'opened';`);
  const page = {reload:async() => {}, waitForFunction:async() => {}, locator:() => ({isVisible:async() => true, click:async() => {}})};
  const late = async() => {throw new Error('deadline');};
  assert.equal(await reopen(async() => {}, {page}, true, late), 'B Home page asks for the passphrase again and opens');
  assert.equal(await reopen(async() => {}, {page}, false, late), 'B loads Home again');
  assert.equal(await reopen(async() => {}, {page}, false, async() => {}), 'opened');
});

test('Community proof rejects wrong text, wrong identity and the receiving Home own post', () => {
  const message = {message_id:'post:one', body:'fresh post', from_current_session:false};
  assertCommunityMessage({objects:[message]}, 'post:one', 'fresh post');
  for (const broken of [{body:'other text'}, {message_id:'post:two'}, {from_current_session:true}]) {
    assert.throws(() => assertCommunityMessage({objects:[{...message,...broken}]}, 'post:one', 'fresh post'), assert.AssertionError);
  }
});

test('Direct receive proof requires the exact incoming message and received state', () => {
  const message = {message_id:'dm:one', text:'fresh direct', direction:'incoming', delivery_state:'received'};
  assertReceivedDirect([message], 'dm:one', 'fresh direct');
  for (const broken of [{text:'other text'}, {message_id:'dm:two'}, {direction:'outgoing'}, {delivery_state:'pending'}]) {
    assert.throws(() => assertReceivedDirect([{...message,...broken}], 'dm:one', 'fresh direct'), assert.AssertionError);
  }
});

test('Sender delivered requires both the settled API state and the exact message time', () => {
  const message = {direction:'outgoing', delivery_state:'receipt_settled', created_at:42};
  assertSenderDelivery(message, '00:00');
  for (const detail of ['Sending', 'Expired', '', 'Delivered', '01:00']) {
    assert.throws(() => assertSenderDelivery(message, detail), assert.AssertionError);
  }
  for (const state of ['pending','expired','received']) {
    assert.throws(() => assertSenderDelivery({...message,delivery_state:state}, '00:00'), assert.AssertionError);
  }
});

test('Home origins use the arrangement browser host and reject a mismatch', () => {
  assertMessageOrigins(['http://localhost/','http://localhost/'], 'localhost');
  assertMessageOrigins(['http://127.0.0.1/','http://127.0.0.1/'], '127.0.0.1');
  assert.throws(()=>assertMessageOrigins(['http://localhost/','http://127.0.0.1/'], 'localhost'), assert.AssertionError);
  assert.throws(()=>assertMessageOrigins(['http://localhost/'], undefined), assert.AssertionError);
});
