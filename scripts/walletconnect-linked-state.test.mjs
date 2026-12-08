import test from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import vm from 'node:vm';
import {windowPresentation,walletConnectView,sameAccount,signableRequest,errorStage} from '../capsules/wallet-walletconnect/browser/walletconnect-window-state.mjs';
import {windowResources,windowTestOptions} from './lib/walletconnect-window-resources.mjs';

const source=await readFile(new URL('../capsules/wallet-walletconnect/browser/wallet-walletconnect.js',import.meta.url),'utf8');
const address='0x'+'12'.repeat(20),session={address,chain:'eip155:8453',name:'Scripted wallet'};
const account={address,chain_namespace:session.chain};
const gate=()=>{let resolve;const promise=new Promise(r=>resolve=r);return {promise,resolve};};
// Execute the production controller functions with explicit effect/read gates.
// Every draw still uses the production presenter and view contract.
function controller({consent=async()=>({status:'granted'}),effect=async()=>({status:'linked'}),status=async()=>({session,permission:{status:'granted'}}),read=async()=>({accounts:[account]})}={}) {
 const paints=[];
 const context=vm.createContext({windowPresentation,walletConnectView,sameAccount,signableRequest,errorStage,paints,status,read,effect,consent,console});
 const functions=['refreshWalletState','requestCapsuleWalletEffect','onConnect'].map(name=>{
  const start=source.indexOf(`async function ${name}(`),end=source.indexOf('\n}',start)+2;
  assert.ok(start>=0&&end>start);return source.slice(start,end);
 }).join('\n');
 vm.runInContext(`
 let hostEffectInFlight=false,walletStateRevision=0,walletStatePromise,actionEpoch=0;
 let connectionState={},linkedAccounts=[],requests=[],accountsLoaded=true,selectedId,activeRequest,dispatchedRequestId,outcome;
 let homeReadFailed=false,launchExpired=false,ownerConsentNeeded=false,connectionNeedsReplacement=false;
 let recoveryAction,pendingEffect,permissionStatus='granted',currentPhase='checking',effectPhase='ownership',deadline;
 let addingAccount=false,connectionPage,walletChanged=false,proofAccount=${JSON.stringify(session)};
 const CONNECTOR_ID='wallet-walletconnect',frameHomeToken='fixture',requestOutcomes=new Map();
 const readText=value=>value;
 const shellHeaders=()=>({});
 const fetchJson=path=>path.endsWith('/accounts')?read():Promise.resolve({approval_requests:[]});
 const api=consent;
 const connector={effect:async action=>action.kind==='status'?status():effect(action)};
 function draw(){paints.push(walletConnectView(windowPresentation({permission:permissionStatus,pending:pendingEffect,ownerNeeded:ownerConsentNeeded,connection:connectionState,accounts:linkedAccounts,busy:hostEffectInFlight&&!outcome,phase:currentPhase,checking:currentPhase==='checking',effectPhase,activeRequest,outcome:homeReadFailed&&!hostEffectInFlight?'home-read-unavailable':outcome,proofAccount,expired:launchExpired,action:recoveryAction},1800000000)));}
 function watchConnection(){} function checkConnection(){} function notifyHomeSummaryChanged(){} function showInternetRequest(){}
 function awaitingAccess(){return permissionStatus!=='granted';} function unresolvedPayment(){return false;}
 function resetFeedback(){outcome=undefined;}
 ${functions}
 globalThis.run=(action={kind:'link',fresh:true})=>requestCapsuleWalletEffect(action);
 globalThis.connect=onConnect;
 globalThis.setPermission=value=>{permissionStatus=value;};
 globalThis.expire=()=>{launchExpired=true;};
 globalThis.remove=()=>{connectionState={removed:true};};
 globalThis.setRequest=()=>{activeRequest={request_id:'fixture',status:'pending',address:'${address}',chain_namespace:'eip155:8453',intent:'browser_personal_sign',proof_type:'siwe',connector_id:'wallet-walletconnect',capsule_id:'browser',requesting_origin:'https://example.test',reason:'Test message',expires_at:1800000900};};
 globalThis.refresh=refreshWalletState;
 globalThis.snapshot=()=>({connectionState,linkedAccounts,outcome,hostEffectInFlight,homeReadFailed});
 globalThis.stop=()=>{++actionEpoch;connectionState={removed:true};outcome='link-cancelled';hostEffectInFlight=false;};
 globalThis.seed=()=>{connectionState={session:${JSON.stringify({...session,address:'0x'+'34'.repeat(20)})}};};
 `,context);
 return context;
}

