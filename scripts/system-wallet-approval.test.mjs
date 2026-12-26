import test from "node:test";
import assert from "node:assert/strict";
import { chromium, jsonResponse, makeAppearanceRecord, makeSystemSummary, startSystemFixtureServer } from "./system-uiux-fixture.mjs";

test("System wallet sessions approve the exact Guest and Community choices before writing", async () => {
  let walletSession = true, role = "admin", enabled = false, mode = "hidden";
  const writes = [];
  const server = await startSystemFixtureServer({
    title: "Wallet session approvals",
    hostScript: `window.approvals = []; window.refuseApproval = false;
      window.addEventListener("message", event => {
        if (event.source !== document.querySelector("iframe").contentWindow || event.data?.type !== "elastos.home.passkey-step-up.request/v1") return;
        window.approvals.push(event.data);
        event.source.postMessage({type:"elastos.home.passkey-step-up.result/v1", requestId:event.data.requestId,
          ...(window.refuseApproval ? {error:"Passkey verification cancelled."} : {stepUpToken:"exact-choice-approval"})}, "*");
      });`,
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        const summary = makeSystemSummary(makeAppearanceRecord(), {proofBindingId: walletSession ? "proof:signin-wallet:one" : "proof:passkey:one"});
        summary.access = {...summary.access, role, guest_registration_enabled:enabled};
        jsonResponse(response, summary); return true;
      }
      if (url.pathname === "/api/apps/system/community") {
        jsonResponse(response, {schema:"elastos.community-membership/v1", configured:true, joined:true}); return true;
      }
      if (url.pathname === "/api/apps/system/community/presence" || url.pathname === "/api/apps/system/access/guest-registration") {
        if (request.method === "POST") {
          let raw = ""; for await (const chunk of request) raw += chunk;
          const body = JSON.parse(raw);
          writes.push({path:url.pathname, body, token:request.headers["x-elastos-step-up-token"], home:request.headers["x-elastos-home-token"]});
          if ("enabled" in body) enabled = body.enabled; else mode = body.mode;
        }
        jsonResponse(response, url.pathname.endsWith("presence")
          ? {schema:"elastos.community-presence/v1", configured:true, joined:true, community_presence:mode}
          : {role, guest_registration_enabled:enabled}); return true;
      }
      return false;
    },
  });
  const browser = await chromium.launch({headless:true});
  try {
    const page = await browser.newPage(); page.setDefaultTimeout(5000);
    async function open() {
      await page.goto(`${server.baseUrl}/fixture?settings=security`);
      const frame = await page.locator("#system-frame").elementHandle().then(h => h.contentFrame());
      await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="always"]').disabled);
      return frame;
    }
    let frame = await open();
    // The switch that a person sees. A forced press on the hidden box goes to where it stood a moment ago.
    const press = () => frame.locator("label:has(#guest-registration)").click();
    await press();
    await frame.waitForFunction(() => document.querySelector('[data-field="guest-registration-status"]').textContent === "Guest creation on.");
    assert.equal(writes.at(-1).token, "exact-choice-approval");
    assert.deepEqual(writes.at(-1).body, {enabled:true});
    assert.equal(writes.at(-1).home, "system-token");
    assert.deepEqual(await page.evaluate(() => window.approvals.map(a => [a.operation,a.request])), [["auth.account.guest-registration",{enabled:true}]]);
    for (const choice of ["always", "while_open", "hidden"]) {
      await frame.locator(`[data-presence-mode="${choice}"]`).click();
      await frame.waitForFunction(choice => document.querySelector(`[data-presence-mode="${choice}"]`).getAttribute("aria-checked") === "true" && !document.querySelector(`[data-presence-mode="${choice}"]`).disabled, choice);
      assert.deepEqual(writes.at(-1).body, {mode:choice});
      assert.equal(writes.at(-1).token, choice === "hidden" ? undefined : "exact-choice-approval");
    }
    assert.deepEqual(await page.evaluate(() => window.approvals.slice(1).map(a => [a.operation,a.request])), [
      ["community.presence.grant",{mode:"always"}], ["community.presence.grant",{mode:"while_open"}],
    ]);
    await page.evaluate(() => window.refuseApproval = true);
    const before = writes.length;
    // A refused choice restores the checkbox before Playwright can observe it.
    await press();
    await frame.waitForFunction(() => document.querySelector('[data-field="guest-registration-status"]').textContent === "Passkey verification cancelled." && !document.querySelector("#guest-registration").disabled);
    assert.equal(await frame.locator("#guest-registration").isChecked(), true);
    await frame.locator('[data-presence-mode="always"]').click();
    await frame.waitForFunction(() => document.querySelector('[data-field="community-presence-status"]').textContent === "Passkey verification cancelled." && !document.querySelector('[data-presence-mode="always"]').disabled);
    assert.equal(await frame.locator('[data-presence-mode="hidden"]').getAttribute("aria-checked"), "true");
    assert.equal(writes.length, before, "cancelled passkey approval sends neither write");
    role = "guest"; frame = await open();
    await frame.locator('[data-presence-mode="always"]').click();
    await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="always"]').disabled);
    assert.equal(writes.at(-1).token, "exact-choice-approval", "Guest approves his own presence");
    assert.equal(await frame.locator("#guest-registration").isDisabled(), true);
    role = "admin"; walletSession = false; frame = await open();
    await press();
    await frame.waitForFunction(() => !document.querySelector("#guest-registration").disabled);
    assert.equal(await frame.locator("#guest-registration").isChecked(), false);
    await frame.locator('[data-presence-mode="while_open"]').click();
    await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="while_open"]').disabled);
    assert.equal(writes.at(-1).token, undefined);
    assert.equal(await page.evaluate(() => window.approvals.length), 0, "passkey sessions keep their existing approval policy");
    await press();
    await frame.waitForFunction(() => document.querySelector('[data-field="guest-registration-status"]').textContent === "Guest creation on.");
    assert.equal(writes.at(-1).token, "exact-choice-approval");
    assert.deepEqual(await page.evaluate(() => window.approvals.map(a => [a.operation,a.request])), [["auth.account.guest-registration",{enabled:true}]],
      "letting more people in asks for the passkey in every session");
    assert.deepEqual(server.requestFailures, []);
  } finally { await browser.close(); await server.close(); }
});

