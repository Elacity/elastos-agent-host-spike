import { historicalTestSource } from './lib/historical-test-source.mjs';
import test from "node:test";
import vm from "node:vm";
import assert from "node:assert/strict";
import {createServer} from "node:http";
import {readFile} from "node:fs/promises";
import {extname,resolve} from "node:path";
import {requireProductSmokePlaywright} from "./product-smoke-browser.mjs";
const root=resolve(import.meta.dirname,"..");

// Read declarations as data; the browser test below executes the real client.
// Resolve Runtime constants at their definitions so changes there also fail parity.
test("Inbox client and Runtime use the same positive action prefixes and exact actions", async()=>{
 const [client,runtime,lens,gateway]=await Promise.all([
  "capsules/inbox/browser/inbox.js",
  "elastos/crates/elastos-server/src/api/gateway_inbox.rs",
  "elastos/crates/elastos-server/src/jev_approval_lens.rs",
  "elastos/crates/elastos-server/src/api/gateway.rs",
 ].map(path=>readFile(resolve(root,path),"utf8")));
 const constant=(source,name)=>{
  const match=source.match(new RegExp(`const ${name}: &str =\\s*"([^"\\n]+)";`));
  assert.ok(match,`${name} has one string definition`);
  return match[1];
 };
 const constants={
  "crate::jev_approval_lens::HOSTED_HTTP_APPROVE_PREFIX":constant(lens,"HOSTED_HTTP_APPROVE_PREFIX"),
  WALLET_PRICE_HTTP_APPROVE_ACTION_ID:constant(gateway,"WALLET_PRICE_HTTP_APPROVE_ACTION_ID"),
  CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID:constant(gateway,"CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID"),
  MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID:constant(gateway,"MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID"),
 };
 const declaration=source=>{
  const match=source.match(/(?:const|let) positive = \[([\s\S]*?)\]\s*\.(?:some|iter)[\s\S]*?((?:\|\|\s*action(?:_id|Id) ===? [^|;]+?\s*)+);/);
  assert.ok(match,"positive action declaration has prefixes and exact actions");
  const value=token=>{
   token=token.trim();
   if(/^"[^"\n]+"$/.test(token))return JSON.parse(token);
   assert.ok(Object.hasOwn(constants,token),`known Runtime constant: ${token}`);
   return constants[token];
  };
  const exact=[...match[2].matchAll(/\|\|\s*action(?:_id|Id) ===? ([^|;]+)/g)].map(m=>value(m[1])).sort();
  assert.ok(exact.length>0,"positive action declaration names exact actions");
  return {prefixes:match[1].split(",").map(s=>s.trim()).filter(Boolean).map(value).sort(),exact};
 };
 assert.deepEqual(declaration(client),declaration(runtime));
});

