import test from 'node:test';
import assert from 'node:assert/strict';
import {existsSync,readFileSync} from 'node:fs';
import {signinFixture,walletconnectAddress} from './lib/wallet-signin-fixture.mjs';
globalThis.window=new EventTarget();
globalThis.location=new URL('http://127.0.0.1/home/');
globalThis.document={querySelector:()=>null,querySelectorAll:()=>[]};
const {selectSigninWallet}=await import('../capsules/home/browser/wallet-signin-signers.mjs');
const {createWalletSigninFlow}=await import('../capsules/home/browser/wallet-signin-flow.mjs');

const apiOf=origin=>async(path,body,{signal}={})=>{
  const response=await fetch(origin+path,{method:body===undefined?'GET':'POST',headers:{'content-type':'application/json'},body:body===undefined?undefined:JSON.stringify(body),signal});
  const value=await response.json();
  if(!response.ok)throw Object.assign(new Error('refused'),{code:value.error,status:response.status});
  return value;
};
const until=async check=>{for(const end=Date.now()+5000;!check();await new Promise(done=>setTimeout(done,10)))assert(Date.now()<end);};
async function attempt(t) {
  const fixture=await signinFixture();
  t.after(()=>fixture.close());
  const api=apiOf(fixture.origin),browser_secret='a'.repeat(64);
  const transport=await api('/api/auth/wallet/signin/begin',{connector:'wallet-walletconnect',address:'',chain_id:20,network:'',browser_secret});
  const controller=new AbortController(),seen={pairing:[],changed:[]};
  t.after(()=>controller.abort());
  const chosen=selectSigninWallet('walletconnect',{signal:controller.signal,transport,api,pairing:p=>seen.pairing.push(p),changed:c=>seen.changed.push(c)});
  await until(()=>seen.pairing.length===1);
  return {fixture,api,browser_secret,transport,controller,seen,chosen};
}

test('sign-in with a phone has no frame of its own',()=>{
  const source=readFileSync(new URL('../capsules/home/browser/wallet-signin-signers.mjs',import.meta.url),'utf8');
  assert.doesNotMatch(source,/iframe|signin-transport|createElement/);
  assert.equal(existsSync(new URL('../capsules/wallet-walletconnect/browser/signin-transport.html',import.meta.url)),false);
});

test('the phone shows its code, connects and signs the message of the selection',async t=>{
  const {fixture,api,browser_secret,transport,seen,chosen}=await attempt(t);
  assert.match(seen.pairing[0].qr,/^data:image\/png;base64,/);
  assert.match(seen.pairing[0].uri,/^wc:/);
  fixture.phone('fixture-pair');
  const wallet=await chosen;
  assert.deepEqual([wallet.connector,wallet.address,wallet.chain_id,wallet.network],['walletconnect',walletconnectAddress,20,'']);
  const {message}=await api('/api/auth/wallet/signin/select',{ceremony_id:transport.ceremony_id,browser_secret,address:wallet.address,chain_id:wallet.chain_id});
  await wallet.check();
  fixture.phone('fixture-sign-pending');
  const signed=wallet.sign(message);
  await until(()=>fixture.state.phone.asked);
  fixture.phone('fixture-release-signature');
  assert.deepEqual(await signed,{signature:'fixture-signature',signature_type:'personal_sign',public_key:''});
  await wallet.check();
  wallet.close();
  await assert.rejects(wallet.check(),{code:'cancelled'});
  assert.deepEqual(seen.changed,[]);
});

test('a declined signature and a changed account end the attempt',async t=>{
  const one=await attempt(t);
  one.fixture.state.phone.reject=true;
  one.fixture.phone('fixture-pair');
  const wallet=await one.chosen;
  const {message}=await one.api('/api/auth/wallet/signin/select',{ceremony_id:one.transport.ceremony_id,browser_secret:one.browser_secret,address:wallet.address,chain_id:wallet.chain_id});
  await assert.rejects(wallet.sign(message),{code:4001});
  const two=await attempt(t);
  two.fixture.phone('fixture-pair');
  await two.chosen;
  two.fixture.phone('fixture-account-change');
  await until(()=>two.seen.changed.length===1);
  assert.deepEqual(two.seen.changed,['changed']);
});

test('a cancelled pairing stops waiting and an attempt without its token is refused',async t=>{
  const {controller,chosen,api}=await attempt(t);
  controller.abort();
  await assert.rejects(chosen,{code:'cancelled'});
  await assert.rejects(selectSigninWallet('walletconnect',{signal:new AbortController().signal,transport:{},api}),{code:'invalid'});
});

test('the sign-in flow hands its own API to the phone',async t=>{
  const fixture=await signinFixture();
  t.after(()=>fixture.close());
  const states=[];
  let done;
  const flow=createWalletSigninFlow({api:apiOf(fixture.origin),select:selectSigninWallet,approve(){},render:s=>states.push(s.stage),onComplete:r=>{done=r;}});
  t.after(()=>flow.cancel());
  await flow.start({action:'signin',automatic:true});
  void flow.choose('walletconnect');
  await until(()=>states.includes('pairing'));
  fixture.phone('fixture-pair');
  await until(()=>done);
  assert.equal(done.principal_id,'principal:alex');
});