test('controller holds linked until status and accounts complete',async()=>{
 const entered=gate(),release=gate();
 const c=controller({status:async()=>{entered.resolve();await release.promise;return {session,permission:{status:'granted'}};}});
 const run=c.run();await entered.promise;
 try {
  assert.ok(c.paints.every(view=>!['linked','account-already-linked'].includes(view.stage)),'status is pending: no linked paint');
  assert.equal(c.paints.at(-1).stage,'checking-response');
 } finally {release.resolve();await run;}
 assert.equal(c.paints.at(-1).stage,'linked');assert.equal(c.paints.at(-1).account.accounts.length,1);
 assert.equal(c.paints.at(-1).account.accounts[0].address,address);
});

test('superseded account refresh awaits the applied replacement',async()=>{
 const first=gate(),second=gate();let reads=0;
 const c=controller({read:()=>++reads===1?first.promise:second.promise});
 let finished=false;const old=c.refresh().then(()=>finished=true);const latest=c.refresh();
 first.resolve({accounts:[]});await new Promise(resolve=>setImmediate(resolve));
 try {assert.equal(finished,false,'the earlier caller waits for the latest account read');}
 finally {second.resolve({accounts:[account]});await Promise.all([old,latest]);}
 assert.equal(c.snapshot().linkedAccounts[0].address,address);
});

test('stopped status completion preserves the new action state',async()=>{
 const entered=gate(),release=gate();const c=controller({status:async()=>{entered.resolve();await release.promise;return {session,permission:{status:'granted'}};}});
 const run=c.run();await entered.promise;c.stop();release.resolve();await run;
 assert.equal(c.snapshot().connectionState.removed,true);assert.equal(c.snapshot().outcome,'link-cancelled');
 assert.equal(c.snapshot().hostEffectInFlight,false);
});

for(const connection of [undefined,{}, {session:{}}, {session:{...session,address:'0x'+'34'.repeat(20)}}])test(`presenter refuses unproven linked ${JSON.stringify(connection)}`,()=>{
 assert.notEqual(windowPresentation({permission:'granted',connection,accounts:[account],proofAccount:session,outcome:'linked'},1800000000).input.stage,'linked');
});

for(const stop of [false,true])test(`controller holds the account read through focus supersession, stop=${stop}`,async()=>{
 const entered=gate(),first=gate(),latest=gate();let reads=0;
 const c=controller({read:()=>{entered.resolve();return ++reads===1?first.promise:latest.promise;}});
 const run=c.connect();await entered.promise;
 const refresh=c.refresh();first.resolve({accounts:[]});await new Promise(resolve=>setImmediate(resolve));
 try {
  assert.ok(c.paints.every(view=>!['linked','account-already-linked','saved-unlinked'].includes(view.stage)));
  assert.equal(c.snapshot().hostEffectInFlight,true);
  if(stop)c.stop();
 }finally{latest.resolve({accounts:[account]});await Promise.all([run,refresh]);}
 assert.equal(c.snapshot().outcome,stop?'link-cancelled':undefined);
 assert.equal(c.paints.at(-1).stage,stop?'wallet-removed':'linked');
 if(stop)assert.equal(c.snapshot().connectionState.removed,true);
});

test('a superseded failed read also awaits the latest applied account list',async()=>{
 const first=gate(),latest=gate();let reads=0,finished=false;
 const c=controller({read:()=>++reads===1?first.promise:latest.promise});
 const old=c.refresh().then(()=>finished=true),refresh=c.refresh();
 first.resolve(Promise.reject(new Error('older read failed')));
 await new Promise(resolve=>setImmediate(resolve));
 try{assert.equal(finished,false);}finally{latest.resolve({accounts:[account]});await Promise.all([old,refresh]);}
 assert.equal(c.snapshot().linkedAccounts[0].address,address);
});

test('fresh link retires the old session before the connector runs',async()=>{
 let c;
 c=controller({effect:async()=>{assert.equal(c.snapshot().connectionState.session,undefined);return {status:'linked'};}});
 c.seed();await c.run();assert.equal(c.paints.at(-1).account.accounts[0].address,address);
});

