import test from 'node:test';
import {pressSeen} from './lib/home-pages-fixture.mjs';
import assert from 'node:assert/strict';
import {setTimeout as delay} from 'node:timers/promises';
import {signinFixture, installSigninProviders, evmAddress, bitcoinAddress, sampleMethod} from './lib/wallet-signin-fixture.mjs';
import {requireProductSmokePlaywright, productSmokeLaunchOptions} from './product-smoke-browser.mjs';
import {windowTestOptions} from './lib/walletconnect-window-resources.mjs';
import {startSystemFixtureServer, jsonResponse, makeAppearanceRecord, makeSystemSummary} from './system-uiux-fixture.mjs';

async function requestBarrier(promise) {
  let timer;
  try {
    return await Promise.race([promise,new Promise((_,reject)=>{timer=setTimeout(()=>reject(new Error('Fixture account request did not settle')),15000);})]);
  } finally {clearTimeout(timer);}
}

// Observe the task after the real response body has been consumed. Product
// promise continuations (including a render or a press wait) run before it.
function observeAccountReads() {
  window.fixtureAccountReads = {inventory:0,summary:0,passkeys:0};
  window.fixtureAccountReadTasks = {inventory:0,summary:0,passkeys:0};
  const originalFetch = window.fetch;
  window.fetch = async (...args) => {
    const response = await originalFetch(...args);
    const kind = new URL(response.url).pathname.match(/\/api\/(?:apps\/wallet\/wallet|auth)\/(inventory|summary|passkeys)$/)?.[1];
    const consumed = () => {
      const read = ++window.fixtureAccountReads[kind];
      setTimeout(() => {window.fixtureAccountReadTasks[kind] = read;}, 0);
    };
    // A refusal can be known by its number alone.
    if (kind && !response.ok) consumed();
    else if (kind) {
      const json = response.json.bind(response);
      response.json = async () => {
        const body = await json();
        consumed();
        return body;
      };
    }
    return response;
  };
}
async function accountReads(frame) {
  return frame.locator('body').evaluate(() => ({...window.fixtureAccountReads}));
}
async function waitForAccountRead(frame, before, target = 'system', kind = 'inventory') {
  await frame.locator('body').evaluate((_body,{before,target,kind}) => new Promise((resolve,reject) => {
    const deadline = Date.now() + 15000;
    function check() {
      const reads = window.fixtureAccountReadTasks;
      if (reads[kind] > before[kind] && (target === 'system' || reads.summary > before.summary)) return resolve();
      if (Date.now() >= deadline) return reject(new Error('Account response body was not consumed: ' + JSON.stringify({before,reads,target})));
      setTimeout(check, 10);
    }
    check();
  }), {before,target,kind});
}

// A page can still be reading when its test is done. Closed in the middle, that answer would be an error of the test.
async function leave(context, release = () => {}) {
  release();await context.unrouteAll({behavior:'wait'});await context.close();
}

