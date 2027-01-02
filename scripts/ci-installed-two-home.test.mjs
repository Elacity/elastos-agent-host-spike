import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {moment} from '../capsules/home/browser/gui/screen/words.js';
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

for (const [fails, failedStep] of [['launch', 'open chat-room at a'], ['Community', 'open Community at a'],
  ['component Community at B', 'open Community at b']])
test(`A journey that fails at ${fails} names that step and keeps its record when a browser does not close`, () => {
  const root = mkdtempSync(join(tmpdir(), 'two-home-record-'));
  try {
    for (const name of ['evidence', 'control']) mkdirSync(join(root, name));
    // Both Homes sign in. Then A's Home does not open Chat, or Chat opens and its Community does not.
    writeFileSync(join(root, 'playwright.cjs'), `
      const component = ${fails === 'component Community at B'};
      const route = component ? '/home/' : '/apps/chat-room/';
      let opened = 0;
      // What home-place.mjs looks at to find Chat in Home's own page.
      const holds = {isVisible:async() => false, elementHandle:async() => ({contentFrame:async() => null, evaluate:async() => ['screen', '1']})};
      const launched = {attach_kind:'screen', app:'chat-room', run:'r1', app_token:'chat'};
      const locator = name => ({...holds, fill:async() => {}, count:async() => component && name === '#home-desktop' ? 1 : 0,
        first:() => ({...holds, waitFor:async() => {}}), last:() => ({...holds, waitFor:async() => {}, page:() => page()}),
        locator, waitFor:async() => {
        if (name.startsWith('body[') || name.startsWith('[data-id="wish.')) return;
        if (component && !name.includes('textarea:enabled')) throw new Error('wrong composer');
      }, click:async() => {
        if (component && name !== '#home-unlock-primary') {
          if (!name.includes('data-key="community"') || ++opened === 2) throw new Error('Community does not open');
        }
        if (${fails === 'Community'} && name.includes('data-conversation-choice')) throw new Error('Community does not open');}});
      const page = () => ({on() {}, goto:async() => ({ok:() => true}), locator, waitForFunction:async() => {},
        mainFrame() { return this; }, parentFrame:() => null, isClosed:() => false,
        waitForResponse:async() => ({status:() => 200, ok:() => true, json:async() => launched}), evaluate:async(run) => {
          if (String(run).includes('window.origin')) return 'null';

          if (${fails === 'launch'}) throw new Error('Chat does not open'); return {route};},
        url:() => 'http://localhost'+route, frames:() => [], screenshot:async() => Buffer.from(''), page() { return this; },
        evaluateHandle:async() => ({asElement:() => ({contentFrame:async() => page()})})});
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
    assert.deepEqual([record.status, record.failed_step, record.pages_at_failure.length], ['failed', failedStep, {launch:2, Community:4}[fails] ?? 5]); // one more page asks for a Chat that Home draws
  } finally {rmSync(root, {recursive:true});}
});

test('Component Chat shows automatic delivery during a block and the original time after recovery', async () => {
  const source = readFileSync(journeyFile, 'utf8');
  const part = (start, end) => {
    const from = source.indexOf(start), to = source.indexOf(end, from);
    assert(from >= 0 && to > from);
    return source.slice(from, to);
  };
  const AsyncFunction = (async () => {}).constructor;
  const run = new AsyncFunction('assert', 'join', 'assertReceivedDirect', 'assertSenderDelivery', 'direct',
    'runtime', 'api', 'senderMessage', 'until', 'elastosWords', 'narrow', `
    ${part('function componentChat(', 'export function assertMessageOrigins')}
    const result={results:{}}, conversation={conversation_id:'ben'}, ac='a', bc='b', path='/messages', evidence='.';
    const process={env:{ELASTOS_TWO_HOME_FAILURE_CHECK:'1'}};
    const text='first', settled=await senderMessage(text), received={delivery_state:'received'};
    ${part('const component=componentChat(direct)', '// One round after a transition')}
    return result;`);
  // While Home draws the messages anew for a phone, the button of a row has no box for a moment.
  const exercise = async (extra = '', badge = 'Sending', boxes = [null, {x:330,width:40}]) => {
    let text='first', blocked=false, request, measured=0;
    const actions = [];
    const locators = {
      '.s-messages-row.s-own': {filter:({has}) => {
        assert.equal(has, text);
        return {locator, waitFor:async()=>{}, innerText:async()=>text+extra};
      }},
      '.s-said-text': {filter:({hasText})=>hasText, innerText:async()=>text},
      '.s-badge:not(.s-tone-accent)': {waitFor:async()=>{}, evaluate:fn=>fn({firstChild:{textContent:blocked?badge:'Arrived'}})},
      '.s-at time': {waitFor:async()=>{}, evaluate:fn=>fn({dateTime:'2020-01-02T03:04:00Z',
        innerText:moment({at_ms:1577934240000,look:'day_and_clock'},Date.now(),'en-GB')})},
      '.s-row-button[title="More"]': {click:()=>actions.push('More'), boundingBox:()=>boxes[Math.min(measured++,boxes.length-1)]},
      'dialog[data-id="message-state"]': {
        innerText:()=> 'Not there yet\nYour Home keeps it and delivers it as soon as it reaches Two Home B’s Home. You need not do anything.',
        getByRole:roleButton,
      },
    };
    function roleButton(role, {name, exact}) {
      assert.equal(exact,true);
      return {click:()=>actions.push(role+' '+name)};
    }
    const locator = name => locators[name];
    const direct = {drawn:true, locator,
      getByRole:roleButton, screenshot:async()=>{}, setViewportSize:async()=>{}, evaluate:async()=>true};
    const runtime = action => {
      actions.push(action);
      if (action==='observe_blocked') return {observation:{b_alive:true,b_health:200,dropped_packets:1}};
      blocked = action==='block_paths';
    };
    const api = (home, path, body) => {
      if (home==='b') return {messages:[{message_id:'m',text,direction:'incoming',delivery_state:'received'}]};
      if (request) assert.deepEqual(body,request);
      request=body;
      text=body.text;
      return {status:'pending'};
    };
    const sender = () => ({message_id:'m',direction:'outgoing',created_at:1577934240,
      delivery_state:blocked?'pending':'receipt_settled',delivery_issue:blocked?'peer_unreachable':null});
    const until = async (label, read) => {
      for (let tries=0; tries<3; tries++) {const value=await read(); if(value) return value;}
      throw new Error(label+' deadline');
    };
    const result = await run(assert,join,assertReceivedDirect,assertSenderDelivery,direct,runtime,api,sender,until,{locale:()=> 'en-GB'},
      content => {assert.equal(content,direct); actions.push('narrow');});
    assert.deepEqual(actions,['block_paths','More','menuitem When it arrived','button OK','narrow','observe_blocked','unblock_paths']);
    assert.equal(result.visible_failure.component,true);
    assert.equal(result.visible_failure.ui_detail,'Sending');
    assert.equal(result.results.visible_failure,'passed');
    assert.equal(result.results.network_recovery,'passed');
  };
  await exercise();
  await assert.rejects(exercise('Retry'), /nothing asks the person/);
  await assert.rejects(exercise('', 'Unconfirmed'), /bounded visible delivery failure/);
  await assert.rejects(exercise('', 'Sending', [null]), /is there on a phone/);
  // A button that stands outside is red at once, also when it would come into reach later.
  for (const box of [{x:340,width:40}, {x:-1,width:40}]) {
    await assert.rejects(exercise('', 'Sending', [null, box, {x:330,width:40}]), /stays reachable on a phone/);
  }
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

test('Chat with ticks shows the receipt minute when delivery crosses a minute boundary', () => {
  const message = {message_id:'m', direction:'outgoing', delivery_state:'receipt_settled', created_at:59};
  const receipt = {message_id:'m', state:'arrived', arrived_at:60};
  const details = {messages:[{...receipt, message_id:'other', arrived_at:59}, receipt]};
  assertSenderDelivery(message, '00:01', details);
  assert.throws(() => assertSenderDelivery(message, '00:00', details), assert.AssertionError);
  for (const messages of [[details.messages[0]], [{...receipt, arrived_at:null}], [{...receipt, state:'waiting'}]]) {
    assert.throws(() => assertSenderDelivery(message, '00:00', {messages}), assert.AssertionError);
    assert.throws(() => assertSenderDelivery(message, '00:01', {messages}), assert.AssertionError);
  }
});

test('Sender delivered requires both the settled API state and the exact message time', () => {
  const message = {direction:'outgoing', delivery_state:'receipt_settled', created_at:42};
  assertSenderDelivery(message, '00:00');
  for (const detail of ['Sending', 'On your Home, not there yet', 'Expired', '', 'Delivered', '01:00']) {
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
