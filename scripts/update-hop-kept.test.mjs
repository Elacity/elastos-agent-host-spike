// The questions of lib/update-hop-kept.mjs against a stand-in for Home that can lose one thing.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { BROWSER_MACHINES, keptByUpdates, NOT_OFFERED } from "./lib/update-hop-kept.mjs";

const HOST = "api.coingecko.com";
// The sentence that Home writes when its list does not name the address, read from the code that writes it.
const [, REFUSAL] = /fn refusal_text\([^)]*\) -> String \{\s*format!\(\s*"([^"]+)"/.exec(
  readFileSync(new URL("../elastos/crates/elastos-server/src/carrier_www.rs", import.meta.url), "utf8"));
const NOT_CONFIGURED = "wallet price source is not configured; use a typed oracle/provider source";

const source = (path) => readFileSync(new URL("../elastos/crates/elastos-server/src/" + path, import.meta.url), "utf8");

/** A Home: `lose` is what is gone from the first step after `before` on, or wrong from the start. */
function home(lose = "", hasBrowser = true) {
  const at = { version: 2, contact: null, prices: null, internet: null, connector: null, hosts: [], notice: false, messages: [], step: 0, waits: { "never finishes": 1e9, "another document": 0 }[lose] ?? 1 };
  const gone = (name) => lose === name && at.step > 0;
  const contacts = () => !at.contact || gone("contact") ? [] : [{ contact_id: gone("contact changed") || at.version === 3 && lose === "contact changed later" ? "two" : "one",
    display_name: gone("contact name") ? "Unknown" : "Friend", conversation_id: "direct:1", relationship: "connected", can_message: true },
  ...(gone("contact twice") ? [{ display_name: "Other" }] : [])];
  // People's page is in the published release alone.
  const page = (answer) => (body) => { assert.equal(at.version, 2, "this source has no page of People"); return answer(body); };
  const answers = {
    "people/contacts/request": page(({ profile_id }) => { at.contact = profile_id; return { status: "requested" }; }),
    "people/summary": page(() => ({ people: { contacts: contacts() } })),
    "../wallet/prices?request_access=true": () => at.prices !== "yes" || gone("prices")
      ? { unavailable: true, note: NOT_CONFIGURED, asks: at.prices ??= "asked" }
      : at.version === 3 && (!at.hosts.includes(HOST) || at.step > 1 && lose === "address")
        ? { unavailable: true, note: REFUSAL.replace("{}", HOST) } : { unavailable: false },
    "browser/open": () => at.version === 3 && at.waits-- > 0 ? [403, { code: "browser_update_finishing" }]
      : at.internet === "yes" && !gone("internet") ? [400, { message: "invalid Browser instance binding" }]
      : (at.internet ??= "asked", [403, { code: "browser_internet_grant_required" }]),
    "browser/internet": () => at.internet === "yes" ? { status: "granted", request_id: "b1",
      request: { grant_id: gone("new grant") || at.step > 1 && lose === "renewed twice" ? "g2" : at.version === 3 ? "g3" : "g1", issued_at: gone("new answer") ? 9 : 5 } }
      : { status: "requested", request: { request_id: "b1" } },
    "wallet-walletconnect/internet": (body) => {
      if (body) at.connector = "requested";
      return { status: gone("no") ? "granted" : at.connector, request: { id: "w1" } };
    },
    "wallet-walletconnect/relay-admission": () => gone("no") ? { token: "admitted" } : [403, { error: "walletconnect_internet_off" }],
    "wallet/web-access": (body) => {
      if (body) { assert.equal(body.step_up_token, "proof:web-access.allow"); at.hosts.push(...body.hosts); at.notice = false; }
      const asked = lose === "wider question" ? [HOST, "example.com"] : [HOST];
      return { can_allow: true, needs: asked.filter((host) => !at.hosts.includes(host)).map((host) => ({ host, purpose: "prices" })) };
    },
    "inbox/actions": ({ action_id, step_up_token }) => {
      if (action_id === "browser-internet-allow:b1" && step_up_token === "proof:browser.internet.grant") at.internet = "yes";
      else if (action_id === "wallet-price-http-approve:coingecko") at.prices = "yes";
      else if (action_id === "walletconnect-internet-deny:w1") at.connector = "refused";
      else return [400, {}];
      return {};
    },
    "inbox/summary": () => ({ notifications: { entries: [
      ...(at.prices === "asked" ? ["external_http_request"] : []), ...(at.internet === "asked" ? ["browser_internet_request"] : []),
      ...(at.connector === "requested" || gone("asked again") ? ["walletconnect_internet_request"] : []),
      ...(at.notice && lose !== "no notice" ? ["web_access_notice"] : []), "contact_accepted"].map((kind) => ({ id: kind, kind })) } }),
    "chat-room/direct/messages/send": ({ text }) => {
      const [what, id, link] = text.split(" ");
      if (what === "Document") assert.equal(link, "elastos://made");
      at.messages.push({ direction: "outgoing", text, delivery_state: "receipt_settled" }, { direction: "incoming", delivery_state: "received",
        text: what === "Document" ? `Received ${id} ${lose === "another document" ? "e" : "d"}` : text.replace("Question", "Answer") });
      return { status: "pending" };
    },
    "chat-room/direct/conversations/direct%3A1/messages": () => ({ messages: at.messages }),
  };
  const request = async (path, token, body) => {
    assert.equal(token, { "../wallet": "wallet", people: "people", inbox: "inbox", browser: "browser", wallet: "wallet",
      "wallet-walletconnect": "wallet-walletconnect", "chat-room": "chat-room" }[path.startsWith("../") ? "../wallet" : path.split("/")[0]]);
    const said = answers[path](body);
    return Array.isArray(said) ? { status: said[0], body: said[1] } : { status: 200, body: said };
  };
  // An app that Home draws itself has no token, and Home's own page asks for what is on its screen.
  const launch = async (app) => {
    assert(app !== "browser" || hasBrowser, "the journey opened Browser where Home has none");
    return app === "people" && at.version === 3 && lose !== "still a page" ? { opening: "people-7" } : app;
  };
  launch.refused = async (app) => {
    assert.equal(app, "browser");
    return hasBrowser || gone("the answer about Browser") ? { status: 200, opened: true }
      : lose === "another refusal" ? { status: 502 } : { status: 404, error: NOT_OFFERED };
  };
  launch.home = async (path) => {
    assert.equal(at.version, 3);
    const said = { "/api/apps/home/summary": { people: { contacts: contacts() } },
      "/api/apps/home/frame?app=people-7": { revision: 4, nodes: lose === "empty screen" ? [] : [
        { kind: "heading", spans: [{ text: `Contacts (${lose === "one more on the screen" ? 2 : contacts().length})` }] },
        ...contacts().map((row) => ({ kind: "button", spans: [{ text: `${lose === "no name on the screen" ? "Somebody" : row.display_name}, connected` }] }))] } }[path];
    assert(said, path);
    return { ok: true, status: 200, body: said };
  };
  return { at, launch, request, page: { evaluate: async (_, { operation }) => "proof:" + operation } };
}