// Real capsule documents and native presses: locator.click() can retry a
// detached target and hide the click a person loses during a focus refresh.
for (const engine of ['chromium', 'webkit']) for (const target of ['system']) {
  test(`Add wallet survives focus refresh in ${target} (${engine})`, windowTestOptions(engine,180000), async () => {
    const fixture = await signinFixture();
    fixture.state.methods = []; fixture.state.connected = []; fixture.state.passkeyCount = 1;
    let browser;
    const counts = {engine, target, attempts:0, chooser:0, connector:0, during:{attempts:0, chooser:0, connector:0}, settled:{attempts:0, chooser:0, connector:0}};
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true, ...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      for (let trial = 0; trial < 12; trial++) {
        const context = await browser.newContext({viewport:{width:1440,height:1000}});
        let release = () => {};
        try {
          await context.addInitScript(installSigninProviders, {evmAddress,bitcoinAddress});
          await context.addInitScript(observeAccountReads);
          const page = await context.newPage(); page.setDefaultTimeout(15000);
          const errors = []; page.on('pageerror', error => errors.push(error.message));
          await context.route('**/api/auth/passkeys', async route => {await delay(80); await route.continue();});
          let hold = false, requested = () => {}, finished = () => {};
          let held = Promise.resolve();
          await context.route('**/api/apps/wallet/wallet/inventory', async route => {
            const response = await route.fetch();
            if (hold && route.request().frame().url().includes(`/apps/${target}/`)) {
              hold = false; requested(); await held; await delay(120);
              await route.fulfill({response}); finished();
            } else {await delay(120); await route.fulfill({response});}
          });
          await page.goto(fixture.origin + '/home/');
          await page.waitForFunction(() => window.fixtureReady);
          await page.evaluate(() => window.showFixtureApps());
          const frame = page.frameLocator(`iframe[title=${target}]`);
          const add = frame.getByRole('button', {name:'Add wallet',exact:true});
          await add.waitFor();
          // System shows this heading only after its first complete list render.
          await frame.getByRole('heading',{name:'Wallets for sign-in',exact:true}).waitFor();
          const before = await accountReads(frame);
          const seen = new Promise(resolve => requested = resolve);
          const done = new Promise(resolve => finished = resolve);
          held = new Promise(resolve => release = resolve); hold = true;
          await page.evaluate(() => {document.body.tabIndex = -1; document.body.focus();});
          await frame.locator('body').evaluate(body => {body.tabIndex = -1; body.focus();});
          await requestBarrier(seen);
          const during = trial % 2 === 0, group = counts[during ? 'during' : 'settled'];
          const box = await add.boundingBox();
          await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
          if (during) await page.mouse.down();
          release(); await requestBarrier(done);
          // Wait for the product to consume the response and reach its render.
          // A single native press is retained; this never retries a lost click.
          await waitForAccountRead(frame, before, target);
          if (!during) await page.mouse.down();
          await page.mouse.up(); counts.attempts++; group.attempts++;
          const chooser = page.locator('.signin-dialog');
          const choice = chooser.locator('.connection-option').filter({hasText:'MetaMask'});
          await choice.waitFor({state:'visible'});
          counts.chooser++; group.chooser++;
          await pressSeen(choice);
          const connector = chooser.getByRole('button',{name:'Sign message',exact:true});
          await connector.waitFor({state:'visible'});
          counts.connector++; group.connector++;
          assert.deepEqual(errors, []);
        } finally {await leave(context, release);}
      }
      console.log('ADD_WALLET_COUNTS ' + JSON.stringify(counts));
      assert.equal(counts.chooser, counts.attempts, JSON.stringify(counts));
      assert.equal(counts.connector, counts.chooser, JSON.stringify(counts));
    } finally {await browser?.close(); await fixture.close();}
  });
}

