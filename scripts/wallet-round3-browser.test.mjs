import { historicalTestSource } from './lib/historical-test-source.mjs';
import {pointerSeen,pressSeen} from './lib/home-pages-fixture.mjs';
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdir,readFile,writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {signinFixture,installSigninProviders,evmAddress,bitcoinAddress} from './lib/wallet-signin-fixture.mjs';
import {requireProductSmokePlaywright,productSmokeLaunchOptions} from './product-smoke-browser.mjs';
import {fixtureView,states,fixtureArguments} from './wallet-connection-view-fixtures.mjs';
import {windowTestOptions} from './lib/walletconnect-window-resources.mjs';
const pictures=process.env.WALLET_ROUND3_PICTURES;
// System marks Add busy (aria-busy) from the press until its account list is
// redrawn, and renderAccounts moves the button into the wallets list. A click
// before then can land on a button being moved and never reach Home.
const ADD_READY='#account-list .system-signin-wallets #wallet-signin-add:not([aria-busy])';
async function shot(page,name){if(pictures){await mkdir(pictures,{recursive:true});await page.evaluate(async()=>{await document.fonts.ready;await new Promise(requestAnimationFrame);});const bytes=await page.screenshot({path:join(pictures,name+'.png'),animations:'disabled'});await writeFile(join(pictures,name+'.json'),JSON.stringify({head:execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim(),tree:execFileSync('git',['rev-parse','HEAD^{tree}'],{encoding:'utf8'}).trim(),clean:!execFileSync('git',['status','--porcelain'],{encoding:'utf8'}).trim(),viewport:page.viewportSize(),sha256:createHash('sha256').update(bytes).digest('hex')},null,2));}}
for(const width of [1280,390])test(`round3 pointer Choose survives a focus refresh at ${width}`,{timeout:30000},async()=>{
 const f=await signinFixture(),browser=await requireProductSmokePlaywright().chromium.launch({headless:true,...productSmokeLaunchOptions()});
 const context=await browser.newContext({viewport:{width,height:900}});await context.addInitScript(installSigninProviders,{evmAddress,bitcoinAddress,theme:'light'});
 const page=await context.newPage();page.setDefaultTimeout(5000);f.state.methods=[];
 try {
  await page.goto(f.origin+'/home/');await page.waitForFunction(()=>window.fixtureReady);await page.evaluate(()=>window.showFixtureApps());
  const system=page.frameLocator('iframe[title=system]');await system.locator(ADD_READY).waitFor();await system.getByRole('button',{name:'Add wallet',exact:true}).click();
  const choose=page.locator('.signin-dialog .connection-option').filter({hasText:'MetaMask'});await choose.waitFor();await choose.evaluate(node=>window.round3Choose=node);
  await page.bringToFront();await page.evaluate(()=>document.fonts.ready);await pointerSeen(choose);await page.mouse.down();
  await system.locator('body').evaluate(()=>window.dispatchEvent(new Event('focus')));
  assert.equal(await choose.evaluate(node=>node===window.round3Choose),true);await shot(page,`pointer-${width}`);await page.mouse.up();
  await page.getByRole('button',{name:'Sign message',exact:true}).click();await page.getByRole('button',{name:'Approve with passkey',exact:true}).click();
  await system.locator('[data-wallet-method]').filter({hasText:'MetaMask'}).waitFor();assert.equal(f.state.methods.length,1);await shot(page,`added-${width}`);
 }finally{await context.close();await browser.close();await f.close();}
});
import {fixture as extensionFixture} from './lib/wallet-home-question-fixture.mjs';
for(const engine of ['chromium','webkit'])test(`round3 locked UniSat request keeps its consumed action in ${engine}`,windowTestOptions(engine,30000),async()=>{
 const browser=await requireProductSmokePlaywright()[engine].launch({headless:true,...(engine==='chromium'?productSmokeLaunchOptions():{})});
 try{
  const f=await extensionFixture(browser,'unisat',{requests:true});
  try{await f.top.evaluate(()=>testState.requestError={method:'signMessage',message:'Wallet is locked'});await f.press();assert.equal((await f.ended()).unsure,true);assert.equal(await f.top.locator('dialog.home-question').count(),0);assert.equal(await f.top.evaluate(()=>testState.requests[0].status),'approved');assert.equal(await f.top.evaluate(()=>testState.receipts.length),0);}
  finally{await f.close();}
 }finally{await browser.close();}
});
for(const engine of ['chromium','webkit'])for(const width of [1280,390])for(const kind of ['metamask','unisat'])test(`round3 ${kind} refusal names the wallet decision at ${width} in ${engine}`,windowTestOptions(engine,30000),async()=>{
 const browser=await requireProductSmokePlaywright()[engine].launch({headless:true,...(engine==='chromium'?productSmokeLaunchOptions():{})});
 try{
  const f=await extensionFixture(browser,kind,{requests:true,...(process.env.WALLET_ROUND3_BASELINE?{hostSource:historicalTestSource('61ed90494:capsules/home/browser/home-wallet-connector-host.js')}:{})});
  try{await f.top.setViewportSize({width,height:560});
   await f.top.evaluate(()=>testState.mode='decline');
   await f.yes.press('Enter');
   assert.deepEqual(await f.ended(),{says:'Your wallet said no. Nothing was signed.',unsure:false});}
  finally{await f.close();}
 }finally{await browser.close();}
});
for(const width of [1280,390])for(const method of ['requestAccounts','signMessage'])test(`round3 locked first-use UniSat at ${method} offers unlock and a working retry at ${width}`,{timeout:30000},async()=>{
 const browser=await requireProductSmokePlaywright().chromium.launch({headless:true,...productSmokeLaunchOptions()});
 try{
  const f=await extensionFixture(browser,'unisat');
  try{
   await f.top.setViewportSize({width,height:560});await f.top.evaluate(method=>{testState.requestError={method,message:'Wallet is locked'};},method);
   await f.yes.press('Enter');await f.retry();assert.equal(await f.status.textContent(),'Unlock UniSat, then try again.');await shot(f.top,`unisat-locked-${method}-${width}`);
   await f.top.evaluate(()=>testState.requestError=null);await f.yes.press('Enter');assert.deepEqual(await f.ended(),{done:true});assert.equal(await f.top.evaluate(()=>testState.receipts.length),1);
  }finally{await f.close();}
 }finally{await browser.close();}
});