test("the switch for new guests waits for Home, and an older answer does not undo what the person pressed", async (t) => {
  const deferred = () => { let release; const held = new Promise(done => { release = done; }); return { held, release }; };
  let enabled = false, reads = 0, drawn = 0, saves = 0, read = deferred(), save = deferred();
  const server = await startSystemFixtureServer({
    title: "Older answers",
    hostScript: `window.addEventListener("message", event => {
        if (event.data?.type !== "elastos.home.passkey-step-up.request/v1") return;
        event.source.postMessage({type:"elastos.home.passkey-step-up.result/v1", requestId:event.data.requestId, stepUpToken:"yes"}, "*");
      });`,
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        const summary = makeSystemSummary(makeAppearanceRecord(), {proofBindingId:"proof:passkey:one"});
        summary.access = {...summary.access, role:"admin", guest_registration_enabled:enabled};
        summary.runtime_update = {configured:true, available:false, message:"", controller:{phase:"idle"}};
        reads += 1; await read.held;
        jsonResponse(response, summary); return true;
      }
      // System asks this once it has drawn the summary.
      if (url.pathname === "/api/apps/system/community") {
        drawn += 1; jsonResponse(response, {schema:"elastos.community-membership/v1", configured:false, joined:false}); return true;
      }
      if (url.pathname !== "/api/apps/system/access/guest-registration") return false;
      let raw = ""; for await (const chunk of request) raw += chunk;
      saves += 1; await save.held;
      enabled = JSON.parse(raw).enabled;
      jsonResponse(response, {role:"admin", guest_registration_enabled:enabled}); return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({headless:true});
  t.after(() => browser.close());
  t.after(() => { read.release(); save.release(); });
  const page = await browser.newPage(); page.setDefaultTimeout(5000);
  await page.clock.install();
  await page.goto(`${server.baseUrl}/fixture?settings=security`);
  const frame = await page.locator("#system-frame").elementHandle().then(h => h.contentFrame());
  const guests = frame.locator("#guest-registration");
  const until = async (done) => { while (!t.signal.aborted && !done()) await new Promise(next => setTimeout(next, 20)); };
  const stands = () => guests.evaluate(node => [node.checked, node.disabled]);
  // A Home with updates set up, as every normal one, is read every five seconds.
  const readAgain = async () => { const before = reads; read = deferred(); await page.clock.fastForward(5000); await until(() => reads > before); };
  const answer = async () => { const before = drawn; read.release(); await until(() => drawn > before); };

  await until(() => reads === 1);
  await frame.waitForFunction(() => document.querySelector("#guest-registration").disabled);
  await answer();
  assert.deepEqual(await stands(), [false, false]);

  // Read before the press, answered while Home still works on it.
  await readAgain();
  await frame.locator("label:has(#guest-registration)").click();
  await until(() => saves === 1);
  await answer();
  assert.deepEqual(await stands(), [true, true], "the switch stands as the person left it, and waits");

  // Read before the change is saved, answered after it.
  await readAgain();
  save.release();
  await frame.getByText("Guest creation on.", {exact:true}).waitFor();
  await answer();
  assert.deepEqual(await stands(), [true, false]);
  assert.deepEqual(server.requestFailures, []);
});

test("an older answer does not undo a choice for Community", async (t) => {
  const deferred = () => { let release; const held = new Promise(done => { release = done; }); return { held, release }; };
  const home = { community: {joined:true}, presence: {community_presence:"hidden"} }, reads = {community:0, presence:0}, saves = {community:0, presence:0};
  const read = {}, save = {community:deferred(), presence:deferred()};
  const server = await startSystemFixtureServer({
    title: "Older answers for Community", hostScript: "",
    async onApiRequest({ request, response, url }) {
      if (url.pathname === "/api/apps/system/summary") {
        const summary = makeSystemSummary(makeAppearanceRecord(), {proofBindingId:"proof:passkey:one"});
        summary.access = {...summary.access, role:"admin"};
        summary.runtime_update = {configured:true, available:false, message:"", controller:{phase:"idle"}};
        jsonResponse(response, summary); return true;
      }
      const name = {"/api/apps/system/community":"community", "/api/apps/system/community/presence":"presence"}[url.pathname];
      if (!name) return false;
      const answer = () => ({schema: name === "community" ? "elastos.community-membership/v1" : "elastos.community-presence/v1", configured:true, joined:true, ...home[name]});
      if (request.method === "POST") {
        let raw = ""; for await (const chunk of request) raw += chunk;
        saves[name] += 1; await save[name].held;
        const body = JSON.parse(raw);
        Object.assign(home[name], name === "community" ? {joined:body.joined} : {community_presence:body.mode});
        jsonResponse(response, home.unreadable ? {} : answer()); return true;
      }
      const old = answer();
      reads[name] += 1; await read[name]?.held;
      jsonResponse(response, old); return true;
    },
  });
  t.after(() => server.close());
  const browser = await chromium.launch({headless:true});
  t.after(() => browser.close());
  t.after(() => { for (const one of [...Object.values(read), ...Object.values(save)]) one.release(); });
  const page = await browser.newPage(); page.setDefaultTimeout(5000);
  await page.clock.install();
  await page.goto(`${server.baseUrl}/fixture?settings=security`);
  const frame = await page.locator("#system-frame").elementHandle().then(h => h.contentFrame());
  const until = async (done) => { while (!t.signal.aborted && !done()) await new Promise(next => setTimeout(next, 20)); };
  const parts = {
    presence: { button: frame.locator('[data-presence-mode="while_open"]'), stands: node => [node.getAttribute("aria-checked"), node.disabled], waits: ["true", true], done: ["true", false] },
    // Its button says nothing new before Home has answered, so here the older answer comes last.
    community: { button: frame.locator("#community-toggle"), stands: node => [node.textContent, node.disabled], done: ["Rejoin Community", false] },
  };
  await frame.waitForFunction(() => !document.querySelector('[data-presence-mode="while_open"]').disabled && !document.querySelector("#community-toggle").disabled);
  for (const [name, { button, stands, waits, done }] of Object.entries(parts)) {
    const readAgain = async () => { const before = reads[name]; read[name] = deferred(); await page.clock.fastForward(5000); await until(() => reads[name] > before); };
    const answered = async () => { const over = page.waitForResponse(response => response.request().method() === "GET" && response.url().endsWith(name)); read[name].release(); await (await over).finished();
      await button.evaluate(() => new Promise(next => { const channel = new MessageChannel(); channel.port1.onmessage = next; channel.port2.postMessage(0); })); };
    await readAgain();
    await button.click();
    await until(() => saves[name] === 1);
    if (waits) {
      await answered();
      assert.deepEqual(await button.evaluate(stands), waits, `${name}: it stands as the person left it, and waits`);
    }
    save[name].release();
    await frame.waitForFunction(([name, text]) => (name === "community" ? document.querySelector("#community-toggle").textContent === text && !document.querySelector("#community-toggle").disabled
      : !document.querySelector('[data-presence-mode="while_open"]').disabled), [name, done[0]]);
    if (!waits) await answered();
    assert.deepEqual(await button.evaluate(stands), done, name);
  }
  // An answer that cannot be read ends the change as well. The next press counts.
  home.unreadable = true;
  await frame.locator('[data-presence-mode="always"]').click();
  await frame.getByText("Community setting is unavailable.", {exact:true}).waitFor();
  home.unreadable = false;
  await frame.locator('[data-presence-mode="always"]').click();
  await until(() => saves.presence === 3);
  assert.deepEqual(server.requestFailures, []);
});