// The former page of Wallet, which no release ships any more. Its summary read
// rebuilds the view while a single native press is held on each Connect button.
// Only the press is looked at here: Home opens no window for MetaMask or UniSat.
for (const engine of ['chromium', 'webkit']) {
  test(`A press on Connect in Wallet's former page survives delayed refresh (${engine})`, windowTestOptions(engine,90000), async () => {
    const fixture = await signinFixture();
    fixture.state.methods = []; fixture.state.connected = []; fixture.state.passkeyCount = 1;
    const counts = {engine, during:0, settled:0};
    let browser;
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true, ...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      for (const [method,name] of [['metamask','MetaMask'],['unisat','UniSat'],['walletconnect','WalletConnect']]) for (const during of [true,false]) {
        const context = await browser.newContext({viewport:{width:1440,height:1000}});
        let release = () => {};
        try {
          await context.addInitScript(installSigninProviders, {evmAddress,bitcoinAddress});
          await context.addInitScript(observeAccountReads);
          await context.route('**/api/auth/passkeys', async route => {await delay(80); await route.continue();});
          let hold = false, requested, finished;
          const seen = new Promise(resolve => requested = resolve), done = new Promise(resolve => finished = resolve);
          const held = new Promise(resolve => release = resolve);
          const seenKinds = new Set();
          const doneKinds = new Set();
          const holdRoute = async route => {
            const response = await route.fetch();
            const kind = new URL(route.request().url()).pathname.endsWith('/summary') ? 'summary' : 'inventory';
            if (hold && route.request().frame().url().includes('/apps/wallet/')) {
              seenKinds.add(kind); if (seenKinds.size === 2) { hold = false; requested(); }
              await held; await delay(120);
              await route.fulfill({response});
              doneKinds.add(kind); if (doneKinds.size === 2) finished();
            } else {await delay(120); await route.fulfill({response});}
          };
          await context.route('**/api/apps/wallet/wallet/summary', holdRoute);
          await context.route('**/api/apps/wallet/wallet/inventory', holdRoute);
          const page = await context.newPage(); page.setDefaultTimeout(15000);
          const errors = []; page.on('pageerror', error => errors.push(error.message));
          await page.goto(fixture.origin + '/home/');
          await page.waitForFunction(() => window.fixtureReady);
          await page.evaluate(() => {window.showFixtureApps(); document.querySelector('#show-wallet').click();});
          const frame = page.frameLocator('iframe[title=wallet]');
          await frame.getByRole('heading',{name:'Wallets & signers',exact:true}).waitFor();
          const connect = frame.getByRole('region',{name,exact:true}).getByRole('button',{name:'Connect',exact:true});
          await connect.scrollIntoViewIfNeeded();
          const before = await accountReads(frame);
          hold = true;
          await page.evaluate(() => document.querySelector('iframe[title=wallet]').contentWindow.postMessage({type:'home:wallet-signin-changed'}, '*'));
          await requestBarrier(seen);
          const box = await connect.boundingBox();
          await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
          if (during) await page.mouse.down();
          release(); await requestBarrier(done);
          await waitForAccountRead(frame, before, 'wallet');
          if (!during) await page.mouse.down();
          await page.mouse.up();
          if (method === 'walletconnect') {
            await page.locator(`iframe[title=wallet-${method}]`).waitFor({state:'visible'});
            await page.frameLocator(`iframe[title=wallet-${method}]`).getByRole('heading',{name,exact:true}).waitFor();
          } else await page.waitForFunction(target => window.fixtureRefusedConnection === target, `wallet-${method}`);
          counts[during ? 'during' : 'settled']++;
          console.log(`WALLET_CONNECT ${engine} ${method} ${during ? 'held' : 'settled'} PASS`);
          assert.deepEqual(errors, []);
        } finally {await leave(context, release);}
      }
      assert.deepEqual(counts, {engine,during:3,settled:3});
      console.log('WALLET_CONNECT_COUNTS ' + JSON.stringify(counts));
    } finally {await browser?.close(); await fixture.close();}
  });
}