test("Inbox wallet sessions approve each positive permission with its exact action and recover from Cancel", async()=>{
 const positives=["community-presence-always:test","community-presence-open:test","contact-accept-request:test","room-approve-request:test","capability-approve-request:test","capability-approve-request:agent:ask-bound","service-approve-request:test","model-egress-approve:test","hosted-http-approve:test","wallet-price-http-approve:coingecko","creator-channels-http-approve:onchain-graphql","marketplace-directory-http-approve:onchain-graphql"];
 let action=positives[0],wallet=true,note,empty=false,presentation="window";const writes=[];
 const headers={"access-control-allow-origin":"null","access-control-allow-headers":"content-type,x-elastos-home-token","access-control-allow-methods":"GET,POST,OPTIONS"};
 const server=createServer(async(req,res)=>{try{
  const url=new URL(req.url,"http://localhost"),path=url.pathname;
  const json=value=>res.writeHead(200,{...headers,"content-type":"application/json"}).end(JSON.stringify(value));
  if(req.method==="OPTIONS"){res.writeHead(204,headers).end();return;}
  if(path==="/fixture"){res.writeHead(200,{"content-type":"text/html"}).end(`<!doctype html><script>window.approvals=[];window.cancel=false;addEventListener('message',e=>{if(e.source!==document.querySelector('iframe').contentWindow||e.data?.type!=='elastos.home.passkey-step-up.request/v1')return;window.approvals.push(e.data);e.source.postMessage({type:'elastos.home.passkey-step-up.result/v1',requestId:e.data.requestId,...(window.cancel?{error:'Passkey cancelled.'}:{stepUpToken:'exact-inbox-approval'})},'*');});</script><iframe sandbox="allow-scripts allow-modals" src="/apps/inbox/?presentation=${presentation}&home_origin=${encodeURIComponent('http://127.0.0.1:'+server.address().port)}#home_token=inbox-token"></iframe>`);return;}
  if(path==="/api/apps/inbox/summary"){json({wallet_session:wallet,notifications:{agent_asks_note:note,attention_count:1,unread_count:0,entries:empty?[]:[{id:"approval",kind:action.startsWith("community-")?"community_presence_request":"permission_request",source_app:"inbox",title:"Permission request",body:"Review this choice.",severity:"attention",read:true,created_at:1,action_ref:{action_id:action.replace("community-presence-open:","community-presence-always:").replace("community-presence-later:","community-presence-always:").replace("community-presence-never:","community-presence-always:").replace("contact-decline-request:","contact-accept-request:").replace("room-deny-request:","room-approve-request:").replace("capability-deny-request:","capability-approve-request:").replace("service-deny-request:","service-approve-request:").replace("model-egress-deny:","model-egress-approve:").replace("hosted-http-deny:","hosted-http-approve:").replace("wallet-price-http-deny:","wallet-price-http-approve:").replace("creator-channels-http-deny:","creator-channels-http-approve:").replace("marketplace-directory-http-deny:","marketplace-directory-http-approve:")}}]}});return;}
  if(path==="/api/apps/inbox/actions"){let raw="";for await(const chunk of req)raw+=chunk;writes.push(JSON.parse(raw));json({message:"Saved."});return;}
  if(path==="/favicon.ico"){res.writeHead(204).end();return;}
  const relative=path.replace(/^\/apps\/inbox\//,"")||"index.html",file=resolve(root,"capsules/inbox/browser",relative);
  if(!file.startsWith(resolve(root,"capsules/inbox/browser")+"/")){res.writeHead(404).end();return;}
  const bytes=relative==="inbox.js"&&process.env.INBOX_WALLET_APPROVAL_BEFORE
   ? historicalTestSource('1fef8c0f9:capsules/inbox/browser/inbox.js') : await readFile(file);
  res.writeHead(200,{"content-type":({".html":"text/html",".js":"text/javascript",".css":"text/css",".svg":"image/svg+xml"})[extname(file)]||"application/octet-stream"}).end(bytes);
 }catch{res.writeHead(404).end();}});
 await new Promise(r=>server.listen(0,"127.0.0.1",r));const browser=await requireProductSmokePlaywright().chromium.launch({headless:true});
 try{
  const page=await browser.newPage();page.setDefaultTimeout(5000);
  async function open(){await page.goto(`http://127.0.0.1:${server.address().port}/fixture`);const frame=page.frames().find(f=>f.url().includes("/apps/inbox/"));await frame.locator(`[data-action-id="${action}"]`).first().waitFor();return frame;}
  for(presentation of ["window","rail"]){
   for(empty of [true,false]){
    note="Sign in again to review agent requests. <img src=x onerror=alert(1)>";
    await page.goto(`http://127.0.0.1:${server.address().port}/fixture`);
    const frame=page.frames().find(f=>f.url().includes("/apps/inbox/"));
    const notice=frame.locator("#agent-asks-note");
    await notice.waitFor({state:"visible"});
    assert.equal(await notice.textContent(),note);
    assert.equal(await notice.locator("img").count(),0,"note is plain text");
    note=undefined;
    // Refresh remains callable in rail mode through its normal event handler.
    await frame.locator("#refresh").evaluate(button=>button.click());
    await notice.waitFor({state:"hidden"});
    assert.equal(await notice.textContent(),"");
   }
  }
  presentation="window";empty=false;
  for(action of positives){const frame=await open(),before=writes.length;await frame.locator(`[data-action-id="${action}"]`).first().click();await page.waitForFunction(()=>window.approvals.length===1);await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.equal(writes.length,before+1,action);assert.deepEqual(writes.at(-1),{action_id:action,step_up_token:"exact-inbox-approval"});assert.deepEqual(await page.evaluate(()=>window.approvals.map(a=>[a.operation,a.request])),action.startsWith("capability-approve-request:agent:") ? [["agent_ask.approve",{request_id:"ask-bound"}]] : [["inbox.approve",{action_id:action}]]);}
  action=positives[2];let frame=await open();await page.evaluate(()=>window.cancel=true);let before=writes.length;await frame.locator(`[data-action-id="${action}"]`).first().click();await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.equal(writes.length,before);await page.evaluate(()=>window.cancel=false);await frame.locator(`[data-action-id="${action}"]`).first().click();await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.equal(writes.length,before+1,"retry after Cancel works");
  for(action of ["community-presence-later:test","community-presence-never:test","contact-decline-request:test","room-deny-request:test","capability-deny-request:test","service-deny-request:test","model-egress-deny:test","hosted-http-deny:test","wallet-price-http-deny:coingecko","creator-channels-http-deny:onchain-graphql","marketplace-directory-http-deny:onchain-graphql"]){frame=await open();before=writes.length;await frame.locator(`[data-action-id="${action}"]`).first().click();await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.equal(writes.length,before+1,action);assert.deepEqual(writes.at(-1),{action_id:action});assert.equal(await page.evaluate(()=>window.approvals.length),0);}
  wallet=false;action=positives[2];frame=await open();await frame.locator(`[data-action-id="${action}"]`).first().click();await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.deepEqual(writes.at(-1),{action_id:action});assert.equal(await page.evaluate(()=>window.approvals.length),0,"passkey session keeps existing policy");
  action="capability-approve-request:agent:ask-bound";frame=await open();await frame.locator(`[data-action-id="${action}"]`).first().click();await frame.waitForFunction(()=>!document.querySelector('#refresh').disabled);assert.deepEqual(writes.at(-1),{action_id:action,step_up_token:"exact-inbox-approval"});assert.deepEqual(await page.evaluate(()=>window.approvals.map(a=>[a.operation,a.request])),[["agent_ask.approve",{request_id:"ask-bound"}]]);
 }finally{await browser.close();server.closeAllConnections();await new Promise(r=>server.close(r));}
});

// Execute the real render method with DOM-shaped elements; this also runs where
// the OS sandbox refuses loopback listeners required by the browser journey.
test("Inbox agent request notice renders as text and clears on both summary paths", async()=>{
 const source=await readFile(resolve(root,"capsules/inbox/browser/inbox.js"),"utf8");
 const html=await readFile(resolve(root,"capsules/inbox/browser/index.html"),"utf8");
 assert.match(html,/<p id="agent-asks-note" class="inbox-notice hidden" role="status"><\/p>/);
 assert.ok(html.indexOf('id="agent-asks-note"')<html.indexOf('id="entry-split"'));
 const render=source.slice(source.indexOf("    function renderInbox()"),source.indexOf("    function renderInbox()")+source.slice(source.indexOf("    function renderInbox()")).indexOf("      const entries = filteredEntries();"));
 const load=source.slice(source.indexOf("    async function loadInbox()"),source.indexOf("    function inboxEntries(payload)"));
 const publicText=source.slice(source.indexOf("    function publicInboxText("),source.indexOf("    function inboxEntryText("));
 for(const presentation of ["window","rail"]){
  for(const entries of [[],[{kind:"permission_request"}]]){
   const hidden=new Set();const element={textContent:"",classList:{toggle:(key,value)=>value?hidden.add(key):hidden.delete(key)}};
   const payload={notifications:{agent_asks_note:"Sign in again. <b>Review requests</b>",entries}};
   const context={state:{readGeneration:0},elements:{agentAsksNote:element},presentation,api:async()=>payload,inboxEntries:value=>value.notifications.entries,markVisibleRead(){},notifyHome(){}};
   vm.runInNewContext(publicText+render+"}"+load,context);
   await vm.runInNewContext("loadInbox()",context);
   assert.equal(element.textContent,payload.notifications.agent_asks_note);assert.equal(hidden.has("hidden"),false);
   delete payload.notifications.agent_asks_note;await vm.runInNewContext("loadInbox()",context);
   assert.equal(element.textContent,"");assert.equal(hidden.has("hidden"),true);
  }
 }
 // Exercise the second summary caller through a Home selection command.
 const listeners={},parent={},messages=[];
 parent.postMessage=message=>messages.push(message);
 let payload={notifications:{agent_asks_note:"Sign in again.",entries:[]}};
 const notice={textContent:"",classList:{toggle(){}}};
 const selection={presentation:"window",state:{homeToken:"inbox-token"},elements:{refresh:{disabled:false},agentAsksNote:notice},
  window:{parent,top:{},crypto:{randomUUID:()=>"document-nonce"},addEventListener:(name,fn)=>{listeners[name]=fn;}},
  api:async()=>payload,inboxEntries:value=>value.notifications.entries,hasExactKeys:(value,keys)=>Object.keys(value).sort().join()===keys.sort().join(),
  publicInboxText:value=>value,setStatus:()=>{},setFilter:()=>vm.runInNewContext("renderInbox()",selection)};
 vm.runInNewContext(publicText+render+"}",selection);
 const configure=source.slice(source.indexOf("    function configureInboxWindowSelection()"),source.indexOf("    function showLocked()"));
 vm.runInNewContext(configure+"configureInboxWindowSelection();",selection);
 async function select(sequence){await listeners.message({source:parent,origin:"null",data:{type:"elastos:inbox-chrome-command",cmd:"select-notification",homeToken:"inbox-token",requestId:"selection",documentNonce:"document-nonce",sequence,expiresAt:Date.now()+10000,query:{notification_id:"request"}}});}
 await select(1);assert.equal(notice.textContent,"Sign in again.");
 payload={notifications:{entries:[]}};await select(2);assert.equal(notice.textContent,"");

});
