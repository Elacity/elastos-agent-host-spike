import test from "node:test";
import assert from "node:assert/strict";
import { readFile, mkdir } from "node:fs/promises";
import { chromium, makeSystemSummary, makeAppearanceRecord, startSystemFixtureServer, jsonResponse } from "./system-uiux-fixture.mjs";
import { productSmokeLaunchOptions } from "./product-smoke-browser.mjs";
import { spoken } from "./words.mjs";
import { pageFolder } from "./lib/app-page-folder.mjs";

const root = new URL("../", import.meta.url);
// Wording belongs to the real summary. Fixtures and assertions read that source.
const source = spoken(await readFile(new URL("elastos/crates/elastos-server/src/api/gateway_update_notice.rs", root), "utf8"));
const copy = name => JSON.parse(source.match(new RegExp(`const ${name}: &str =\\s*("[^"\\n]*");`))[1]);
const preference = (enabled, readable = true) => ({ enabled, readable, label:copy("SWITCH_LABEL"), save_error:copy("SAVE_ERROR"), message:copy(!readable ? "UNREADABLE_TEXT" : enabled ? "ON_TEXT" : "OFF_TEXT") });
const release = "bafkreiaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const notice = () => ({ id:`home-update:${release}`, kind:"home_update_available", source_app:"system", severity:"info", read:false,
  title:copy("NOTICE_TITLE"), body:copy("NOTICE_BODY").replace("{version}","0.7.1"), created_at:1794826800, action_ref:null });
const notes = ["# Home improvements", "Home tells you when a newer version was found.", "Review the release in This Home before installation.", "Read release notes before you approve.", "Keep your saved files through the update.", "Control update checks in This Home."];

async function fixture() {
  const state = { settings:preference(true), entry:notice(), actions:[], writes:[], approvals:[], holdReads:true, releases:[], guest:false, failWrite:false };
  const server = await startSystemFixtureServer({ title:"Home update notice", async onApiRequest({request,response,url}) {
    if (url.pathname === "/api/apps/inbox/summary") {
      const entries = state.entry ? [state.entry] : [];
      if(state.approval)entries.push({id:"contact-request:fixture",kind:"contact_request",source_app:"people",severity:"attention",read:false,action_ref:{app:"inbox",action_id:"contact-accept-request:fixture"}});
      jsonResponse(response, {notifications:{entries,attention_count:state.approval?1:0,unread_count:entries.filter(e=>!e.read).length}});return true;
    }
    if (url.pathname === "/api/apps/inbox/actions") {
      let body="";for await (const part of request) body+=part;const action=JSON.parse(body);state.actions.push(action);
      if (action.action_id.startsWith("notification-read:")) {
        if(state.holdReads)await new Promise(resolve=>state.releases.push(resolve));
        if(state.entry)state.entry.read=true;
      } else if(action.action_id.startsWith("notification-dismiss:"))state.entry=null;
      else throw new Error("Notice attempted an approval");
      jsonResponse(response,{message:"Done."});return true;
    }
    if (url.pathname === "/api/apps/system/summary") {
      const summary=makeSystemSummary(makeAppearanceRecord());summary.access.role=state.guest?"guest":"admin";
      summary.runtime.version="0.7.0";
      summary.source={configured:true,name:"Home publisher",channel:"stable",installed_version:"0.7.0",mode:"release",update_checks_allowed:true};
      summary.runtime_update=state.guest?null:{configured:true,available:true,can_apply:true,current_version:"0.7.0",new_version:"0.7.1",changes:notes,
        publisher:"Home publisher", publisher_did:"did:key:fixture", source_name:"Home publisher", channel:"stable", head_cid:release, release_cid:release, background_checks:state.settings,controller:{phase:"ready"}};
      if(summary.runtime_update && state.settings.message===copy("INVALID_VERSION_TEXT")) {
        summary.source.installed_version="broken";
        summary.runtime_update={configured:true,available:false,can_apply:false,checking:false,current_version:"broken",
          message:copy("INVALID_VERSION_TEXT"),background_checks:state.settings,controller:state.updateController};
      }
      jsonResponse(response,summary);return true;
    }
    if (url.pathname === "/api/apps/system/update-background") {
      let body="";for await(const part of request)body+=part;const input=JSON.parse(body);
      state.writes.push({input,token:request.headers["x-elastos-home-token"]});
      if(state.failWrite && state.failStatus==='saved-drop'){state.settings=preference(input.enabled);response.destroy();}
      else if(state.failWrite && state.failStatus==='drop')response.destroy();
      else if(state.failWrite)jsonResponse(response,{error:state.failText||"Save failed"},state.failStatus||409);
      else{state.settings=preference(input.enabled);jsonResponse(response,state.settings);}return true;
    }
    if(url.pathname.startsWith("/icons/")) {
      const bytes=await readFile(new URL(`capsules/home/browser/gui${url.pathname}`,root));
      response.writeHead(200,{"content-type":"image/png","access-control-allow-origin":"*"});response.end(bytes);return true;
    }
    const match=url.pathname.match(/^\/apps\/(inbox|home-gui|home)\/(.*)$/);
    if(match && !["home-background-image.js","home-clipboard-client.js","home-clipboard-protocol.js"].includes(match[2])) {
      assert.ok(!match[2].includes(".."));
      const name=match[2]||"index.html";
      const bytes=await readFile(new URL(`${pageFolder(match[1])}/${name}`,root));
      const type=name.endsWith(".js")||name.endsWith(".mjs")?"text/javascript":name.endsWith(".css")?"text/css":name.endsWith(".html")?"text/html":name.endsWith(".svg")?"image/svg+xml":"application/octet-stream";
      response.writeHead(200,{"content-type":type,"access-control-allow-origin":"*"});response.end(bytes);return true;
    }
    return false;
  }});
  return {...server,state,async close(){state.releases.splice(0).forEach(r=>r());await server.close();}};
}