async function journey(lose = "", machine = "linux-arm64") {
  const folder = mkdtempSync(join(tmpdir(), "update-hop-kept-"));
  try {
    writeFileSync(join(folder, "person.json"), JSON.stringify({ name: "Friend", profile_id: "did:key:zfriend" }));
    const { at, launch, request, page } = home(lose, BROWSER_MACHINES.includes(machine));
    const kept = keptByUpdates({ page, folder, request, machine, patience: ["never finishes", "another document"].includes(lose) || /^contact|screen$/.test(lose) ? 0 : 1 });
    const rows = [await kept.check("before", launch)];
    at.step += 1;
    rows.push(await kept.check("rollback", launch));
    Object.assign(at, { version: 3, notice: true });
    rows.push(await kept.check("cutover", launch));
    at.step += 1;
    rows.push(await kept.check("undo", launch));
    return { at, rows, message: await kept.message(launch, { link: "elastos://made", sha256: "d" }), contact: kept.contact };
  } finally {
    rmSync(folder, { recursive: true });
  }
}

test("the contact and every answer to an app are the same after each step", async () => {
  const { at, rows, message, contact } = await journey();
  assert.equal(contact, "Friend");
  for (const row of rows) assert.deepEqual(row, rows[0]);
  assert.match(rows[0].contact_sha256, /^[0-9a-f]{64}$/);
  assert.deepEqual([at.contact, at.hosts, message], ["did:key:zfriend", [HOST], { delivered: true, answered: true, document_received: true }]);
});

