import {windowTestOptions} from './lib/walletconnect-window-resources.mjs';
import test from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {requireProductSmokePlaywright} from './product-smoke-browser.mjs';
import {fixture} from './lib/wallet-extension-window-fixture.mjs';
const playwright=requireProductSmokePlaywright();
const recordings=JSON.parse(await readFile(new URL('./fixtures/wallet-extension-replay.json',import.meta.url),'utf8'));
const recordedReject=recordings.cases.find(c=>c.id==='MM-7-known-reject').snapshots.find(s=>s.call?.error).call.error;
assert.equal(recordedReject.code,4001);assert.equal(recordedReject.constructor,'Object');
const skip=engine=>windowTestOptions(engine).skip;
for(const engine of ['chromium','webkit']) {
  test(`${engine} MetaMask: cancelling the RPC choice closes the request before send`,{skip:skip(engine)},async t=>{
    const browser = await playwright[engine].launch({headless:true});
    t.after(() => browser.close());
    const f = await fixture(browser, 'metamask', {saved:true, requests:'transaction'});
    try {
      await f.state('transaction-waiting');
      await f.top.evaluate(() => {
        testState.chain = '0x14';
        const send = runtimeFetch;
        window.runtimeFetch = async (url, init) => {
          if (url.endsWith('/bridge')) {
            testState.control = JSON.parse(init.body).action;
            return {};
          }
          const result = await send(url, init);
          if (url.endsWith('/handoff')) {
            delete result.handoff.transaction;
            Object.assign(result.handoff, {chain_id:'0x14', generation:'ab'.repeat(32), bridge_host:'127.0.0.1:61180'});
          }
          return result;
        };
      });
      await f.action('send-request').click();
      const dialog = f.top.getByRole('dialog');
      assert.match(await dialog.innerText({timeout:3000}), /127\.0\.0\.1:61180/);
      const reads = await f.frame.evaluate(() => window.__windowReadsFinished);
      await dialog.getByRole('button', {name:'Cancel'}).click();
      await f.state('transaction-cancelled-before-send');
      await f.frame.waitForFunction(count => window.__windowReadsFinished > count, reads);
      await f.top.clock.runFor(1100);
      const text = await f.frame.locator('body').innerText();
      assert.match(text, /Transaction cancelled before sending/);
      assert.match(text, /Request a new review/);
      assert.doesNotMatch(text, /may have been sent|may still be in progress/);
      assert.equal(await f.top.evaluate(() => testState.control), 'cancel');
      assert.equal(await f.top.evaluate(() => testState.calls.some(c => c.method === 'eth_sendTransaction')), false);
      assert.equal(await f.action('send-request').count(), 0);
      assert.equal(await f.action('close-window').count(), 1);
      await f.top.evaluate(() => {
        testState.requests = [{...testState.requests[0], request_id:'approval-2', status:'pending'}];
      });
      await f.frame.evaluate(() => dispatchEvent(new Event('focus')));
      await f.state('transaction-waiting');
      assert.equal(await f.frame.locator('main').getAttribute('data-request-id'), 'approval-2');
    } finally { await f.close(); }
  });
  test(`${engine} MetaMask: recorded plain-object switch rejection is declined before broadcast`,{skip:skip(engine)},async()=>{
    const browser=await playwright[engine].launch({headless:true});try{const f=await fixture(browser,'metamask',{saved:true,requests:'transaction'});try{
      await f.state('transaction-waiting');await f.top.evaluate(rejection=>{testState.added=true;testState.refuseSwitch='reject';testState.switchRejection=rejection;},{code:recordedReject.code,message:recordedReject.message});
      await f.action('send-request').click();await f.state('transaction-declined');
      assert.match(await f.frame.locator('body').innerText(),/did not approve this transaction/);
      assert.equal(await f.top.evaluate(()=>testState.calls.filter(c=>c.method==='eth_sendTransaction').length),0);
      assert.equal(await f.top.evaluate(()=>testState.requests[0].status),'rejected');
      assert.equal(await f.top.evaluate(()=>testState.declines[0].declined),true);
      assert.equal(await f.top.evaluate(()=>testState.declines.length),1);
      assert.equal(await f.action('send-request').count(),0);await f.assertShared();
    }finally{await f.close();}}finally{await browser.close();}
  });
  test(`${engine} MetaMask: post-broadcast completion failure keeps payment uncertainty`,{skip:skip(engine)},async()=>{
    const browser=await playwright[engine].launch({headless:true});try{const f=await fixture(browser,'metamask',{saved:true,requests:'transaction'});try{
      await f.state('transaction-waiting');await f.top.evaluate(()=>{const send=runtimeFetch;window.runtimeFetch=(url,init)=>url.endsWith('/complete')?Promise.reject(Error('fixture recording failed')):send(url,init);});
      await f.action('send-request').click();await f.state('transaction-wallet-error');
      assert.equal(await f.top.evaluate(()=>testState.calls.filter(c=>c.method==='eth_sendTransaction').length),1);
      assert.equal(await f.top.evaluate(()=>testState.receipts.length),0);
      assert.match(await f.frame.locator('body').innerText(),/transaction may have been sent/);
      assert.equal(await f.action('send-request').count(),0);await f.assertShared();
    }finally{await f.close();}}finally{await browser.close();}
  });
  for(const kind of ['metamask','unisat'])test(`${engine} ${kind}: refusal isolates the app name and does not rewrite its live region`,{skip:skip(engine)},async()=>{
    const browser=await playwright[engine].launch({headless:true});try{const f=await fixture(browser,kind,{saved:true,requests:true});try{
      await f.state('request-waiting');const app='Owner \u202Eapp';
      await f.top.evaluate(({app,kind})=>{Object.assign(testState.requests[0],{capsule_id:'fixture-app',requesting_app_name:app,requesting_origin:null});testState.accountDuringHandoff=kind==='metamask'?'0x'+'2'.repeat(40):'bc1q'+'b'.repeat(38);},{app,kind});
      await f.frame.evaluate(()=>dispatchEvent(new Event('focus')));
      await f.frame.waitForFunction(app=>document.querySelector('.connection-app')?.textContent===app,app);
      await f.action('send-request').click();await f.state('request-consumed');
      const value=f.frame.locator('.connection-notice bdi').last();assert.equal(await value.textContent(),app);assert.equal(await value.getAttribute('dir'),'auto');
      assert.equal(await value.evaluate(e=>getComputedStyle(e).unicodeBidi),'isolate');
      await f.frame.evaluate(()=>{window.copyNode=document.querySelector('.connection-status');window.copyMutations=0;new MutationObserver(records=>copyMutations+=records.length).observe(document.querySelector('.connection-status'),{childList:true,subtree:true,characterData:true});});
      await f.top.clock.runFor(2100);assert.equal(await f.frame.evaluate(()=>copyMutations),0);assert.equal(await f.frame.evaluate(()=>copyNode===document.querySelector('.connection-status')),true);
    }finally{await f.close();}}finally{await browser.close();}
  });
}

for(const engine of ['chromium','webkit'])test(`${engine} UniSat: unconfirmed link network never claims a test network`,{skip:skip(engine)},async()=>{
  const browser=await playwright[engine].launch({headless:true});try{const f=await fixture(browser,'unisat');try{
    await f.state('ready');await f.top.evaluate(()=>testState.network='unknown');await f.action('connect').click();await f.state('network-changed');
    const text=await f.frame.locator('body').innerText();assert.match(text,/Bitcoin mainnet/);assert.doesNotMatch(text,/using a Bitcoin test network/);
    await f.top.evaluate(()=>testState.network='livenet');await f.action('connect').click();await f.state('linked');assert.equal(await f.top.evaluate(()=>testState.receipts.length),1);
  }finally{await f.close();}}finally{await browser.close();}
});