// System looks at Home every five seconds, and news that comes during a look waits for the next one. Whoever has
// news for it at once waits until the look is over.
function systemLooks(page) {
  const asked = new Set();
  page.on("framenavigated", () => asked.clear()); // The page before takes its questions along.
  page.on("request", request => { if (new URL(request.url()).pathname.startsWith("/api/apps/system/")) asked.add(request); });
  for (const end of ["requestfinished", "requestfailed"]) page.on(end, request => asked.delete(request));
  return async () => {
    const until = performance.now() + 5000;
    for (let quiet = 0; quiet < 2; quiet = asked.size ? 0 : quiet + 1) {
      assert.ok(performance.now() < until, `System's look does not end: ${[...asked].map(request => request.url())}`);
      await page.frameLocator("#system-frame").locator("body").evaluate(() => new Promise(next => setTimeout(next, 20)));
    }
  };
}

const screenshots = process.env.UPDATE_NOTICE_SCREENSHOTS;
async function screen(page,name,wording=false) {
  if(!screenshots || (process.env.UPDATE_NOTICE_WORDING_ONLY && !wording))return;
  const theme = name.startsWith("dark-") ? "dark" : "light";
  for (const frame of page.frames().slice(1)) await frame.evaluate(theme => window.elastosTheme?.set(theme), theme);
  await page.waitForTimeout(120);
  await mkdir(screenshots,{recursive:true});
  await page.screenshot({path:`${screenshots}/${name}.png`});
}

