import test from 'node:test';
import assert from 'node:assert/strict';
import {createWalletSigninFlow,walletSigninError} from '../capsules/home/browser/wallet-signin-flow.mjs';
import {windowPresentation} from '../capsules/wallet-walletconnect/browser/walletconnect-window-state.mjs';
import {screens} from '../capsules/_shared/wallet-connection-screens.mjs';
import { spoken } from "./words.mjs";
const internet='/api/apps/wallet-walletconnect/internet';
const wallet={connector:'walletconnect',address:'0x'+'12'.repeat(20),chain_id:20,network:'',close(){}};
for(const delegateWalletConnect of [false,true])test(`System waits for the one Inbox grant and resumes once (existing connection ${delegateWalletConnect})`,async t=>{
 t.mock.timers.enable({apis:['setTimeout']});
 let status='off',selected=0,requests=0,begins=0;const calls=[];
 const flow=createWalletSigninFlow({api:async(path,body)=>{
  calls.push({path,body});
  if(path===internet){if(body){assert.deepEqual(body,{action:'request'});requests++;status='requested';}return {status};}
  if(path.endsWith('/cancel'))return {};
  if(path.endsWith('/begin')){begins++;assert.equal(body.allow_temporary_internet,undefined);if(status!=='granted')throw Object.assign(new Error('off'),{status:403,code:'walletconnect_internet_off'});}
  if(path.endsWith('/begin')||path.endsWith('/select'))return {ceremony_id:'one',expires_at:Date.now()/1000+120,message:body.address?'Add this wallet':'',approval:{operation:'auth.wallet.method.change',request:{ceremony_id:'one',action:'add',principal_id:'account',proof_binding_id:'wallet'}}};
 },select:async()=>{selected++;return wallet;},approve(){},render(){}});
 t.after(()=>flow.cancel());
 await flow.start({action:'add',delegateWalletConnect});await flow.choose('walletconnect');
 assert.equal(flow.state.stage,'internet-pending');assert.equal(flow.state.message,'Allow WalletConnect web access in Inbox to continue.');assert.equal(requests,1);assert.equal(selected,0,'no pairing or QR before Inbox Allow');
 status='granted';t.mock.timers.tick(1000);await new Promise(r=>setImmediate(r));
 assert.equal(flow.state.stage,'review');assert.equal(selected,1);
 t.mock.timers.tick(3000);await new Promise(r=>setImmediate(r));
 assert.equal(selected,1);assert.equal(requests,1);assert.equal(begins,delegateWalletConnect?1:2);
 assert(!calls.some(c=>c.path.includes('grant')||c.path.includes('step-up')),'only Inbox grants internet');
});
test('signed-out off refusal offers another sign-in method without filing a request',async t=>{
 const calls=[];const flow=createWalletSigninFlow({api:async(path,body)=>{calls.push({path,body});if(path.endsWith('/status'))return {walletconnect_signin_available:true};throw Object.assign(new Error('off'),{status:403,code:'walletconnect_internet_off'});},select(){throw new Error('QR before grant');},approve(){},render(){}});t.after(()=>flow.cancel());
 await flow.start();await flow.choose('walletconnect');assert.equal(flow.state.stage,'error');
 assert.equal(flow.state.message,'Choose another way to sign in.');
 assert(!calls.some(c=>c.path===internet));
 assert.equal(walletSigninError({status:403,code:'walletconnect_internet_off'},'signin'),flow.state.message);
});
test('System cleanup waits in the same Inbox entry before filing the request',async t=>{
 t.mock.timers.enable({apis:['setTimeout']});let cleanup=true,requests=0;
 const flow=createWalletSigninFlow({api:async(path,body)=>{if(path===internet){if(body)requests++;return {status:'revoked',cleanup_pending:cleanup};}throw Object.assign(new Error('off'),{code:'walletconnect_internet_off'});},select(){throw new Error('pairing before grant');},approve(){},render(){}});t.after(()=>flow.cancel());
 await flow.start({action:'add'});await flow.choose('walletconnect');assert.equal(flow.state.stage,'internet-clearing');assert.match(flow.state.message,/Finish disconnecting in Inbox/);assert.equal(requests,0);
 cleanup=false;t.mock.timers.tick(1000);await new Promise(r=>setImmediate(r));assert.equal(requests,1);
});
for(const [permission,cleanupPending,pending,expected]of [['revoked',true,false,'internet-clearing'],['revoked',false,false,'internet-refused'],['refused',false,false,'internet-refused'],['requested',false,false,'internet-off'],['requested',false,true,'internet-pending']])test(`window ${permission}, cleanup ${cleanupPending}, pending ${pending} leads to the one Inbox entry`,()=>{
 const result=windowPresentation({permission,cleanupPending,pending,accounts:[],requests:[]},Date.now()/1000);
 assert.equal(result.input.stage,expected);assert.equal(screens.walletconnect[expected].primary.id,'inbox');
 if(cleanupPending){assert.match(screens.walletconnect[expected].notice,/Finish disconnecting/);assert.equal(result.input.localReturn,false);}
});

