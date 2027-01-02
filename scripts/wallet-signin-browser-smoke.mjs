#!/usr/bin/env node
import assert from 'node:assert/strict';
import {mkdir,writeFile,readFile} from 'node:fs/promises';
import {join,basename} from 'node:path';
import {createHash,randomUUID} from 'node:crypto';
import {execFileSync} from 'node:child_process';
import {requireProductSmokePlaywright} from './product-smoke-browser.mjs';
import {signinFixture,installSigninProviders,sampleMethod,evmAddress,bitcoinAddress,walletconnectAddress} from './lib/wallet-signin-fixture.mjs';
import {afterBrowserSignal} from './lib/browser-smoke-ready.mjs';
const output=process.env.SIGNIN_SCREENSHOT_DIR;
if(!output)throw new Error('Set SIGNIN_SCREENSHOT_DIR to the screens evidence directory.');
await mkdir(output,{recursive:true});
const playwright=requireProductSmokePlaywright(),pictures=[],checks=[],browserVersions={};let passed=false;
const widths=process.env.SIGNIN_WIDTH?[Number(process.env.SIGNIN_WIDTH)]:[1280,390];
const themes=process.env.SIGNIN_THEME?[process.env.SIGNIN_THEME]:['light','dark'];
// List readiness and chooser activity are separate signals.
const ADD_IN_LIST='#account-list .system-signin-wallets #wallet-signin-add';
const ADD_READY=ADD_IN_LIST+':not([aria-busy])';
const ADD_BUSY=ADD_IN_LIST+'[aria-busy="true"]';
const ACCOUNTS_SETTLED='elastos-system-accounts-settled';
const ACCOUNT_TIMEOUT=15_000;
async function exercise(engine,width,theme) {
  const fixture=await signinFixture(),browser=await playwright[engine].launch({headless:true});fixture.state.theme=theme;
  browserVersions[engine]=browser.version();
  const context=await browser.newContext({viewport:{width,height:width===390?844:900},locale:'en-US',timezoneId:'America/Panama',reducedMotion:'reduce',colorScheme:theme});
  await context.addInitScript(installSigninProviders,{evmAddress,bitcoinAddress,theme});
  await context.addInitScript(()=>addEventListener('message',event=>{if(event.source===top&&event.data?.type==='home:wallet-connector-effect-result'&&typeof event.data.error==='string')window.fixtureConnectorError=event.data.error;}));
  // Keep only message metadata; wallet payloads and Home tokens stay private.
  await context.addInitScript(()=>{
    window.fixtureSigninIpc=[];
    addEventListener('message',({data})=>{
      if(!['home:wallet-signin-request','home:wallet-signin-result'].includes(data?.type))return;
      const {type,action,requestId}=data,status=data.result?.status??data.status;
      window.fixtureSigninIpc.push({type,action,status,requestId});
      if(window.fixtureSigninIpc.length>20)window.fixtureSigninIpc.shift();
    });
  });
  const page=await context.newPage(),errors=[],outside=[],lostReplies=new Set(),systemRequests=[],requestRows=new WeakMap();let holdUnknownRead=true;
  page.on('request',request=>{
    if(!request.frame()?.url().includes('/apps/system/'))return;
    const row={method:request.method(),path:new URL(request.url()).pathname,state:'pending'};
    requestRows.set(request,row);systemRequests.push(row);
    if(systemRequests.length>20)systemRequests.shift();
  });
  page.on('requestfinished',async request=>{
    const row=requestRows.get(request);if(!row)return;
    const response=await request.response().catch(()=>null);row.state=response?.status()??'finished';
  });
  page.on('requestfailed',request=>{
    const row=requestRows.get(request);if(row)row.state=request.failure()?.errorText??'failed';
  });
  page.on('pageerror',error=>errors.push(error.message));
  await context.route('**/*',async route=>{
    const url=new URL(route.request().url());if(url.origin!==fixture.origin){outside.push(url.origin);return route.abort();}
    if(fixture.state.scenario==='unknown'&&url.pathname==='/api/auth/wallet-methods'&&lostReplies.size&&holdUnknownRead)return route.abort('failed');
    if(fixture.state.scenario==='unknown'&&url.pathname.endsWith('/complete')&&url.pathname.includes('/auth/wallet')) {
      const id=route.request().postDataJSON().ceremony_id;if(!lostReplies.has(id)){lostReplies.add(id);await route.fetch();return route.abort('failed');}
    }
    return route.continue();
  });
  const state=stage=>page.locator(`.signin-dialog[data-state="${stage}"]`).waitFor({timeout:15000});
  const dialog=()=>page.locator('.signin-dialog');
  const cancel=async()=>{await dialog().getByRole('button',{name:'Cancel',exact:true}).click();if(await dialog().count()&&await dialog().getAttribute('data-state')==='options')await dialog().getByRole('button',{name:'Cancel',exact:true}).click();await dialog().waitFor({state:'detached'});};
  async function home() {await page.goto(fixture.origin+'/home/',{waitUntil:'domcontentloaded'});await page.waitForFunction(()=>window.fixtureReady);}
  async function capture(name) {
    const walletFrames=['20-wallet-connections'];
    const target=walletFrames.includes(name)?'wallet':name==='17-existing-phone-session'?'wallet-walletconnect':['11-signs-in','12-remove-wallet','25-wallet-removed'].includes(name)?'system':null;
    if(target)await page.locator('iframe[title="'+target+'"]').waitFor({state:'visible',timeout:5000});
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    const file=`${engine}-${width}-${theme}-${name}.png`;
    await page.waitForFunction(()=>[...document.querySelectorAll('.signin-dialog img')].every(img=>img.complete&&img.naturalWidth>0),null,{timeout:5000});
    await page.screenshot({path:join(output,file),fullPage:true,animations:'disabled'});
    const overflow=await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth);
    assert.equal(overflow,false,`horizontal overflow at ${name}`);
    pictures.push({engine,width,theme,state:name,file,sha256:createHash('sha256').update(await readFile(join(output,file))).digest('hex')});
  }
  const release=()=>page.evaluate(()=>{const jobs=window.walletFixture.pending.splice(0);for(const job of jobs)job.resolve(job.result);});
  const option=kind=>dialog().locator('.connection-option').filter({hasText:kind});
  async function startSignin(kind) {await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('options');await option(kind).click();}
  const systemFrame=page.locator('iframe[title=system]');
  const system=systemFrame.contentFrame();
  async function apps() {
    await page.evaluate(()=>window.showFixtureApps());
    // This frame is new. Its first Add control proves System installed its handlers.
    await system.locator(ADD_READY).waitFor({timeout:ACCOUNT_TIMEOUT});
    await refreshSystem();
  }
  const afterSystemRefresh=async(act,selector=ADD_IN_LIST)=>{
    const refresh=()=>{
      const requestId=randomUUID();
      return afterBrowserSignal(system,ACCOUNTS_SETTLED,selector,()=>act(requestId),{requestId,timeout:ACCOUNT_TIMEOUT});
    };
    const prior=new Set(systemRequests);
    try {await refresh();}
    catch(error) {
      // WebKit can drop the passkey read as the phone frame closes. System
      // then settles on "Try again". Repeat only that read-only refresh once.
      const dropped=systemRequests.some(row=>!prior.has(row)&&row.method==='GET'&&row.path==='/api/auth/passkeys'
        &&row.state==='WebKit encountered an internal error');
      if(error.message!==`Timed out waiting for ${ACCOUNTS_SETTLED}`||!dropped||
        !await system.getByText('Home could not load sign-in methods.',{exact:true}).isVisible())throw error;
      await refresh();
    }
  };
  const showSystem=selector=>afterSystemRefresh(requestId=>
    page.locator('#show-system').evaluate((el,id)=>{
      el.dataset.refreshRequest=id;
      try {el.click();} finally {delete el.dataset.refreshRequest;}
    },requestId),selector);
  const refreshSystem=()=>afterSystemRefresh(requestId=>
    systemFrame.evaluate((f,requestId)=>f.contentWindow.postMessage({type:'home:wallet-signin-changed',requestId},'*'),requestId));
  try {
    await home();await capture('01-sign-in');
    assert.equal(await page.getByRole('button',{name:'Sign in',exact:true}).count(),1);
    assert.equal(await page.getByRole('button',{name:'Sign in with wallet',exact:true}).count(),0);
    await page.locator('#home-unlock-person .home-unlock-passkey-label').click();await state('options');assert.equal(await dialog().locator('.connection-option').count(),4);await option('Passkey').click();await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    assert.equal(fixture.state.calls.filter(c=>c.path==='/api/auth/passkey/authenticate/complete').length,1,'fresh browser offers its configured WalletConnect and passkey');
    await home();await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('options');await capture('02-sign-in-options');
    assert.equal(await dialog().locator('.connection-option').count(),4);
    assert.doesNotMatch(await dialog().innerText(),/0x|bc1|Smart Chain|Bitcoin|Base/);
    assert.equal(await option('Passkey').locator('[aria-hidden=true]').count(),1);
    await dialog().getByLabel('Remember my choice').check();
    fixture.state.longSigningMessage=true;
    await page.evaluate(()=>{window.walletFixture.mode='pending';window.walletFixture.signaturePending=true;});await option('MetaMask').click();await state('connecting');
    assert.equal(await dialog().getByText('Waiting for MetaMask…',{exact:true}).count(),1,'connection handoff names the selected wallet before it returns an account');
    await capture('02b-extension-connection');await page.evaluate(()=>window.walletFixture.mode='normal');await release();await state('signing');await capture('03-extension-signature');
    assert.equal(await dialog().getByText('Waiting for MetaMask…',{exact:true}).count(),1);
    assert.equal(await dialog().locator('details,summary').count(),0);
    assert.equal(await option('Waiting for MetaMask…').count(),1,'selected row stays in the Sign in sheet');
    await release();await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    await home();await page.evaluate(()=>window.walletFixture.signaturePending=true);
    await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('signing');
    assert.equal(await option('Waiting for MetaMask…').count(),1,'remembered wallet keeps its waiting row');
    await dialog().getByRole('button',{name:'Cancel',exact:true}).click();await state('options');await capture('04-cancelled-options');
    assert.equal(await page.getByRole('button',{name:'Other options',exact:true}).count(),0);
    await dialog().getByLabel('Remember my choice').uncheck();await cancel();
    await home();await page.evaluate(()=>window.walletFixture.signaturePending=true);await startSignin('UniSat');await state('signing');assert.equal(await dialog().getByText('Waiting for UniSat…',{exact:true}).count(),1);await release();await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    await page.goto(fixture.origin+'/home/?no-passkeys',{waitUntil:'domcontentloaded'});await page.waitForFunction(()=>window.fixtureReady);
    await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('options');assert(await option('Passkey').isDisabled());await option('MetaMask').click();await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    checks.push(`${engine}/${width}/${theme}: single Sign in, passkey fallback, enabled wallet list, extension and UniSat signing, remember, Cancel to choices and wallets without browser passkey support`);

    await home();const before=fixture.state.calls.filter(c=>c.path==='/api/auth/wallet/signin/begin').length;
    await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('options');
    assert.equal(await option('WalletConnect').locator('.connection-note').textContent(),"Connects through a relay that can see the address this computer connects from.");
    await capture('05-phone-relay-notice');assert.equal(fixture.state.calls.filter(c=>c.path==='/api/auth/wallet/signin/begin').length,before);
    await option('WalletConnect').click();await state('pairing');
    assert.equal(await dialog().getByRole('heading',{name:'Sign in',exact:true}).count(),1);
    const destination=dialog().getByText(fixture.origin,{exact:true});assert.equal(await destination.count(),1);
    const codeBox=await dialog().locator('.connection-qr').boundingBox(),destinationBox=await destination.boundingBox();
    assert(destinationBox.y+destinationBox.height<=codeBox.y,'Home destination stays above the QR code');
    assert.equal(await dialog().getByText('Scan with your wallet, or paste the copied link into your wallet.',{exact:true}).count(),1);
    for(const control of await dialog().getByRole('button').all())assert.ok((await control.boundingBox()).height>=44,'QR footer controls retain their 44px target height');
    await capture('06-shared-qr');
    await dialog().getByRole('button',{name:'Copy link',exact:true}).click();await dialog().getByRole('button',{name:'Copied',exact:true}).waitFor();
    assert.equal(await page.locator('iframe[title="WalletConnect"]').count(),0);fixture.phone('fixture-sign-pending');fixture.phone('fixture-pair');
    await state('signing');assert.equal(await dialog().getByText('Waiting for WalletConnect…',{exact:true}).count(),1);await capture('07-phone-signature');
    fixture.phone('fixture-release-signature');
    await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    assert(fixture.state.calls.filter(c=>c.path==='/api/fixture-sdk'&&c.body.method==='personal_sign').length>0);
    checks.push(`${engine}/${width}/${theme}: signed-out WalletConnect uses the shared QR, explicit relay consent, personal_sign and temporary transport`);

    await page.goto(fixture.origin+'/home/?desktop-app',{waitUntil:'domcontentloaded'});await page.waitForFunction(()=>window.fixtureReady);await page.evaluate(()=>{localStorage.removeItem('elastos.signin.choice.v1');});
    await page.getByRole('button',{name:'Sign in',exact:true}).click();await state('options');
    assert.equal(await dialog().locator('.connection-option').count(),2,'desktop without local hints offers Passkey and configured WalletConnect');
    assert.equal(await option('MetaMask').count(),0);assert.equal(await option('UniSat').count(),0);await capture('21-desktop-options');
    fixture.state.rejectSignature=true;await option('WalletConnect').click();await state('pairing');
    fixture.phone('fixture-pair');await state('error');await capture('22-walletconnect-retry');
    fixture.state.rejectSignature=false;await dialog().getByRole('button',{name:'Try again',exact:true}).click();await state('pairing');fixture.phone('fixture-pair');await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    checks.push(`${engine}/${width}/${theme}: fresh desktop hides extension wallets and signs in through configured WalletConnect without browser-local hints; a refused signature retries through consent`);

    fixture.state.methods=[];fixture.state.signed=true;await home();await page.getByRole('button',{name:'Sign in',exact:true}).click();await page.waitForFunction(()=>window.openedPrincipal==='principal:alex');
    await apps();
    const wallet=page,chooser=page.locator('.signin-dialog');
    const choose=kind=>chooser.locator('.connection-option').filter({hasText:kind});
    const addState=stage=>wallet.locator('.signin-dialog[data-state='+stage+']').waitFor();
    const signAdd=()=>chooser.getByRole('button',{name:'Sign message',exact:true}).click();
    const approveAdd=()=>chooser.getByRole('button',{name:'Approve with passkey',exact:true}).click();
    const addDone=()=>wallet.locator('.signin-dialog[data-state]').waitFor({state:'detached'});
    const startAdd=async()=>{await showSystem();await system.locator(ADD_READY).click({timeout:5000});await addState('options');};
    const cancelAdd=async()=>{
      await wallet.getByRole('button',{name:'Cancel',exact:true}).click();
      await addDone();
      await systemFrame.waitFor({state:'visible'});
      // Home closes the dialog before System finishes the cancellation refresh.
      await system.locator(ADD_BUSY).waitFor({state:'detached',timeout:ACCOUNT_TIMEOUT});
    };
    await startAdd();await capture('08-wallet-chooser');
    assert.equal(await chooser.locator('.connection-option').count(),3);assert.equal(await dialog().count(),1);
    assert.doesNotMatch(await chooser.innerText(),/New wallet|Connect another|Built-in/);
    // The Inbox and connector handoffs close the modal without ending Add.
    await chooser.evaluate(dialog=>dialog.close());
    await chooser.waitFor({state:'hidden'});
    await showSystem(ADD_BUSY);
    const busyAdd=system.locator(ADD_BUSY);
    assert.equal(await busyAdd.isEnabled(),true);
    await busyAdd.click({timeout:5000});
    await addState('options');
    assert.equal(await chooser.count(),1,'the open chooser keeps Add busy');
    assert.equal(await chooser.evaluate(dialog=>dialog.querySelector('button')===document.activeElement),true,
      'the second Add refocuses the open chooser');
    await cancelAdd();
    await startAdd();await page.evaluate(()=>{window.walletFixture.signaturePending=true;window.walletFixture.passkeyMode='pending';});
    const callsBefore=await page.evaluate(()=>window.walletFixture.calls.length);
    await choose('MetaMask').click();await signAdd();await addState('signing');assert.equal(await page.locator('iframe[title=wallet-metamask]').count(),0);assert.equal(await dialog().count(),1);await capture('09-add-signature');
    await release();await approveAdd();await page.waitForFunction(()=>window.walletFixture.calls.some(c=>c.method==='passkey'));assert.equal(await dialog().count(),1);await capture('10-one-passkey');await release();await addDone();
    await system.locator('[data-wallet-method]').getByRole('button',{name:'Remove from sign-in',exact:true}).waitFor();await capture('11-signs-in');
    const counts=await page.evaluate(start=>window.walletFixture.calls.slice(start).map(c=>c.method),callsBefore);
    assert.equal(counts.filter(m=>m==='personal_sign').length,1);assert.equal(counts.filter(m=>m==='passkey').length,1);assert.equal(fixture.state.methods[0].sign_in_enabled,true);
    await page.evaluate(()=>{window.walletFixture.signaturePending=false;window.walletFixture.passkeyMode='normal';});
    await startAdd();assert(await choose('MetaMask').isDisabled());await capture('11b-already-signs-in');await cancelAdd();
    await page.evaluate(()=>window.walletFixture.passkeyMode='pending');
    await system.locator('[data-wallet-method]').getByRole('button',{name:'Remove from sign-in',exact:true}).click();await state('passkey');await capture('12-remove-wallet');
    await release();await dialog().waitFor({state:'detached'});await system.locator('[data-wallet-method]').waitFor({state:'detached'});assert.equal(fixture.state.methods.length,0);await capture('25-wallet-removed');
    await page.evaluate(()=>window.walletFixture.passkeyMode='normal');
    checks.push(`${engine}/${width}/${theme}: Home chooser over Accounts, cancel, second Add, one signature and one passkey, used wallet disabled, Remove`);

    for(const frame of await page.locator('iframe[title=wallet-metamask]').all())await frame.evaluate(f=>f.remove());
    fixture.state.methods=[];fixture.state.connected=[];await refreshSystem();await startAdd();await capture('13-connect-wallet');
    await page.evaluate(()=>window.walletFixture.passkeyMode='pending');
    await choose('MetaMask').click();await signAdd();
    assert.equal(await page.locator('iframe[title=wallet-metamask]').count(),0);
    await approveAdd();await addState('passkey');assert.equal(await dialog().count(),1);await page.locator('#show-wallet').evaluate(el=>el.click());await capture('14-connected-passkey');
    await release();await addDone();await page.evaluate(()=>window.walletFixture.passkeyMode='normal');assert.equal(fixture.state.methods[0].sign_in_enabled,true);assert.equal(fixture.state.connected.length,0);
    checks.push(`${engine}/${width}/${theme}: new wallet uses one Add signature and a passkey, with zero Wallet payment records`);

    fixture.state.methods=[];fixture.state.connected=[{account_id:'phone',connector_id:'wallet-walletconnect',address:walletconnectAddress,chain_namespace:'eip155:20',proof_type:'siwe'}];await refreshSystem();await system.locator('[data-wallet-method]').waitFor({state:'detached'});
    await startAdd();
    const signRequests=()=>fixture.state.calls.filter(c=>c.path==='/api/fixture-sdk'&&c.body.method==='personal_sign').length,sdkBefore=signRequests();
    // The window says "Continue in ..." a moment before it asks the phone. What stops earlier than that stops nothing.
    const phoneAsked=async times=>{for(const end=Date.now()+30000;signRequests()-sdkBefore<times;await page.waitForTimeout(20))assert(Date.now()<end,'the phone was asked for a signature');};
    fixture.state.holdSignature=true;await choose('WalletConnect').click();await signAdd();
    const phone=page.frameLocator('iframe[title=wallet-walletconnect]');await phone.locator('.connection-status').filter({hasText:/Continue in .*\./}).waitFor();await capture('17-existing-phone-session');await phoneAsked(1);
    await page.locator('iframe[title=wallet-walletconnect]').evaluate(f=>f.contentWindow.postMessage({type:'home:wallet-signin-effect',homeToken:'fixture-wallet-walletconnect',requestId:'fixture-stop',operation:'stop'},'*'));
    await addState('error');await capture('17b-phone-stopped');await cancelAdd();assert.equal(fixture.state.methods.length,0);
    await page.locator('iframe[title=wallet-walletconnect]').waitFor({state:'detached'});
    await showSystem();
    await startAdd();await choose('WalletConnect').click();await signAdd();
    await phoneAsked(2);
    await phone.getByRole('button',{name:'Stop waiting',exact:true}).click();await addState('error');await cancelAdd();assert.equal(fixture.state.methods.length,0);
    await page.locator('iframe[title=wallet-walletconnect]').waitFor({state:'detached'});fixture.state.holdSignature=false;
    await startAdd();await choose('WalletConnect').click();await signAdd();await approveAdd();await addDone();
    await system.locator('[data-wallet-method]').getByRole('button',{name:'Remove from sign-in',exact:true}).waitFor();assert.equal(fixture.state.methods[0].sign_in_enabled,true);
    assert.equal(signRequests()-sdkBefore,3);
    assert.equal(await page.locator('iframe[title="WalletConnect"]').count(),0);await page.locator('iframe[title=wallet-walletconnect]').waitFor({state:'detached'});
    // One phone wallet that signs in does not keep the next one out: it shows its code.
    await startAdd();assert.equal(await choose('WalletConnect').isDisabled(),false);await choose('WalletConnect').click();await addState('pairing');assert.equal(await page.locator('iframe[title="WalletConnect"]').count(),0);
    assert.equal(await page.locator('iframe[title=wallet-walletconnect]').count(),0);await cancelAdd();
    // Wallet still lists an older phone wallet for payments. The person holds another one.
    fixture.state.methods=[];fixture.state.connected=[{account_id:'older',connector_id:'wallet-walletconnect',address:`0x${'12'.repeat(20)}`,chain_namespace:'eip155:8453',proof_type:'siwe'}];await refreshSystem();
    await startAdd();await choose('WalletConnect').click();await signAdd();await approveAdd();await addDone();
    assert.equal(fixture.state.methods[0].address.toLowerCase(),walletconnectAddress.toLowerCase());await page.locator('iframe[title=wallet-walletconnect]').waitFor({state:'detached'});
    checks.push(`${engine}/${width}/${theme}: connected phone uses connector; Home stop and Stop waiting preserve payment connection; new attempt succeeds`);

    fixture.state.methods=[];fixture.state.connected=[{account_id:'retry',connector_id:'wallet-metamask',address:evmAddress,chain_namespace:'eip155:20',proof_type:'siwe'}];await refreshSystem();await system.locator('[data-wallet-method]').waitFor({state:'detached'});
    fixture.state.scenario='unknown';await startAdd();await choose('MetaMask').click();await signAdd();await approveAdd();await addState('unknown');await capture('18-check-again');
    const completionCount=fixture.state.calls.filter(c=>c.path==='/api/auth/wallet-methods/complete').length;holdUnknownRead=false;
    await wallet.getByRole('button',{name:'Check again',exact:true}).click();await addDone();assert.equal(fixture.state.calls.filter(c=>c.path==='/api/auth/wallet-methods/complete').length,completionCount);assert.equal(fixture.state.methods[0].sign_in_enabled,true);
    fixture.state.scenario='normal';fixture.state.methods=[];await refreshSystem();await system.locator('[data-wallet-method]').waitFor({state:'detached'});
    fixture.state.longSigningMessage=true;await page.evaluate(()=>window.walletFixture.passkeyMode='cancelled');await startAdd();await choose('MetaMask').click();await signAdd();await approveAdd();await addState('approval');await capture('19-passkey-retry');
    assert.equal(await wallet.locator('details,summary').count(),0);fixture.state.longSigningMessage=false;await cancelAdd();assert.equal(fixture.state.methods.length,0);
    await page.evaluate(()=>window.walletFixture.passkeyMode='normal');
    checks.push(`${engine}/${width}/${theme}: lost completion checks same request; refused passkey offers passkey approval and Cancel in System`);
    await page.locator('#show-wallet').evaluate(el=>el.click());assert.equal(await wallet.locator('#wallet-signin-methods').count(),0);await capture('20-wallet-connections');
    assert.deepEqual(outside,[],'all network stays inside the fixture');assert.deepEqual(errors,[],'browser modules produce no uncaught errors');
    const storage=await page.evaluate(()=>JSON.stringify({...localStorage}));
    assert(!/browser_secret|step_up_token|fixture-signature|fixture-home|symKey|wc:|0x|bc1/.test(storage),'secrets stay out of browser storage');
  } catch(error) {
    try {
      await page.screenshot({path:join(output,`${engine}-${width}-${theme}-failure.png`),fullPage:true}).catch(()=>null);
      const sysFrame=page.frames().find(frame=>frame.url().includes('/apps/system/'));
      const systemIframe=page.locator('iframe[title=system]');
      console.error('System iframe:',{
        hidden:await systemIframe.isHidden().catch(()=>null),
        box:await systemIframe.boundingBox({timeout:1000}).catch(()=>null),
      });
      const add=sysFrame?.locator('#wallet-signin-add');
      console.error('System Add:',{
        ...((await sysFrame?.evaluate(()=>{
          const button=document.querySelector('#wallet-signin-add');
          return {present:!!button,inWallets:!!button?.closest('#account-list .system-signin-wallets'),
            ariaBusy:button?.getAttribute('aria-busy')??null,hidden:button?button.hidden||!button.getClientRects().length||getComputedStyle(button).visibility==='hidden':null,
            disabled:button?.disabled??null,accounts:document.querySelector('#account-list')?.textContent.slice(0,200)??null};
        }).catch(()=>null))??{present:null,inWallets:null,ariaBusy:null,hidden:null,disabled:null,accounts:null}),
        box:(await add?.boundingBox({timeout:1000}).catch(()=>null))??null,
      });
      console.error('Home dialog:',await dialog().evaluateAll(nodes=>({count:nodes.length,open:nodes[0]?.open??null,state:nodes[0]?.dataset.state??null,purpose:nodes[0]?.dataset.purpose??null})).catch(()=>null),
        'wallet-walletconnect iframe count:',await page.locator('iframe[title=wallet-walletconnect]').count().catch(()=>null));
      console.error('System requests:',systemRequests);
      console.error('Sign-in IPC:',await Promise.all(page.frames().map(frame=>frame.evaluate(()=>window.fixtureSigninIpc??[]).catch(()=>null))).catch(()=>null));
      console.error('Connector errors:',await Promise.all(page.frames().map(frame=>frame.evaluate(()=>window.fixtureConnectorError||'').catch(()=>null))).catch(()=>null));
      console.error('Link routes:',fixture.state.calls.filter(c=>c.path.includes('/wallet-connector/')).map(({path,status})=>({path,status})));
      console.error('Screen:',await dialog().evaluateAll(nodes=>nodes[0]?.dataset.state||null).catch(()=>null),'page errors:',errors,'routes:',fixture.state.calls.slice(-12).map(({path,status})=>({path,status})));
    } catch { /* Preserve the original failure if the page closes during diagnostics. */ }
    throw error;
  } finally {await context.close();await browser.close();await fixture.close();}
}
try {for(const engine of(process.env.SIGNIN_ENGINE?[process.env.SIGNIN_ENGINE]:['chromium','webkit']))for(const width of widths)for(const theme of themes)await exercise(engine,width,theme);passed=true;}
finally {
  const sources={};for(const file of ['scripts/lib/wallet-signin-fixture.mjs','scripts/wallet-signin-browser-smoke.mjs','capsules/home/browser/wallet-signin-flow.mjs','capsules/home/browser/wallet-signin-view.mjs','capsules/home/browser/wallet-signin-host.mjs','capsules/home/browser/wallet-signin-signers.mjs','capsules/home/browser/wallet-signin-connector.mjs','capsules/home/browser/wallet-signin-window.mjs','capsules/home/browser/gui/desk/here.js','capsules/home/browser/gui/desk/mount.js','capsules/home/browser/gui/desk/contents.js','capsules/home/browser/settings/style.css','capsules/home/browser/wallet-signin-options.mjs','capsules/home/browser/wallet-signin.css','capsules/home/browser/wallet-signin-connection.css','capsules/home/browser/shell-auth.js','capsules/home/browser/home-shell-host.js','capsules/home/browser/settings/system.js','capsules/wallet-walletconnect/browser/wallet-walletconnect.js','capsules/wallet-walletconnect/browser/walletconnect-client.mjs'])sources[file]=createHash('sha256').update(await readFile(file)).digest('hex');
  await writeFile(join(output,'index.json'),JSON.stringify({status:passed?'PASS':'FAIL',environment:{node:process.version,platform:process.platform,arch:process.arch,browsers:browserVersions},head:execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim(),tree:execFileSync('git',['rev-parse','HEAD^{tree}'],{encoding:'utf8'}).trim(),dirty:execFileSync('git',['status','--short'],{encoding:'utf8'}).trim(),sources,pictures,checks},null,2)+'\n');
  await writeFile(join(output,'index.html'),`<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Wallet sign-in</title><style>body{font:14px/1.5 system-ui;margin:24px;background:#f4f5f7;color:#18202b}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,1fr));gap:20px}article{background:white;border:1px solid #ccd0d8;border-radius:12px;padding:16px}img{width:100%;height:300px;object-fit:contain}h2{font-size:14px}</style><h1>Wallet sign-in: ${passed?'PASS':'FAIL'}</h1><p>Real browser modules; fixture Runtime, extension, wallet and passkey boundaries.</p><p>${pictures.length} captures. <a href="index.json">Sources, hashes and checks</a></p><main>${pictures.map(p=>`<article><h2>${p.engine} · ${p.width} px · ${p.theme} · ${p.state}</h2><a href="${encodeURIComponent(basename(p.file))}"><img loading="lazy" src="${encodeURIComponent(basename(p.file))}" alt="${p.state}"></a></article>`).join('')}</main></html>`);
}
console.log(`Wallet sign-in browser smoke PASS: ${checks.length} checks, ${pictures.length} screenshots.`);