for(const width of [1280,390])for(const status of [403,409])test(`round3 ${status} refusal has one working recovery at ${width}`,{timeout:30000},async()=>{
 const f=await signinFixture(),browser=await requireProductSmokePlaywright().chromium.launch({headless:true,...productSmokeLaunchOptions()});const context=await browser.newContext({viewport:{width,height:900}});await context.addInitScript(installSigninProviders,{evmAddress,bitcoinAddress,theme:'light'});const page=await context.newPage();page.setDefaultTimeout(5000);f.state.methods=[];let refuse=true;
 await page.route('**/api/auth/wallet-methods/complete',route=>refuse?route.fulfill({status,json:{error:'wallet_signin_refused'}}):route.continue());
 try{
  await page.goto(f.origin+'/home/');await page.waitForFunction(()=>window.fixtureReady);await page.evaluate(()=>window.showFixtureApps());const system=page.frameLocator('iframe[title=system]'),wallet=page;
  await system.locator(ADD_READY).waitFor();await system.getByRole('button',{name:'Add wallet',exact:true}).click();await wallet.locator('.signin-dialog[data-state=options]').waitFor();await pressSeen(wallet.locator('.connection-option').filter({hasText:'MetaMask'}));await wallet.getByRole('button',{name:'Sign message',exact:true}).click();await wallet.getByRole('button',{name:'Approve with passkey',exact:true}).click();
  await wallet.locator('.signin-dialog[data-state=error]').waitFor();const text=await wallet.locator('.signin-dialog').innerText();assert.match(text,/Home could not/);assert.doesNotMatch(text,/Check again/);assert(f.state.calls.some(c=>c.path.endsWith('/cancel')));await shot(page,`refusal-${status}-${width}`);
  refuse=false;await wallet.getByRole('button',{name:'Try again',exact:true}).click();await wallet.locator('.signin-dialog[data-state=options]').waitFor();await pressSeen(wallet.locator('.connection-option').filter({hasText:'MetaMask'}));await wallet.getByRole('button',{name:'Sign message',exact:true}).click();await wallet.getByRole('button',{name:'Approve with passkey',exact:true}).click();await system.locator('[data-wallet-method]').filter({hasText:'MetaMask'}).waitFor();assert.equal(f.state.methods.length,1);
 }finally{await context.close();await browser.close();await f.close();}
});