test('Wallet app use gives the Inbox action that matches the cleanup state',async()=>{
 const {handleWalletAppUse}=await import('../capsules/home/browser/wallet-app-use-host.mjs');
 for(const code of ['permission','permission-cleanup']) {
  const replies=[],source={postMessage:message=>replies.push(message)};
  const context={kind:'app-frame',targetId:'wallet',source,homeToken:'wallet',walletEffectState:{}};
  const event={source,data:{type:'home:wallet-app-connect',requestId:'one',homeToken:'wallet',inventoryId:'entry'}};
  handleWalletAppUse(event,context,{inventory:async()=>({entries:[{inventory_id:'entry',sign_in:{connector:'wallet-walletconnect'},accounts:[]}]}),connect:async()=>{throw Object.assign(new Error('off'),{code});},current:()=>true,changed(){},focus(){}});
  await new Promise(r=>setImmediate(r));
  assert.equal(replies.length,1);assert.equal(replies[0].result.code,code);
  assert.equal(replies[0].result.message,code==='permission-cleanup'?'Choose Finish disconnecting in Inbox before you allow web access again.':'Allow WalletConnect web access in Inbox, then select Try again.');
 }
});

for(const code of ['walletconnect_internet_off','permission-cleanup','permission'])test(`sign-in ${code} gives only the other-method instruction`,()=>{
 assert.equal(walletSigninError({code},'signin'),'Choose another way to sign in.');
});
test('System off error uses the same instruction as its Inbox waiting state',()=>{
 assert.equal(walletSigninError({code:'walletconnect_internet_off'},'add'),'Allow WalletConnect web access in Inbox to continue.');
});
test('a remembered unavailable WalletConnect choice returns to the plain list without posting or expiring',async t=>{
 t.mock.timers.enable({apis:['setTimeout']});const calls=[],states=[];
 const flow=createWalletSigninFlow({api:async(path,body)=>{calls.push({path,body});return {walletconnect_signin_available:false};},select(){throw new Error('unavailable wallet selected');},approve(){},render:state=>states.push(state)});
 t.after(()=>flow.cancel());
 await flow.start({action:'signin',automatic:true});await flow.choose('walletconnect');
 assert.equal(flow.state.stage,'closed','Home maps the retired attempt back to its plain choice list');
 assert.equal(flow.state.message,'');assert.equal(states.some(state=>state.stage==='error'),false);
 assert.deepEqual(calls,[{path:'/api/auth/passkey/status',body:undefined}]);
 const renders=states.length;t.mock.timers.tick(180001);assert.equal(states.length,renders,'retired choice has no later error deadline');
});
test('unknown WalletConnect availability keeps the existing status-check error',async t=>{
 const flow=createWalletSigninFlow({api:async()=>{throw new Error('status unavailable');},select(){throw new Error('unknown wallet selected');},approve(){},render(){}});t.after(()=>flow.cancel());
 await flow.start();await flow.choose('walletconnect');assert.equal(flow.state.stage,'error');assert.equal(flow.state.message,'Home could not check wallet sign-in; check the connection, then try again.');
});

test('System off decision keeps the Inbox waiting instruction',async t=>{
 t.mock.timers.enable({apis:['setTimeout']});
 const flow=createWalletSigninFlow({api:async path=>{if(path===internet)return {status:'refused'};throw Object.assign(new Error('off'),{code:'walletconnect_internet_off'});},select(){throw new Error('pairing before Allow');},approve(){},render(){}});t.after(()=>flow.cancel());
 await flow.start({action:'add'});await flow.choose('walletconnect');
 assert.equal(flow.state.stage,'internet-off');assert.equal(flow.state.message,'Allow WalletConnect web access in Inbox to continue.');
});

