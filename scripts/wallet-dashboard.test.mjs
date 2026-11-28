import test from 'node:test';
import assert from 'node:assert/strict';
import {signinFixture, installSigninProviders, sampleMethod, evmAddress, bitcoinAddress, walletconnectAddress} from './lib/wallet-signin-fixture.mjs';
import {requireProductSmokePlaywright, productSmokeLaunchOptions} from './product-smoke-browser.mjs';
import {windowTestOptions} from './lib/walletconnect-window-resources.mjs';

const homeAddress = '0x42e8a1b23597c9d48605f162ab30cd84e9123a71';
const btc = 'bip122:000000000019d6689c085ae165831e93';
async function setup(engine, width, {empty = false} = {}) {
  const fixture = await signinFixture();
  const state = fixture.state;
  state.connected = empty ? [] : [
    {account_id:'home-address', address:homeAddress, chain_namespace:'eip155:20', proof_type:'managed_evm', label:'Home address'},
    {account_id:'app:metamask', address:evmAddress, chain_namespace:'eip155:8453', proof_type:'siwe', connector_id:'wallet-metamask', wallet_display_name:'MetaMask'},
    {account_id:'app:bitcoin', address:bitcoinAddress, chain_namespace:btc, proof_type:'bip322', connector_id:'wallet-unisat', wallet_display_name:'UniSat'},
    {account_id:'app:phone', address:walletconnectAddress, chain_namespace:'eip155:8453', proof_type:'siwe', connector_id:'wallet-walletconnect', wallet_display_name:'Rainbow', wallet_mark:'wallet'},
  ];
  state.methods = [sampleMethod('unisat'), {...sampleMethod('walletconnect'), chain_id:8453}];
  state.balanceValues = {[homeAddress]:{'esc-mainnet':String(125n * 10n**18n), 'base-mainnet':String(5n * 10n**17n)}};
  state.passkeyCount = 2;
  let browser, context;
  try {
    browser = await requireProductSmokePlaywright()[engine].launch({headless:true, ...(engine === 'chromium' ? productSmokeLaunchOptions() : {})});
    context = await browser.newContext({viewport:{width, height:1000}, reducedMotion:'reduce'});
    await context.addInitScript(installSigninProviders, {evmAddress, bitcoinAddress, theme:'light'});
    const page = await context.newPage(); page.setDefaultTimeout(5000);
    const errors = [], requests = []; page.on('pageerror', error => errors.push(error.message));
    page.on('request', request => requests.push(new URL(request.url())));
    await page.goto(fixture.origin + '/home/');
    await page.waitForFunction(() => window.fixtureReady);
    await page.evaluate(() => {walletFixture.chain=8453; window.showFixtureApps();});
    const wallet=page.frameLocator('iframe[title=wallet]'), system=page.frameLocator('iframe[title=system]');
    await wallet.locator('#wallet-account-state').filter({hasText: empty ? '0 addresses' : '4 addresses'}).waitFor({state:'attached'});
    const show = target => page.evaluate(target => document.querySelector('#show-'+target).click(), target);
    const refresh = () => page.evaluate(() => document.querySelector('iframe[title=wallet]').contentWindow.postMessage({type:'home:wallet-signin-changed'}, '*'));
    return {fixture, browser, context, page, wallet, system, errors, requests, show, refresh,
      close:async()=>{await context.close(); await browser.close(); await fixture.close();}};
  } catch(error) {await context?.close(); await browser?.close(); await fixture.close(); throw error;}
}