// How an update stands in Inbox and behind the bell, and how it opens System, is
// the desktop's (home-desk-journeys-smoke.mjs) and Inbox's own (its view tests).
test("the update switch in This Home saves, and says what became of a change that did not", async () => {
  const f=await fixture();const browser=await chromium.launch({headless:true,...productSmokeLaunchOptions()});
  try {
    f.state.entry=notice();f.state.holdReads=false;
    const page=await browser.newPage({viewport:{width:390,height:844}}),lookIsOver=systemLooks(page);
    await page.goto(f.baseUrl+"/fixture?settings=about&focus=unknown");
    const system=page.frameLocator("#system-frame");
    await system.getByRole("switch",{name:copy("SWITCH_LABEL")}).waitFor();
    await system.locator('#runtime-update').evaluate(node=>{
      if(document.activeElement===node)throw new Error('startup unknown marker focused the card');
    });
    f.state.failWrite=true;
    await system.locator("label.system-switch:has(#update-background-choice)").click();
    await system.getByRole("switch",{name:copy("SWITCH_LABEL")}).waitFor();
    await system.getByText(copy("SAVE_ERROR"),{exact:true}).waitFor();
    assert.equal(await system.getByRole("switch",{name:copy("SWITCH_LABEL")}).isChecked(),true);
    await page.waitForTimeout(5300);
    await system.getByText(copy("SAVE_ERROR"),{exact:true}).waitFor();
    await screen(page,'phone-save-error',true);
    const writesBeforeRefresh=f.state.writes.length;
    await lookIsOver();
    f.state.settings=preference(false);
    await page.evaluate(()=>document.querySelector('#system-frame').contentWindow.postMessage({
      type:'elastos:runtime-events',schema:'elastos.home.runtime-events/v1',events:[],
    },'*'));
    await system.getByText(copy('OFF_TEXT'),{exact:true}).waitFor({timeout:5000});
    assert.equal(f.state.writes.length,writesBeforeRefresh,'server message change clears feedback without another save');

    for(const status of [401,403]) {
      f.state.failStatus=status;
      await system.locator("label.system-switch:has(#update-background-choice)").click();
      await system.getByText("Sign in as an admin of this Home, then open This Home again from Search.",{exact:true}).waitFor();
      await system.locator('#update-background-choice:not(:disabled)').waitFor({state:'attached'});
    }
    for(const status of [500,'drop','saved-drop']) {
      f.state.failStatus=status;
      await system.locator("label.system-switch:has(#update-background-choice)").click();
      await system.locator('#update-background-choice:not(:disabled)').waitFor({state:'attached'});
      await system.getByText('Home could not confirm your change. Try again.',{exact:true}).waitFor();
      assert.equal(await system.getByText(copy('SAVE_ERROR'),{exact:true}).count(),0,'storage guidance belongs only to 409');
      await screen(page,'phone-no-answer',true);
      if(status==='saved-drop') {
        await system.getByText(copy(f.state.settings.enabled?'ON_TEXT':'OFF_TEXT'),{exact:true}).waitFor({timeout:8000});
        assert.equal(await system.getByRole('switch',{name:copy('SWITCH_LABEL')}).isChecked(),f.state.settings.enabled,'a later read recovers the committed setting after its reply was lost');
      }
    }
    // Feedback belongs to the complete setting state, even when its words stay the same.
    for(const field of ['enabled','readable','message']) {
      const initial={...preference(false),message:copy('INVALID_VERSION_TEXT')};
      f.state.settings=initial;f.state.failWrite=true;f.state.failStatus=409;
      await page.reload();
      await system.getByText(initial.message,{exact:true}).waitFor();
      assert.equal(await system.getByText(initial.message,{exact:true}).count(),1,"the repair text appears once");
      await system.locator("label.system-switch:has(#update-background-choice)").click();
      await system.locator('#update-background-choice:not(:disabled)').waitFor({state:'attached'});
      await system.getByText(copy('SAVE_ERROR'),{exact:true}).waitFor();
      assert.equal(await system.getByText(initial.message,{exact:true}).count(),1,'a save error keeps the broken-version explanation visible');
      await screen(page,'phone-save-error-and-invalid-version',true);
      await lookIsOver();
      f.state.settings={...initial,[field]:field==='message'?copy('OFF_TEXT'):!initial[field]};
      await page.evaluate(()=>document.querySelector('#system-frame').contentWindow.postMessage({
        type:'elastos:runtime-events',schema:'elastos.home.runtime-events/v1',events:[],
      },'*'));
      await system.locator('#update-background-message').getByText(f.state.settings.message,{exact:true}).waitFor({timeout:5000});
      assert.equal(await system.getByText(f.state.settings.message,{exact:true}).count(),1,field+' change shows the repair text once');
      assert.equal(await system.getByText(copy('SAVE_ERROR'),{exact:true}).count(),0,field+' change clears old feedback');
    }
    f.state.failWrite=false;f.state.settings=preference(false,false);await page.reload();
    await system.getByText(copy("UNREADABLE_TEXT"),{exact:true}).waitFor();
    await screen(page,'phone-unreadable-settings',true);
    f.state.failWrite=true;f.state.failStatus=409;
    await system.locator("label.system-switch:has(#update-background-choice)").click();
    await system.locator('#update-background-choice:not(:disabled)').waitFor({state:'attached'});
    await system.getByText(copy('SAVE_ERROR'),{exact:true}).waitFor();
    assert.equal(await system.getByText(copy('UNREADABLE_TEXT'),{exact:true}).count(),0,'failed repair supplies the next step');
    await screen(page,'phone-repair-failed',true);
    f.state.failWrite=false;
    await system.locator("label.system-switch:has(#update-background-choice)").click();await system.getByText(copy("ON_TEXT"),{exact:true}).waitFor();
    await system.locator('#update-background').evaluate(row=>{
      const button=document.querySelector('#runtime-update-apply');
      if(row.parentElement===button.parentElement || row.getBoundingClientRect().top<button.getBoundingClientRect().bottom)throw new Error('phone switch is part of offer');
      const bounds=row.getBoundingClientRect();
      if(bounds.right>innerWidth || bounds.left<0)throw new Error('phone switch overflows');
      if(getComputedStyle(document.querySelector('#update-background-label')).fontSize!=='13px')throw new Error('phone label size');
    });
    await screen(page,"phone-switch-on");
    await screen(page,"phone-switch-repaired");
    await system.locator("#update-background-choice").focus();
    await page.keyboard.press("Space");
    await system.getByText(copy("OFF_TEXT"),{exact:true}).waitFor();
    await screen(page,"phone-switch-off");
    for(const stateName of ['INVALID_VERSION_TEXT','FOLDER_TEXT']) {
      f.state.settings={...preference(stateName==='INVALID_VERSION_TEXT',stateName!=='FOLDER_TEXT'),message:copy(stateName)};
      await page.reload();await system.getByText(copy(stateName),{exact:true}).waitFor();
      if(stateName==='FOLDER_TEXT') {
        f.state.failWrite=true;f.state.failStatus=409;
        await system.locator("label.system-switch:has(#update-background-choice)").click();
        await system.locator('#update-background-choice:not(:checked):not(:disabled)').waitFor({state:'attached'});
        await system.getByText(copy("SAVE_ERROR"),{exact:true}).waitFor();
        assert.equal(await system.getByRole("switch",{name:copy("SWITCH_LABEL")}).isChecked(),false);
        f.state.failWrite=false;
      }
      if(stateName==='FOLDER_TEXT') {
        // Reload gives the initial repair guidance; the failed save was tested above.
        await page.reload();await system.getByText(copy(stateName),{exact:true}).waitFor();
      }
      await screen(page,`phone-${stateName.toLowerCase()}`,true);
    }
    f.state.guest=true;await page.reload();
    await system.locator("#runtime-update").waitFor({state:"hidden"});
    assert.deepEqual(f.requestFailures,[]);
    await page.close();
  } finally {await browser.close();await f.close();}
});