const continues='WalletConnect continues when the update finishes.',waits='walletconnect_update_finishing';
for(const [action,message]of [['signin',`${continues} Choose another way to sign in.`],['add',continues]])test(`${action} says that WalletConnect continues when the update finishes`,async t=>{
 const calls=[];const flow=createWalletSigninFlow({api:async path=>{calls.push(path);if(path.endsWith('/status'))return {walletconnect_signin_available:true};throw Object.assign(new Error('waits'),{status:403,code:waits});},select(){throw new Error('pairing during the update');},approve(){},render(){}});t.after(()=>flow.cancel());
 await flow.start({action});await flow.choose('walletconnect');
 assert.equal(flow.state.stage,'error');assert.equal(flow.state.message,message);assert.equal(flow.state.walletconnectOff,true);
 assert(!calls.includes(internet),'the person already answered in Inbox');
});
test('an app connection says that WalletConnect continues when the update finishes',async()=>{
 const {handleWalletAppUse}=await import('../capsules/home/browser/wallet-app-use-host.mjs');
 const replies=[],source={postMessage:message=>replies.push(message)};
 handleWalletAppUse({source,data:{type:'home:wallet-app-connect',requestId:'one',homeToken:'wallet',inventoryId:'entry'}},{kind:'app-frame',targetId:'wallet',source,homeToken:'wallet',walletEffectState:{}},{inventory:async()=>({entries:[{inventory_id:'entry',sign_in:{connector:'wallet-walletconnect'},accounts:[]}]}),connect:async()=>{throw Object.assign(new Error('Wallet could not sign'),{code:waits});},current:()=>true,changed(){},focus(){}});
 await new Promise(r=>setImmediate(r));assert.equal(replies[0].result.message,continues);
});
test('the window waits for the update, keeps the saved connection and then opens it',async()=>{
 const {createWalletConnectClient}=await import('../capsules/wallet-walletconnect/browser/walletconnect-client.mjs');
 const {walletConnectView}=await import('../capsules/wallet-walletconnect/browser/walletconnect-window-state.mjs');
 let update_finishing=true;const calls=[];
 const client=createWalletConnectClient({origin:'http://localhost',api:async(path,init)=>{calls.push([init?.method||'GET',path]);return path==='internet'?{status:'granted',update_finishing}:path==='wallet/config'?{walletconnect:{project_id:'fixture',storage_revision:'"0"'}}:{};},loadAdapter:async()=>{throw new Error('pairing during the update');}});
 assert.equal((await client.effect({kind:'status'})).permission.update_finishing,true);
 assert.deepEqual(calls,[['GET','internet']],'the saved connection is not opened yet');
 await assert.rejects(client.effect({kind:'signin-select'}),{code:waits,message:continues});
 assert(calls.every(([method])=>method==='GET'),'nothing is cleared');
 const facts={permission:'granted',accounts:[],requests:[]},now=Date.now()/1000;
 const {input,...rest}=windowPresentation({...facts,updateFinishing:true},now),view=walletConnectView({input,...rest});
 assert.equal(input.stage,'update-finishing');assert.equal(view.status.map(part=>part.text).join(''),continues);
 assert.deepEqual(view.actions.map(action=>action.id),['close-window']);
 update_finishing=false;await client.effect({kind:'status'});
 assert(calls.some(([,path])=>path==='storage'));
 assert.equal(windowPresentation({...facts,updateFinishing:false},now).input.stage,'internet-ready');
});
test('a refusal during the update does not end the wallet window',async()=>{
 const {readFile}=await import('node:fs/promises'),{runInNewContext}=await import('node:vm');
 const {walletConnectMessages}=await import('../capsules/wallet-walletconnect/browser/walletconnect-client.mjs');
 const source=spoken(await readFile(new URL('../capsules/wallet-walletconnect/browser/wallet-walletconnect.js',import.meta.url),'utf8'));
 const start=source.indexOf('async function fetchJson('),end=source.indexOf('function shellHeaders(',start);assert(start>=0&&end>start);
 for(const [error,message,expired]of [[waits,continues,false],['walletconnect_internet_off','This wallet window expired. Close it and open WalletConnect again.',true]]) {
  const context={launchExpired:false,walletConnectMessages,draw(){},watchConnection(){},fetch:async()=>new Response(JSON.stringify({error}),{status:403})};
  const fetchJson=runInNewContext(`${source.slice(start,end)}fetchJson`,context);
  await assert.rejects(fetchJson('storage'),refusal=>refusal.message===message);
  assert.equal(context.launchExpired,expired);
 }
 assert.match(source,/updateFinishing:connectionState\?\.permission\?\.update_finishing===true/);
});