const failedReads={
 status:{status:async()=>{throw new Error('Home unavailable');}},
 stalePermission:{status:async()=>({session,permission:{status:'granted'},permissionFresh:false})},
 accounts:{read:async()=>{throw new Error('Home unavailable');}},
};
for(const result of ['linked','already-linked'])for(const [failure,overrides] of Object.entries(failedReads))test(`failed ${failure} never publishes ${result}`,async()=>{
 const c=controller({effect:async()=>({status:result}),...overrides});
 await c.run();assert.equal(c.snapshot().homeReadFailed,true);assert.equal(c.paints.at(-1).stage,'home-read-unavailable');
 assert.ok(c.paints.every(view=>!['linked','account-already-linked'].includes(view.stage)));
});

for(const change of ['revoked','expiry','removed'])test(`${change} during the account read outranks link success`,async()=>{
 const entered=gate(),release=gate();
 const c=controller({read:async()=>{entered.resolve();await release.promise;return {accounts:[account]};}});
 const run=c.run();await entered.promise;
 if(change==='revoked')c.setPermission('revoked');else if(change==='expiry')c.expire();else c.remove();
 release.resolve();await run;
 assert.equal(c.paints.at(-1).stage,{revoked:'internet-refused',expiry:'window-expired',removed:'wallet-removed'}[change]);
 assert.ok(c.paints.every(view=>!['linked','account-already-linked'].includes(view.stage)));
});

for(const message of ['Your wallet declined the ownership signature. Select Connect wallet to try again.','Your wallet did not answer in time. Select Connect wallet to try again.'])test(`link failure still refreshes the saved session: ${message}`,async()=>{
 let statuses=0;
 const c=controller({effect:async()=>{throw new Error(message);},status:async()=>{statuses++;return {session,permission:{status:'granted'}};}});
 await assert.rejects(c.run(),{message});assert.equal(statuses,1);
 assert.equal(c.snapshot().connectionState.session.address,address);
 assert.equal(c.paints.at(-1).stage,message.includes('declined')?'link-declined':'link-timeout');
 assert.ok(c.paints.at(-1).actions.some(action=>action.id===(message.includes('declined')?'finish':'check-access')));
});

for(const [message,expectedStage,recovery] of [
 ['Your wallet declined the ownership signature. Select Connect wallet to try again.','link-declined','finish'],
 ['Your wallet did not answer in time. Select Connect wallet to try again.','link-timeout','check-access'],
])for(const [failure,overrides] of Object.entries(failedReads))test(`${expectedStage} survives failed ${failure} recovery read`,async()=>{
 const c=controller({effect:async()=>{throw new Error(message);},...overrides});
 await assert.rejects(c.run(),{message});
 assert.equal(c.paints.at(-1).stage,expectedStage);
 assert.equal(c.snapshot().homeReadFailed,false);
 assert.ok(c.paints.every(view=>view.stage!=='home-read-unavailable'));
 if(failure==='accounts'){
  assert.equal(c.snapshot().connectionState.session.address,address);
  assert.ok(c.paints.at(-1).actions.some(action=>action.id===recovery));
 }
});

for(const [failure,overrides] of Object.entries(failedReads))test(`pending access survives failed ${failure} recovery read`,async()=>{
 const c=controller({consent:async()=>({status:'requested',request:{id:'fixture',issued_at:1800000000}}),status:async()=>({permission:{status:'requested'}}),...overrides});
 await assert.rejects(c.run(),/WalletConnect needs internet access/);
 assert.equal(c.snapshot().outcome,undefined);
 assert.equal(c.snapshot().homeReadFailed,false);
 assert.equal(c.paints.at(-1).stage,'internet-pending');
 assert.ok(c.paints.every(view=>view.stage!=='home-read-unavailable'));
});

for(const kind of ['approve','disconnect'])test(`${kind} keeps its completed result with refreshed state`,async()=>{
 const c=controller({effect:async()=>({effect:'signature'})});c.setRequest();await c.run({kind});
 assert.equal(c.snapshot().outcome,kind==='approve'?'request-done':'disconnected');
 assert.equal(c.snapshot().hostEffectInFlight,false);
});

test('presenter keeps a matching proven account while Home list is pending',()=>{
 const view=walletConnectView(windowPresentation({permission:'granted',connection:{session},accounts:[],proofAccount:session,outcome:'linked',walletChanged:true},1800000000));
 assert.equal(view.stage,'linked');assert.equal(view.account.accounts[0].address,address);
});