for (const engine of ['chromium', 'webkit']) {
  test(`A press on Connect in Wallet's former page survives a changed inventory (${engine})`, windowTestOptions(engine,90000), async () => {
    const fixture = await signinFixture();
    fixture.state.methods = []; fixture.state.connected = []; fixture.state.passkeyCount = 1;
    let browser;
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true, ...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      const context = await browser.newContext({viewport:{width:1440,height:1000}});
      let release = () => {};
      try {
        await context.addInitScript(installSigninProviders, {evmAddress,bitcoinAddress});
        await context.addInitScript(observeAccountReads);
        await context.route('**/api/auth/passkeys', async route => {await delay(80); await route.continue();});
        let hold = false, requested, finished;
        const seen = new Promise(resolve => requested = resolve), done = new Promise(resolve => finished = resolve);
        const held = new Promise(resolve => release = resolve);
        const seenKinds = new Set();
        const doneKinds = new Set();
        const holdRoute = async route => {
          const kind = new URL(route.request().url()).pathname.endsWith('/summary') ? 'summary' : 'inventory';
          if (hold && route.request().frame().url().includes('/apps/wallet/')) {
            seenKinds.add(kind); if (seenKinds.size === 2) { hold = false; requested(); }
            await held; await delay(120);
            const response = await route.fetch();
            await route.fulfill({response});
            doneKinds.add(kind); if (doneKinds.size === 2) finished();
          } else {
            await delay(120);
            await route.fulfill({response: await route.fetch()});
          }
        };
        await context.route('**/api/apps/wallet/wallet/summary', holdRoute);
        await context.route('**/api/apps/wallet/wallet/inventory', holdRoute);
        const page = await context.newPage(); page.setDefaultTimeout(15000);
        const errors = []; page.on('pageerror', error => errors.push(error.message));
        await page.goto(fixture.origin + '/home/');
        await page.waitForFunction(() => window.fixtureReady);
        await page.evaluate(() => {window.showFixtureApps(); document.querySelector('#show-wallet').click();});
        const frame = page.frameLocator('iframe[title=wallet]');
        await frame.getByRole('heading',{name:'Wallets & signers',exact:true}).waitFor();
        const connect = frame.getByRole('region',{name:'MetaMask',exact:true}).getByRole('button',{name:'Connect',exact:true});
        await connect.scrollIntoViewIfNeeded();
        const before = await accountReads(frame);
        hold = true;
        await page.evaluate(() => document.querySelector('iframe[title=wallet]').contentWindow.postMessage({type:'home:wallet-signin-changed'}, '*'));
        await requestBarrier(seen);
        const box = await connect.boundingBox();
        await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
        await page.mouse.down();
        fixture.state.methods = [sampleMethod('unisat')];
        release(); await requestBarrier(done);
        await waitForAccountRead(frame, before, 'wallet');
        await frame.getByText('Sign-in managed in System > Accounts',{exact:true}).waitFor();
        await page.mouse.up();
        await page.waitForFunction(() => window.fixtureRefusedConnection === 'wallet-metamask');
        assert.deepEqual(errors, []);
      } finally {await leave(context, release);}
    } finally {await browser?.close(); await fixture.close();}
  });
}