for(const width of [1280,390])test(`round3 a second Add brings the unknown change forward at ${width}`,{timeout:30000},async()=>{
 const f=await signinFixture(),browser=await requireProductSmokePlaywright().chromium.launch({headless:true,...productSmokeLaunchOptions()});const context=await browser.newContext({viewport:{width,height:900}});await context.addInitScript(installSigninProviders,{evmAddress,bitcoinAddress,theme:'light'});const page=await context.newPage();page.setDefaultTimeout(5000);f.state.methods=[];
 await page.route('**/api/auth/wallet-methods/complete',route=>route.abort('failed'));
 try{
  await page.goto(f.origin+'/home/');await page.waitForFunction(()=>window.fixtureReady);await page.evaluate(()=>window.showFixtureApps());const system=page.frameLocator('iframe[title=system]'),wallet=page;
  await system.locator(ADD_READY).waitFor();await system.getByRole('button',{name:'Add wallet',exact:true}).click();await wallet.locator('.signin-dialog[data-state=options]').waitFor();await pressSeen(wallet.locator('.connection-option').filter({hasText:'MetaMask'}));await wallet.getByRole('button',{name:'Sign message',exact:true}).click();await wallet.getByRole('button',{name:'Approve with passkey',exact:true}).click();await wallet.locator('.signin-dialog[data-state=unknown]').waitFor();
  await wallet.locator('.signin-dialog').evaluate(dialog=>dialog.close());await wallet.locator('.signin-dialog').waitFor({state:'hidden'});
  await page.locator('#show-system').evaluate(el=>el.click());await pressSeen(system.getByRole('button',{name:'Add wallet',exact:true}));await wallet.getByRole('button',{name:'Check again',exact:true}).waitFor();assert.equal(await page.locator('.signin-dialog').isVisible(),true);assert.equal(f.state.calls.filter(c=>c.path.endsWith('/wallet-methods/complete')).length,0,'lost transport sends no replacement proof');await shot(page,`unknown-second-add-${width}`);
 }finally{await context.close();await browser.close();await f.close();}
});