for (const [lose, said] of Object.entries({
  contact: /^Error: Home lost the contact at rollback/,
  "contact name": /^Error: Home lost the contact at rollback/,
  "contact changed": /^Error: Home changed the contact at rollback$/,
  "contact twice": /^Error: People shows more than the one contact at rollback/,
  "contact changed later": /^Error: Home changed the contact at cutover$/,
  "still a page": /^Error: Home did not open People as an app of its own at cutover/,
  "empty screen": /^Error: Home lost the contact at cutover/,
  "no name on the screen": /^Error: Home lost the contact at cutover/,
  "one more on the screen": /^Error: Home lost the contact at cutover/,
  internet: /^Error: Home lost the person's yes to the internet for Browser at rollback/,
  "new grant": /^Error: Home lost the person's yes to the internet for Browser at rollback/,
  "renewed twice": /^Error: Home lost the person's yes to the internet for Browser at undo/,
  "new answer": /^Error: Home shows another yes for Browser than the person gave at rollback$/,
  "never finishes": /^Error: Browser still waited for the update at cutover within 0s$/,
  prices: /^Error: Home lost the person's yes to prices for Wallet at rollback/,
  address: /^Error: Home lost the person's yes to prices for Wallet at undo/,
  no: /^Error: Home lost the person's no to Wallet's connection at rollback/,
  "asked again": /^Error: Home asks the person again at rollback, seen \["walletconnect_internet_request"\]$/,
  "no notice": /^Error: Inbox does not say once that apps wait/,
  "another document": /^Error: The contact did not get the document that was published before the update within 0s$/,
  "wider question": /^Error: Wallet does not ask for exactly the address of its prices/,
})) {
  test(`a Home with this fault is named: ${lose}`, async () => {
    await assert.rejects(journey(lose), said);
  });
}

test("the machines with Browser, and Home's answer on the others, are the ones that Home names", () => {
  const [, named] = /fn browser_available\(platform: &str\) -> bool \{\s*matches!\(platform, ([^)]+)\)/.exec(source("setup/browser_config.rs"));
  assert.deepEqual(named.split("|").map((name) => JSON.parse(name)).sort(), [...BROWSER_MACHINES].sort());
  assert(source("api/gateway_home_runtime.rs").includes(`"error": "${NOT_OFFERED}"`));
});

test("where Home has no Browser it says so at each step, and the other answers are compared", async () => {
  const { at, rows } = await journey("", "linux-x64");
  for (const row of rows) assert.deepEqual(row, { ...rows[0], app_yes_works: true, app_no_refuses: true, browser_offered: false });
  assert.deepEqual([at.prices, at.connector, at.internet, at.hosts], ["yes", "refused", null, [HOST]]);
  assert.equal((await journey()).rows[0].browser_offered, true);
});

for (const [lose, said] of Object.entries({
  "another refusal": /^Error: Home did not say at before that it has no Browser on this machine, seen \{"status":502\}$/,
  "the answer about Browser": /^Error: Home did not say at rollback that it has no Browser on this machine/,
  prices: /^Error: Home lost the person's yes to prices for Wallet at rollback/,
  address: /^Error: Home lost the person's yes to prices for Wallet at undo/,
  no: /^Error: Home lost the person's no to Wallet's connection at rollback/,
  "asked again": /^Error: Home asks the person again at rollback/,
})) {
  test(`a Home without Browser and with this fault is named: ${lose}`, async () => {
    await assert.rejects(journey(lose, "linux-x64"), said);
  });
}