// This fixture captures intents only. The repeated journey above uses the real
// Home chooser, signer and connector views; here we check release edge cases.
for (const engine of ['chromium', 'webkit']) {
  test(`Accounts refresh releases pointer and keyboard controls (${engine})`, windowTestOptions(engine,60000), async () => {
    const owner = {proof_binding_id:'passkey:one',principal_id:'alex',display_name:'Alex',role:'admin',current:true,added_from:'This computer'};
    const method = {proof_binding_id:'wallet:one',connector:'wallet-metamask',address:evmAddress,chain_id:20,sign_in_enabled:true};
    let label = 'This computer';
    const fixture = await startSystemFixtureServer({
      title:'Account press release',
      hostScript:`window.intents=[];addEventListener('message',event=>{if(event.data?.type==='home:wallet-signin-request'||event.data?.type==='elastos.home.passkey-add.request/v1')window.intents.push(event.data);});`,
      onApiRequest:async ({response,url}) => {
        if (url.pathname === '/api/apps/system/summary') {jsonResponse(response,makeSystemSummary(makeAppearanceRecord()));return true;}
        if (url.pathname === '/api/auth/passkeys') {jsonResponse(response,{passkeys:[{...owner,added_from:label}]});return true;}
        if (url.pathname === '/api/apps/wallet/wallet/inventory') {jsonResponse(response,{schema:'elastos.wallet.inventory/v1',principal_id:'alex',entries:[{inventory_id:'wallet:one',accounts:[],sign_in:method}]});return true;}
        return false;
      },
    });
    let browser;
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true,...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      for (const ending of ['inside','outside','pointercancel','lostpointercapture','blur','focusout','Space','Enter','passkeys-failed','methods-failed','Remove from sign-in','Add passkey']) {
        const context = await browser.newContext({viewport:{width:1440,height:1000}});
        let release = () => {};
        try {
          await context.addInitScript(observeAccountReads);
          const page = await context.newPage();page.setDefaultTimeout(15000);
          const errors=[];page.on('pageerror',error=>errors.push(error.message));
          await page.goto(fixture.baseUrl + '/fixture?settings=account');
          const frame = page.frameLocator('#system-frame');
          await frame.locator('[data-wallet-method]').waitFor();
          const name = ['Remove from sign-in','Add passkey'].includes(ending) ? ending : 'Add wallet';
          const control = frame.getByRole('button',{name,exact:true});await control.scrollIntoViewIfNeeded();
          // A press gives System the focus, and then it reads the list. That is done before, so the read below is the only one.
          await frame.locator('body').evaluate(body => {
            body.tabIndex = -1;body.focus();
            window.fixtureSettled = new Promise(resolve => document.addEventListener('elastos-system-accounts-settled', event => {if (event.detail.requestId === 'fixture-quiet') resolve();}));
          });
          await page.evaluate(() => document.querySelector('#system-frame').contentWindow.postMessage({type:'home:wallet-signin-changed',requestId:'fixture-quiet'},'*'));
          await frame.locator('body').evaluate(() => window.fixtureSettled);
          const endpoint = ending === 'passkeys-failed' ? '/api/auth/passkeys' : '/api/apps/wallet/wallet/inventory';
          let requested,finished;
          const seen = new Promise(resolve => requested = resolve), done = new Promise(resolve => finished = resolve);
          const held = new Promise(resolve => release = resolve);
          await context.route('**' + endpoint, async route => {
            const response = await route.fetch();requested();await held;
            await route.fulfill({response,...(ending.endsWith('-failed') ? {status:503,body:'{}'} : {})});finished();
          });
          if (ending === 'methods-failed') await context.route('**/api/auth/wallet-methods',route=>route.fulfill({status:503,contentType:'application/json',body:'{}'}));
          label = 'Refresh ' + ending;
          await page.evaluate(() => document.querySelector('#system-frame').contentWindow.postMessage({type:'home:wallet-signin-changed'},'*'));
          await requestBarrier(seen);
          const before = await accountReads(frame);
          const keyboard = ending === 'Space' || ending === 'Enter' || ending === 'focusout', key = ending === 'Enter' ? 'Enter' : 'Space';
          if (keyboard) {await control.focus();await page.keyboard.down(key);}
          else {
            await control.evaluate(node=>node.addEventListener('pointerdown',event=>node.dataset.fixturePointerId=String(event.pointerId),{once:true}));
            const box = await control.boundingBox();await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await page.mouse.down();
          }
          release();await requestBarrier(done);
          // System has the answer in its hands while the press goes on.
          await waitForAccountRead(frame, before, 'system', ending === 'passkeys-failed' ? 'passkeys' : 'inventory');
          if (keyboard) {
            if (ending === 'focusout') {
              await frame.locator('body').evaluate(body=>{body.tabIndex=-1;body.focus();});
              // Prove focusout drains the wait while Space is still held.
              await frame.getByText(label,{exact:true}).waitFor();
              console.log(`ISOLATED_RELEASE ${engine} ${ending} PASS before keyup`);
            }
            await page.keyboard.up(key);
          }
          else if (ending === 'outside') {await page.mouse.move(2,2);await page.mouse.up();}
          else if (ending === 'blur') {
            await frame.locator('body').evaluate(()=>window.dispatchEvent(new Event('blur')));
            // The list is drawn anew first. Until then the held button is still there and takes the release.
            await frame.getByText(label,{exact:true}).waitFor();
            await page.mouse.up();
          }
          else if (ending === 'pointercancel' || ending === 'lostpointercapture') {
            await control.evaluate((node,type)=>node.dispatchEvent(new PointerEvent(type,{bubbles:true,pointerId:Number(node.dataset.fixturePointerId)})),ending);
            // Prove this handler drains the wait before any real release.
            await frame.getByText(label,{exact:true}).waitFor();
            console.log(`ISOLATED_RELEASE ${engine} ${ending} PASS before pointerup`);
            await page.mouse.move(2,2);await page.mouse.up();
          } else await page.mouse.up();
          const cancelled = ['outside','pointercancel','lostpointercapture','blur','focusout'].includes(ending);
          if (cancelled) {
            // A press that counted would have asked Home before the list is drawn anew.
            await frame.getByText(label,{exact:true}).waitFor();
            assert.equal(await page.evaluate(()=>window.intents.length),0,ending);
          } else {
            await page.waitForFunction(()=>window.intents.length===1);
            const intent = await page.evaluate(()=>window.intents[0]);
            assert.equal(intent.type,name === 'Add passkey' ? 'elastos.home.passkey-add.request/v1' : 'home:wallet-signin-request',ending);
            if (name !== 'Add passkey') assert.equal(intent.action,name === 'Remove from sign-in' ? 'remove' : 'add',ending);
          }
          // The queue must drain on every release path, including cancelled presses.
          if (!ending.endsWith('-failed')) await frame.getByText(label,{exact:true}).waitFor();
          else await frame.getByText(ending === 'passkeys-failed' ? 'Home could not load sign-in methods.' : 'Home could not load your wallets.',{exact:true}).waitFor();
          assert.deepEqual(errors,[]);
        } finally {await leave(context, release);}
      }
      assert.deepEqual(fixture.requestFailures,[]);
    } finally {await browser?.close();await fixture.close();}
  });
}