for(const width of [1280,390])test(`round3 Wallet shows account access plainly at ${width}`,{timeout:30000},async()=>{
 const f=await signinFixture(),browser=await requireProductSmokePlaywright().chromium.launch({headless:true,...productSmokeLaunchOptions()});const page=await browser.newPage({viewport:{width,height:900}});page.setDefaultTimeout(5000);
 const request={request_id:'account-access',status:'pending',intent:'browser_account_access',capsule_id:'browser',requesting_origin:'https://example.org',review_hash:`0x${'a'.repeat(64)}`,reason:'Share this address with example.org',account_id:'payment:one',address:evmAddress,proof_type:'managed_evm',created_at:Math.floor(Date.now()/1000),expires_at:Math.floor(Date.now()/1000)+600,review:{kind:'account_access',permission:'eth_accounts',origin:'https://example.org',account_id:'payment:one',requested_chain_namespace:'eip155:20',chain_namespaces:['eip155:20'],address:evmAddress,grant_expires_at:Math.floor(Date.now()/1000)+600}};
 await page.route('**/api/apps/wallet/wallet/summary',route=>route.fulfill({json:{wallet_accounts:{accounts:f.state.connected},wallet_approvals:{approval_requests:[request]},approval_methods:{walletconnect:{available:true}}}}));
 try{await page.goto(f.origin+'/apps/wallet/?home_origin='+encodeURIComponent(f.origin)+'#home_token=fixture-wallet');await page.getByRole('heading',{name:'Account access',exact:true}).waitFor();assert.equal(await page.locator('details,summary').count(),0);const copy=await page.locator('.wallet-request-review').innerText();assert.doesNotMatch(copy,/eth_accounts|eip155:|payment:one|Access expires/);assert.match(copy,/Your wallet address/);assert.match(copy,/Elastos Smart Chain/);assert.match(copy,/Access until/);assert.equal(await page.getByRole('button',{name:'Allow',exact:true}).isVisible(),true);await shot(page,`wallet-account-access-${width}`);}
 finally{await browser.close();await f.close();}
});

import {browserFixture} from './lib/wallet-connection-browser-fixture.mjs';
for(const width of [1280,390])for(const [window,stage] of [['metamask','transaction-extension'],['walletconnect','transaction-phone']])test(`round5 payment wait keeps two safety sentences in ${window} at ${width}`,async()=>{
 const f=await browserFixture('chromium',{width,height:900});
 try{
  const args=fixtureArguments(states.find(row=>row.window===window&&row.stage===stage));
  await f.page.evaluate(async args=>{const m=await import('/capsules/_shared/wallet-connection-view.mjs');m.mountConnection(document.querySelector('#mount'),m.reduceConnection(...args));},args);
  const text=(await f.page.locator('.connection-status,.connection-notice').allTextContents()).join(' ');
  assert((text.match(/[.!?](?:\s|$)/g)||[]).length<=2);assert.match(text,/transaction/);assert.match(text,/stop waiting/);
  await shot(f.page,`payment-wait-${window}-${width}`);
  args[0].stage='transaction-cancelled';await f.page.evaluate(async args=>{const m=await import('/capsules/_shared/wallet-connection-view.mjs');m.mountConnection(document.querySelector('#mount'),m.reduceConnection(...args));},args);
  const stopped=(await f.page.locator('.connection-status,.connection-notice').allTextContents()).join(' ');assert((stopped.match(/[.!?](?:\s|$)/g)||[]).length<=2);await f.page.getByRole('button',{name:'Open Wallet',exact:true}).waitFor();await shot(f.page,`payment-stopped-${window}-${width}`);
 }finally{await f.close();}
});

for(const width of [1280,390])test(`round5 stopped connection screens keep two sentences at ${width}`,async()=>{
 const f=await browserFixture('chromium',{width,height:900});
 try{for(const [window,stage] of [['metamask','extension-cancelled'],['metamask','link-cancelled'],['unisat','extension-cancelled'],['unisat','link-cancelled'],['walletconnect','link-cancelled'],['walletconnect','add-link-cancelled']]){
  const args=fixtureArguments(states.find(row=>row.window===window&&row.stage===stage));
  await f.page.evaluate(async args=>{const m=await import('/capsules/_shared/wallet-connection-view.mjs');m.mountConnection(document.querySelector('#mount'),m.reduceConnection(...args));},args);
  const text=(await f.page.locator('.connection-status,.connection-notice').allTextContents()).join(' ');assert((text.match(/[.!?](?:\s|$)/g)||[]).length<=2);assert(await f.page.locator('button').count());await shot(f.page,`stopped-${window}-${stage}-${width}`);
 }}finally{await f.close();}
});
