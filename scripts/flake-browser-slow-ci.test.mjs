import assert from "node:assert/strict";
import test from "node:test";
import {EventEmitter} from "node:events";
import {Server} from "node:http";
import {readFileSync} from "node:fs";
import {STATE_WAIT_MS} from "./lib/browser-state-fixture.mjs";
import {requireProductSmokePlaywright} from "./product-smoke-browser.mjs";
import {checkAddressCopy, layoutBrowser} from "./wallet-product-layout-smoke.mjs";
import {createWalletAccountActions} from "../capsules/wallet/browser/wallet-account-actions.js";
import {createWalletRender} from "../capsules/wallet/browser/wallet-render.js";
test("Wallet catches a visible denied copy even after the eight-second error expires", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const statusNode={dataset:{},getBoundingClientRect:()=>({width:100,height:20})}, {showStatus}=createWalletRender({statusNode});
  const log=[], fixture={clipboardRequests:[]}, message="Wallet action could not be completed.";
  let change, handle;
  globalThis.window={setTimeout,clearTimeout,__walletFixture:fixture};
  globalThis.document={querySelector:s=>s==="#wallet-status"?statusNode:null}; globalThis.getComputedStyle=()=>({visibility:"visible"});
  globalThis.MutationObserver=class {
    constructor(fn){this.observe=(_,{attributeFilter})=>{change=key=>attributeFilter.includes(key)&&fn();};}
    disconnect(){change=()=>{};}
  };
  t.after(()=>{for(const name of ["window","document","getComputedStyle","MutationObserver"]) delete globalThis[name];});
  const actions=createWalletAccountActions({showStatus,copyText(){
    assert.equal(fixture.clipboardShouldFail,true);fixture.clipboardRequests.push({purpose:"wallet.address"});throw Error("Home Clipboard request failed: denied.");
  }});
  const page={__waitForWalletIdle:()=>log.push("idle"),evaluate:(fn,arg)=>fn(arg)};
  for(const key of ["hidden","data-tone"]) await checkAddressCopy(page,{
    evaluateHandle(fn,arg){handle=fn(arg);return Object.assign(handle,{evaluate:f=>f(handle),dispose:()=>log.push("dispose")});},
    locator:()=>({async click(){
      log.push("click");showStatus("Address copied.","success");change(key);
      await actions.copyAddress({dataset:{walletCopyAddress:"fixture"}});assert.equal(statusNode.textContent,message);
      if(key==="hidden") statusNode.hidden=true; else statusNode.dataset.tone="success";
      change(key);assert.equal(handle.state.seen,false);
      statusNode.hidden=false;statusNode.dataset.tone="error";change(key);assert.equal(handle.state.seen,true);
      t.mock.timers.tick(8000);assert.equal(statusNode.textContent,"");
    }}),
    waitForFunction(fn,arg,{timeout}){assert.equal(timeout,STATE_WAIT_MS);assert.equal(fn(arg),true);},
  },true,phase=>log.push(phase));
  assert.equal(fixture.clipboardShouldFail,false,"restore clipboard after a denied copy");
  assert.deepEqual(log,Array(2).fill(["denied address copy","idle","click","denied address copy feedback","dispose"]).flat());
  const failed = Error("observer setup failed");
  await assert.rejects(checkAddressCopy(page, {evaluateHandle() { throw failed; }}, true, () => {}), e => e === failed);
  assert.equal(fixture.clipboardShouldFail, false, "restore clipboard if observation fails");
  const cleanup = Error("observer cleanup failed");
  await assert.rejects(checkAddressCopy(page, {
    evaluateHandle: () => ({ evaluate() {}, dispose() { throw cleanup; } }),
    locator: () => ({ click() { fixture.clipboardRequests.push({purpose:"wallet.address"}); } }),
    waitForFunction() {},
  }, true, () => {}), e => e === cleanup);
  assert.equal(fixture.clipboardShouldFail, false, "restore clipboard if disposal fails");
});
for(const engine of ["chromium","webkit"]) test(`${engine} waits for Wallet idle before goto, reload and close`, async t=>{
  const events=[],page=Object.assign(new EventEmitter(),{goto:url=>events.push(url),reload:()=>events.push("reload"),
    close:()=>events.push("close"),waitForLoadState:s=>events.push(s),evaluate:()=>{events.push("check errors");return {};}});
  t.mock.method(requireProductSmokePlaywright()[engine],"launch",()=>({newPage:()=>page}));
  const {pageWithErrors,navigate,closePage}=await layoutBrowser(engine,{state:{requestErrors:[],requestFailures:[]}});
  assert.equal(await pageWithErrors({width:390,height:844}),page);
  assert.equal(typeof page.__waitForWalletIdle,"function");assert.equal(page.listenerCount("request"),1);
  t.mock.timers.enable({apis:["setTimeout","Date"]}); t.mock.method(performance,"now",()=>Date.now());
  async function advance(ms,expected=[]){t.mock.timers.tick(ms);await new Promise(setImmediate);assert.deepEqual(events.splice(0),expected);}
  for(const [act,expected] of [[()=>navigate(page,"window"),["networkidle","window"]],[()=>navigate(page),["networkidle","reload"]],
    [()=>closePage(page,"rail"),["check errors","close"]],[()=>closePage(page),["close"]]]){
    const balance={url:()=>"balance"};page.emit("request",balance);page.emit("request","price");
    const result=act();await advance(0);await advance(501);page.emit("requestfinished","price");await advance(501);
    page.emit(expected[0]==="close"?"requestfailed":"requestfinished",balance);await advance(499);await advance(51,expected);await result;
  }
  page.emit("request","stalled");const stalled=closePage(page);await advance(0);t.mock.timers.tick(STATE_WAIT_MS+1);
  await assert.rejects(stalled,{code:"ERR_ASSERTION",message:"Timeout waiting for Wallet requests and market refresh to settle after 30000 ms"});
  assert.deepEqual(events,[]);
});
test("Wallet layout CLI starts without import.meta.main", async t=>{
  const started=Error("fixture started"),old=process.argv[1];t.after(()=>{process.argv[1]=old;});
  t.mock.method(Server.prototype,"listen",()=>{throw started;});process.argv[1]=import.meta.dirname+"/wallet-product-layout-smoke.mjs";
  await assert.rejects(import("./wallet-product-layout-smoke.mjs?cli"),e=>e===started);
});

test("Wallet layout run awaits idle helpers for all three pages and every rail navigation", () => {
  const source = readFileSync(new URL("./wallet-product-layout-smoke.mjs", import.meta.url), "utf8");
  const run = source.slice(source.indexOf("async function run("));
  const calls = /\bawait\s+(closePage|navigate)\(\s*(locked|page|rail)\b/g;
  const check = text => assert.deepEqual([...text.matchAll(calls)].map(([, fn, page]) => [fn, page]), [
    ["closePage", "locked"], ["closePage", "page"], ["navigate", "rail"],
    ["navigate", "rail"], ["navigate", "rail"], ["closePage", "rail"],
  ]);
  check(run);
  for (const {index} of run.matchAll(calls)) {
    const bypass = run.slice(0, index) + run.slice(index).replace("await", "void");
    assert.throws(() => check(bypass), {code: "ERR_ASSERTION"});
  }
});