for(const engine of ['chromium','webkit'])for(const resource of ['internet','wallet/accounts'])for(const add of [false,true]) {
 test(`linked paints own account after delayed ${resource}, add=${add} in ${engine}`,windowTestOptions(engine,90000),async t=>{
  const {observeWindowErrors,walletWindowLifetime}=await import('./lib/walletconnect-phone-window-fixture.mjs');
  const {fixture,peer,browser,defer}=await windowResources(t,engine);
  const page=await browser.newPage({viewport:{width:480,height:560}}),{errors}=observeWindowErrors(page,fixture);
  await page.route('**/*',route=>new URL(route.request().url()).origin===fixture.origin?route.continue():route.abort());
  const settle=await walletWindowLifetime(page,fixture);let frame;defer(()=>settle(frame));
  t.after(()=>assert.deepEqual(errors,[]));
  await page.goto(fixture.origin);frame=page.frames().find(f=>f.url().includes('/apps/wallet-walletconnect/'));
  const state=name=>frame.locator(`main[data-state="${name}"]`).waitFor();
  const click=name=>frame.getByRole('button',{name,exact:true}).click();
  const pair=async()=>{await state('qr-shown');await click('Copy link');await frame.getByText('Link copied.',{exact:true}).waitFor();await peer.pair(await page.evaluate(()=>window.copied));};
  await state('internet-ready');
  if(add){await click('Connect wallet');await pair();await state('linked');await click('Add address');await state('add-account');peer.selectAccount(1);}
  await page.waitForLoadState('networkidle');
  await frame.evaluate(()=>{
   window.linkedPaints=[];
   const capture=main=>{if(main?.matches('main[data-state]'))window.linkedPaints.push({stage:main.dataset.state,addresses:[...main.querySelectorAll('.connection-account code')].map(node=>node.textContent)});};
   new MutationObserver(records=>{for(const record of records){if(record.type==='attributes')capture(record.target.closest('main[data-state]'));for(const node of record.addedNodes)if(node.nodeType===1){capture(node);node.querySelectorAll('main[data-state]').forEach(capture);}}}).observe(document.querySelector('#wallet-window'),{subtree:true,childList:true,attributes:true});
  });
  // Arm only once verification has completed, so the held request is the
  // post-link read, rather than the link action's own permission/account check.
  let verified=false;
  await page.route('**/api/auth/evm/verify',async route=>{const prior=[...fixture.state.accounts],response=await route.fetch();if(response.ok()){fixture.state.accounts=[...prior.filter(a=>!fixture.state.accounts.some(b=>a.address.toLowerCase()===b.address.toLowerCase()&&a.chain_namespace===b.chain_namespace)),...fixture.state.accounts];verified=true;}await route.fulfill({response});});
  const entered=gate(),release=gate(),superseded=gate(),releaseLatest=gate();let heldReads=0;
  t.after(()=>{release.resolve();releaseLatest.resolve();});
  await page.route(`**/${resource}`,async route=>{
   if(verified&&route.request().method()==='GET'){
    if(++heldReads===1){entered.resolve();await release.promise;}
    else if(resource==='wallet/accounts'){superseded.resolve();await releaseLatest.promise;}
    else await release.promise;
   }
   await route.continue();
  });
  await click(add?'Get new QR code':'Connect wallet');await pair();await entered.promise;
  try {
   assert.equal(await frame.locator('main').getAttribute('data-state'),'checking-response');
   const before=await frame.evaluate(()=>window.linkedPaints);
   assert.equal(before.filter(p=>['linked','account-already-linked'].includes(p.stage)).length,0,JSON.stringify(before));
   // A focus read supersedes the account refresh while it is still held.
   await frame.evaluate(()=>window.dispatchEvent(new Event('focus')));
   if(resource==='wallet/accounts'){
    await superseded.promise;
    const firstResponse=page.waitForResponse(response=>response.url().endsWith('/wallet/accounts'));
    release.resolve();await (await firstResponse).finished();
    assert.equal(await frame.locator('main').getAttribute('data-state'),'checking-response');
   }
  }finally{release.resolve();releaseLatest.resolve();}
  await state('linked');await page.waitForLoadState('networkidle');await state('linked');
  const paints=await frame.evaluate(()=>window.linkedPaints);
  const linked=paints.filter(p=>['linked','account-already-linked'].includes(p.stage));assert.ok(linked.length);
  for(const paint of linked){assert.equal(paint.addresses.length,1,JSON.stringify(paints));assert.equal(paint.addresses[0],peer.address.slice(0,6)+'…'+peer.address.slice(-4));}
  assert.equal(await frame.locator('.connection-account code').count(),1);
  assert.equal(fixture.state.accounts.length,add?2:1);
 });
}