test("the update switch tells an owner who signed in with a wallet to use the passkey", async () => {
  const f=await fixture();const browser=await chromium.launch(productSmokeLaunchOptions());
  try {
    const page=await browser.newPage({viewport:{width:390,height:844}});
    await page.goto(f.baseUrl+'/fixture?settings=about');
    const system=page.frameLocator('#system-frame');
    await system.getByRole('switch',{name:copy('SWITCH_LABEL')}).waitFor();
    f.state.failWrite=true;f.state.failStatus=403;
    for(const [answer,shown] of [["Sign in with your passkey to do this.","Sign in with your passkey to do this."],
      ["Ask an admin of this Home to change this.","Sign in as an admin of this Home, then open This Home again from Search."]]) {
      f.state.failText=answer;
      await system.locator("label.system-switch:has(#update-background-choice)").click();
      await system.getByText(shown,{exact:true}).waitFor({timeout:8000});
      await system.locator('#update-background-choice:not(:disabled)').waitFor({state:'attached'});
      assert.equal(await system.getByRole('switch',{name:copy('SWITCH_LABEL')}).isChecked(),true,'nothing changed');
    }
    await page.close();
  } finally {await browser.close();await f.close();}
});

test("System keeps repair paths and commands out of the setting hint", async () => {
  const f=await fixture();const browser=await chromium.launch(productSmokeLaunchOptions());
  try {
    const page=await browser.newPage({viewport:{width:390,height:844}});
    for(const stateName of ['FOLDER_TEXT','UNREADABLE_TEXT','INVALID_VERSION_TEXT']) {
      f.state.settings={...preference(false,false),message:copy(stateName)};
      await page.goto(f.baseUrl+'/fixture?settings=about');
      const system=page.frameLocator('#system-frame');
      await system.getByRole('switch',{name:copy('SWITCH_LABEL')}).waitFor();
      const hint=await system.locator('#update-background-message').innerText();
      assert.ok(hint.trim(),stateName+' keeps a next step');
      if(stateName==='FOLDER_TEXT') assert.match(hint,/free disk space/,'folder failure keeps the common repair on screen');
      assert.doesNotMatch(hint,/Local\/|notice\.json|\.notice\.lock|elastos update/);
      if(stateName!=='UNREADABLE_TEXT')assert.match(hint,/Home's log/,'the helper can find the repair steps');
    }
    await page.close();
  } finally {await browser.close();await f.close();}
});


test("System preserves failed-update feedback when the installed version is unreadable", async () => {
  const f=await fixture();let browser;
  try {
    browser=await chromium.launch(productSmokeLaunchOptions());
    f.state.settings={...preference(false),message:copy("INVALID_VERSION_TEXT")};
    f.state.updateController={phase:"failed",message:"Home could not finish the update. Open This Home again to check its status."};
    const page=await browser.newPage({viewport:{width:390,height:844}});
    await page.goto(f.baseUrl+"/fixture?settings=about");
    const system=page.frameLocator("#system-frame");
    await system.locator("#update-background-message").getByText(copy("INVALID_VERSION_TEXT"),{exact:true}).waitFor();
    assert.equal(await system.locator("#runtime-update-status").textContent(),f.state.updateController.message,
      "drawing the background setting keeps the failed-update message visible");
    f.state.failWrite=true;f.state.failStatus=409;
    await system.locator("label.system-switch:has(#update-background-choice)").click();
    await system.locator('#update-background-message').getByText(copy('SAVE_ERROR'),{exact:true}).waitFor();
    assert.equal(await system.locator("#runtime-update-status").textContent(),f.state.updateController.message,
      "a failed setting save keeps the controller failure instead of replacing it with version repair text");
    assert.deepEqual(f.requestFailures,[]);
    await page.close();
  } finally {await browser?.close();await f.close();}
});