for (const engine of ['chromium','webkit']) for (const width of [1440,390]) {
  test(`rc.1 Wallet dashboard and System ownership in ${engine} at ${width}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,width,{empty:true});
    try {
      await f.show('wallet');
      await f.wallet.getByText('Total balance',{exact:true}).waitFor();
      await f.wallet.locator('#wallet-create-cta').waitFor();
      await f.wallet.getByRole('heading',{name:'Addresses',exact:true}).waitFor();
      await f.wallet.getByRole('heading',{name:'Wallets & signers',exact:true}).waitFor();
      assert.equal(await f.wallet.locator('#wallet-inventory').count(),0);
      assert.equal(await f.wallet.getByRole('button',{name:'Add wallet for apps',exact:true}).count(),0);
      await f.wallet.getByRole('link',{name:'System > Accounts',exact:true}).click();
      await f.system.getByRole('heading',{name:'Wallets for sign-in',exact:true}).waitFor();
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
}

for (const engine of ['chromium','webkit']) {
  test(`restored Wallet keeps ESC and Base balances separate in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390);
    try {
      await f.show('wallet');
      const card=f.wallet.locator('[data-wallet-account-detail="home-address"]');
      await card.locator('.wallet-chip').filter({hasText:/125 ELA$/}).waitFor();
      await card.locator('.wallet-chip').filter({hasText:/0\.5 ETH$/}).waitFor();
      assert.equal(await f.wallet.locator('#wallet-accounts .wallet-account').count(),4);
      assert.equal(await f.wallet.locator('[data-wallet-account-detail="home-address"]').count(),1);
      f.fixture.state.balanceValues[homeAddress]['base-mainnet']=String(75n*10n**16n);
      await f.refresh(); await card.locator('.wallet-chip').filter({hasText:/0\.75 ETH$/}).waitFor();
      assert.equal(await card.locator('.wallet-chip').filter({hasText:/125 ELA$/}).count(),1);
      f.fixture.state.connected.push({...f.fixture.state.connected[0], account_id:'home-base', chain_namespace:'eip155:8453'});
      await f.refresh(); await f.wallet.locator('#wallet-account-state').filter({hasText:'4 addresses'}).waitFor();
      assert.equal(await f.wallet.locator('[data-wallet-account-detail="home-address"]').count(),1);
      f.fixture.state.balanceValues[homeAddress]['base-mainnet']='0'; await f.refresh();
      await card.locator('.wallet-chip').filter({hasText:/0\.75 ETH$/}).waitFor({state:'detached'});
      assert.equal(await card.locator('.wallet-chip').filter({hasText:/125 ELA$/}).count(),1);
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`restored Wallet requests market prices only when shown in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390,{empty:true});
    try {
      const reads=f.requests;
      await f.show('wallet'); await f.refresh();
      await f.wallet.locator('#wallet-create-cta').waitFor();
      await f.wallet.locator('#wallet-connect-cta').click();
      await f.wallet.locator('#wallet-methods [data-wallet-open-method="wallet-walletconnect"]').waitFor();
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/apps/wallet-walletconnect/internet' && call.body).length,0);
      assert(reads.some(url=>url.pathname==='/api/wallet/prices' && url.searchParams.get('request_access')==='true'),'visible Wallet requests market-price approval as in rc.1');
      f.fixture.state.internetStatus='required'; f.fixture.state.wcConnected=false;
      await f.wallet.locator('#wallet-methods [data-wallet-open-method="wallet-walletconnect"]').click();
      const connector=f.page.frameLocator('iframe[data-target=wallet-walletconnect]');
      await connector.getByRole('button',{name:'Connect wallet',exact:true}).waitFor();
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/apps/wallet-walletconnect/internet' && call.body).length,0);
      await connector.getByRole('button',{name:'Connect wallet',exact:true}).click();
      await connector.getByText(/Allow WalletConnect.*internet/).first().waitFor();
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/apps/wallet-walletconnect/internet' && call.body?.action==='request').length,1);
      assert.equal(f.fixture.state.calls.filter(call=>call.path.endsWith('/relay-admission')).length,0);
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`preloaded Wallet waits for its visible rail before requesting prices in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390,{empty:true});
    try {
      const quietRead=f.page.waitForResponse(response=>new URL(response.url()).pathname==='/api/wallet/prices' && !new URL(response.url()).searchParams.has('request_access'));
      await f.page.evaluate(()=>{
        const frame=document.querySelector('iframe[title=wallet]');
        const url=new URL(frame.src);url.searchParams.set('preload','1');frame.src=url.href;
      });
      await quietRead;
      const start=f.requests.length;
      const hiddenRefresh=f.page.waitForResponse(response=>new URL(response.url()).pathname==='/api/wallet/prices' && !new URL(response.url()).searchParams.has('request_access'));
      await f.refresh();
      await hiddenRefresh;
      assert.equal(f.requests.slice(start).filter(url=>url.searchParams.get('request_access')==='true').length,0,'hidden refresh keeps price approval quiet');
      const shownRead=f.page.waitForResponse(response=>new URL(response.url()).searchParams.get('request_access')==='true');
      // The real Home GUI is sandboxed. Its refresh arrives from a null origin.
      await f.wallet.locator('body').evaluate(()=>dispatchEvent(new MessageEvent('message',{source:parent,origin:'null',data:{type:'elastos:wallet-refresh'}})));
      await shownRead;
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`restored Wallet signer removal keeps sign-in owned by System in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,1440);
    try {
      await f.show('wallet');
      assert.equal(await f.wallet.getByRole('switch').count(),0);
      assert.equal(await f.wallet.locator('#wallet-signin-actions').count(),0);
      const methods=structuredClone(f.fixture.state.methods);
      const remove=f.wallet.locator('[data-wallet-remove-account="app:phone"]');
      await remove.click(); await f.wallet.getByRole('button',{name:'Cancel',exact:true}).click();
      assert(f.fixture.state.connected.some(account=>account.account_id==='app:phone'));
      await remove.click(); await f.wallet.locator('#wallet-modal').getByRole('button',{name:'Remove',exact:true}).click();
      await remove.waitFor({state:'detached'});
      assert.deepEqual(f.fixture.state.methods,methods);
      assert(f.fixture.state.connected.some(account=>account.account_id==='app:metamask'));
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/auth/passkey-step-up/complete').length,1);
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/auth/wallet-methods/begin').length,0);
      await f.wallet.getByRole('link',{name:'System > Accounts',exact:true}).click();
      await f.system.getByRole('button',{name:'Remove from sign-in',exact:true}).nth(1).waitFor();
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`rc.2 System add, remove and Open Wallet survive the restore in ${engine}`, windowTestOptions(engine,45000), async()=>{
    const f=await setup(engine,1440);
    try {
      await f.system.getByRole('heading',{name:'Wallets for sign-in',exact:true}).waitFor();
      await f.system.getByRole('button',{name:'Add wallet',exact:true}).click();
      const dialog=f.page.locator('.signin-dialog');
      await dialog.locator('.connection-option').filter({hasText:'MetaMask'}).click();
      await dialog.getByRole('button',{name:'Sign message',exact:true}).click();
      await dialog.getByRole('button',{name:'Approve with passkey',exact:true}).click();
      await f.system.getByText('MetaMask added for sign-in.',{exact:true}).waitFor();
      assert.equal(f.fixture.state.methods.length,3);
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/auth/passkey-step-up/complete').length,1);
      await f.system.locator('[data-wallet-method]').filter({hasText:'MetaMask'}).getByRole('link',{name:'Open Wallet',exact:true}).click();
      await f.wallet.locator('#wallet-account-card-address').filter({hasText:'0x1212'}).waitFor();
      await f.wallet.getByRole('link',{name:'System > Accounts',exact:true}).click();
      await f.system.locator('[data-wallet-method]').filter({hasText:'MetaMask'}).getByRole('button',{name:'Remove from sign-in',exact:true}).click();
      await f.system.locator('[data-wallet-method]').filter({hasText:'MetaMask'}).waitFor({state:'detached'});
      assert(f.fixture.state.connected.some(account=>account.connector_id==='wallet-metamask'));
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/auth/passkey-step-up/complete').length,2);
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`restored signer controls survive a balance refresh during a press in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390);
    try {
      await f.show('wallet');
      const control=f.wallet.locator('#wallet-methods [data-wallet-open-method="wallet-metamask"]');
      await control.scrollIntoViewIfNeeded(); const box=await control.boundingBox();
      await f.page.mouse.move(box.x+box.width/2,box.y+box.height/2); await f.page.mouse.down();
      f.fixture.state.balanceValues[homeAddress]['base-mainnet']=String(75n*10n**16n); await f.refresh();
      await f.wallet.locator('[data-wallet-account-detail="home-address"]').locator('.wallet-chip').filter({hasText:/0\.75 ETH$/}).waitFor({state:'attached'});
      await f.page.mouse.up();
      await f.page.locator('iframe[data-target=wallet-metamask]').waitFor();
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
  test(`unavailable WalletConnect stays hidden and saved connectors remain visible in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390);
    try {
      f.fixture.state.walletconnectAvailable=false; await f.show('wallet'); await f.refresh();
      await f.wallet.locator('#wallet-methods [data-wallet-open-method="wallet-walletconnect"]').waitFor({state:'detached'});
      assert.equal(await f.wallet.locator('#wallet-methods').getByText('Rainbow',{exact:true}).count(),1);
      assert.equal(await f.wallet.locator('#wallet-methods [data-wallet-open-method="wallet-metamask"]').count(),1);
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
}

for (const engine of ['chromium','webkit']) {
  test(`System opens the restored signer area for a sign-in-only wallet in ${engine}`, windowTestOptions(engine,30000), async()=>{
    const f=await setup(engine,390);
    try {
      f.fixture.state.connected=f.fixture.state.connected.filter(account=>account.connector_id!=='wallet-walletconnect');
      await f.system.locator('[data-wallet-method]').filter({hasText:'WalletConnect'}).getByRole('link',{name:'Open Wallet',exact:true}).click();
      await f.wallet.locator('#wallet-account-state').filter({hasText:'3 addresses'}).waitFor();
      await f.wallet.locator('#wallet-signin-system').waitFor();
      const bounds=await f.wallet.locator('#wallet-signers').evaluate(node=>({top:node.getBoundingClientRect().top,bottom:node.getBoundingClientRect().bottom,height:innerHeight}));
      assert(bounds.top<bounds.height && bounds.bottom>0,'the signer area is in view');
      assert.equal(await f.wallet.getByRole('switch').count(),0);
      assert.equal(f.fixture.state.calls.filter(call=>call.path==='/api/auth/wallet-methods/begin').length,0);
      assert.deepEqual(f.errors,[]);
    } finally {await f.close();}
  });
}