for (const engine of ['chromium', 'webkit']) {
  test(`Each Add method reaches its connection view after delayed reads (${engine})`, windowTestOptions(engine,60000), async () => {
    const fixture = await signinFixture();fixture.state.methods=[];fixture.state.connected=[];
    let browser;
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true,...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      for (const target of ['system']) for (const [method,name] of [['metamask','MetaMask'],['unisat','UniSat'],['walletconnect','WalletConnect']]) {
        const context = await browser.newContext({viewport:{width:1440,height:1000}});
        try {
          await context.addInitScript(installSigninProviders,{evmAddress,bitcoinAddress});
          await context.route('**/api/auth/passkeys',async route=>{await delay(80);await route.continue();});
          await context.route('**/api/apps/wallet/wallet/inventory',async route=>{await delay(120);await route.continue();});
          const page=await context.newPage();page.setDefaultTimeout(15000);
          const errors=[];page.on('pageerror',error=>errors.push(error.message));
          await page.goto(fixture.origin+'/home/');await page.waitForFunction(()=>window.fixtureReady);await page.evaluate(()=>window.showFixtureApps());
          const frame=page.frameLocator(`iframe[title=${target}]`);
          await frame.getByRole('button',{name:'Add wallet',exact:true}).click();
          const chooser=page.locator('.signin-dialog');
          const choice=chooser.locator('.connection-option').filter({hasText:name});
          await pressSeen(choice);
          if (method === 'walletconnect') await page.locator('.signin-dialog[data-state=pairing]').waitFor();
          else await chooser.getByRole('button',{name:'Sign message',exact:true}).waitFor();
          console.log(`ADD_METHOD ${engine} ${target} ${method} PASS`);assert.deepEqual(errors,[]);
        } finally {await leave(context);}
      }
    } finally {await browser?.close();await fixture.close();}
  });
}

for (const engine of ['chromium', 'webkit']) {
  test(`Add wallet survives its first list render (${engine})`, windowTestOptions(engine,60000), async () => {
    const owner = {proof_binding_id:'passkey:one',principal_id:'alex',display_name:'Alex',role:'admin',current:true,added_from:'This computer'};
    const fixture = await startSystemFixtureServer({
      title:'First account render',
      hostScript:`window.intents=[];addEventListener('message',event=>{if(event.data?.type==='home:wallet-signin-request')window.intents.push(event.data);});`,
      onApiRequest:async ({response,url}) => {
        if (url.pathname === '/api/apps/system/summary') {jsonResponse(response,makeSystemSummary(makeAppearanceRecord()));return true;}
        if (url.pathname === '/api/auth/passkeys') {jsonResponse(response,{passkeys:[owner]});return true;}
        if (url.pathname === '/api/apps/wallet/wallet/inventory') {jsonResponse(response,{schema:'elastos.wallet.inventory/v1',principal_id:'alex',entries:[]});return true;}
        return false;
      },
    });
    let browser, release = () => {};
    try {
      browser = await requireProductSmokePlaywright()[engine].launch({headless:true,...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
      const context = await browser.newContext({viewport:{width:1440,height:1000}});
      await context.addInitScript(observeAccountReads);
      let requested;
      const seen = new Promise(resolve=>requested=resolve), held = new Promise(resolve=>release=resolve);
      await context.route('**/api/auth/passkeys',async route=>{const response=await route.fetch();requested();await held;await route.fulfill({response});});
      const page = await context.newPage();page.setDefaultTimeout(15000);
      const errors=[];page.on('pageerror',error=>errors.push(error.message));
      await page.goto(fixture.baseUrl+'/fixture?settings=account');
      const frame=page.frameLocator('#system-frame'),add=frame.getByRole('button',{name:'Add wallet',exact:true});
      await add.waitFor();await requestBarrier(seen);
      assert.equal(await add.evaluate(node=>Boolean(node.closest('.account-toolbar'))),true,'first press starts in the toolbar');
      const before=await accountReads(frame),box=await add.boundingBox();
      await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await page.mouse.down();
      release();await waitForAccountRead(frame,before);
      const heldInToolbar=await add.evaluate(node=>Boolean(node.closest('.account-toolbar')));
      await page.mouse.up();
      try {await page.waitForFunction(()=>window.intents.length===1);}
      finally {console.log('FIRST_RENDER '+JSON.stringify({engine,heldInToolbar,intents:await page.evaluate(()=>window.intents.length)}));}
      assert.equal(heldInToolbar,true,'first render keeps the pressed toolbar control in place');
      await frame.getByRole('heading',{name:'Wallets for sign-in',exact:true}).waitFor();
      assert.deepEqual(errors,[]);assert.deepEqual(fixture.requestFailures,[]);
      await leave(context);
    } finally {release();await browser?.close();await fixture.close();}
  });
}

test('Add wallet offers WalletConnect only where Home can connect it', async t => {
  const fixture = await signinFixture(); t.after(() => fixture.close());
  fixture.state.methods = []; fixture.state.connected = [];
  const browser = await requireProductSmokePlaywright().chromium.launch({headless:true, ...productSmokeLaunchOptions()}); t.after(() => browser.close());
  const choices = async (summary, methods = []) => {
    fixture.state.methods = methods;
    fixture.state.connected = methods.map(() => ({account_id:'app:phone',connector_id:'wallet-walletconnect',address:sampleMethod('walletconnect').address,chain_namespace:'eip155:20',proof_type:'siwe'}));
    const page = await browser.newPage(); page.setDefaultTimeout(15000);
    await page.addInitScript(value => {window.fixtureHomeSummary = value;}, summary);
    await page.goto(fixture.origin + '/home/'); await page.waitForFunction(() => window.fixtureReady); await page.evaluate(() => window.showFixtureApps());
    await pressSeen(page.frameLocator('iframe[title=system]').getByRole('button', {name:'Add wallet',exact:true}));
    const rows = page.locator('.signin-dialog .connection-options-list .connection-option'); await rows.first().waitFor();
    const names = await rows.evaluateAll(all => all.map(row => row.querySelector('span').firstChild.textContent)); await page.close(); return names;
  };
  const catalog = (...names) => ({capsule_catalog:{capsules:names.map(name => ({name}))}});
  assert.deepEqual(await choices(catalog('wallet','wallet-metamask','wallet-walletconnect')), ['MetaMask','UniSat','WalletConnect']);
  assert.deepEqual(await choices(catalog('wallet','wallet-metamask')), ['MetaMask','UniSat']);
  // Until Home knows its catalog, nothing leads to what it may not have.
  assert.deepEqual(await choices(null), ['MetaMask','UniSat']);
  // A wallet that signs in already stays in the list.
  assert.deepEqual(await choices(catalog('wallet'), [sampleMethod('walletconnect', true)]), ['MetaMask','UniSat','WalletConnect']);
});
