import assert from "node:assert/strict";
import test from "node:test";
import {
  askForPublisher, foundAction, foundApps, installFoundApp, missingServices, readFoundApps, readMarket, removeInstalledApp,
  removeService, removeWebspace, servicesHere, webspacesHere,
} from "./found-apps.js";

const row = {
  bundle_cid: "bafynotes", name: "notes", version: "0.1.0", description: null,
  publisher_did: "did:key:zPublisher", publisher_fingerprint: "ab12-cd34", trust_state: "untrusted",
  install_state: "available", human_asks: "Read all of the acme-notes service.\nSave files in its own folder.",
  announcement: { payload: { name: "notes" }, signature: "s" },
};
const answer = (status, body) => async () => ({ ok: status === 200, status, json: async () => body });

test("a published app shows what it asks for and who published it", () => {
  const [app] = foundApps({ capsules: [row, { name: "no announcement", bundle_cid: "x" }, null] });
  assert.deepEqual(app.asks, ["Read all of the acme-notes service.", "Save files in its own folder."]);
  assert.equal(app.fingerprint, "ab12-cd34");
  assert.equal(app.trusted, false);
  assert.equal(app.description, "The publisher gave no description.");
  assert.equal(foundApps({ capsules: [row, null] }).length, 1);
  assert.deepEqual(foundApps({ capsules: [{ ...row, human_asks: "" }] })[0].asks, ["It asks for nothing."]);
  assert.deepEqual(foundApps({}), []);
});

test("two publishers can offer the very same files, and each offer keeps its own publisher", () => {
  const other = { ...row, publisher_did: "did:key:zOther", publisher_fingerprint: "ef56-7890", announcement: { signature: "o" } };
  const offers = foundApps({ capsules: [row, other] });
  assert.equal(new Set(offers.map((app) => app.id)).size, 2);
  const chosen = offers.find((app) => app.id === offers[1].id);
  assert.equal(chosen.fingerprint, "ef56-7890");
  assert.deepEqual(chosen.announcement, other.announcement);
});

test("the button says Install, Update or nothing", () => {
  const button = (install_state) => foundAction(foundApps({ capsules: [{ ...row, install_state }] })[0]);
  assert.equal(button("available"), "Install");
  assert.equal(button("update"), "Update");
  assert.equal(button("installed"), "");
});

test("Install sends the publisher's own announcement and waits for the owner", async () => {
  const [app] = foundApps({ capsules: [row] });
  let sent;
  const fetch = async (url, options) => {
    sent = { url, ...options };
    return { ok: false, status: 409, json: async () => ({ code: "publisher_trust_required" }) };
  };
  const waiting = await installFoundApp({ fetch, token: "t", app });
  assert.equal(waiting.waiting, true);
  // Only this page starts the install after the owner agrees.
  assert.match(waiting.message, /Keep Marketplace open\.$/);
  assert.equal(sent.url, "/api/apps/marketplace/capsules/install");
  assert.deepEqual(JSON.parse(sent.body), row.announcement);
  assert.equal(sent.headers["x-elastos-home-token"], "t");
});

test("an installed app asks Home again for the approval of its publisher", async () => {
  const app = { publisher_did: row.publisher_did, app_name: "notes", install_number: 3 };
  let sent;
  const fetch = async (url, options) => { sent = { url, ...options }; return { ok: true, status: 200, json: async () => ({ asked: "notes" }) }; };
  assert.deepEqual(await askForPublisher({ fetch, token: "t", app }),
    { done: true, message: "Home asks if you trust this publisher. The app opens again when you agree." });
  assert.equal(sent.url, "/api/apps/marketplace/capsules/ask-publisher");
  assert.deepEqual(JSON.parse(sent.body), { publisher_did: row.publisher_did, app_name: "notes" });
  assert.equal(sent.headers["x-elastos-home-token"], "t");
  for (const [status, words] of [[400, /could not ask/], [403, /Only the owner/]]) {
    const refused = await askForPublisher({ fetch: answer(status, {}), token: "t", app });
    assert.equal(refused.failed, true);
    assert.match(refused.message, words);
  }
});

test("a Home that has just started says that it is still looking", async () => {
  const read = (body) => readFoundApps({ fetch: answer(200, body), token: "t" });
  assert.deepEqual(await read({ capsules: [], looking: true }), { apps: [], looking: true });
  const found = await read({ capsules: [row], looking: false });
  assert.deepEqual([found.apps.length, found.looking], [1, false]);
  assert.equal((await read({ capsules: [] })).looking, false);
  // Nothing comes to a Home that has no way to other Homes.
  assert.equal((await read({ capsules: [], looking: true, other_homes: true })).looking, true);
  assert.equal((await read({ capsules: [], looking: true, other_homes: false })).looking, false);
});

test("every answer has a plain sentence, and a refusal never looks like success", async () => {
  const [app] = foundApps({ capsules: [row] });
  const done = await installFoundApp({ fetch: answer(200, {}), token: "t", app });
  assert.deepEqual(done, { done: true, message: "notes is installed." });
  for (const [status, body, words] of [
    [400, { code: "offer_ended" }, /^This app is no longer offered\.$/],
    [400, { code: "invalid_announcement" }, /not what its publisher announced/],
    [400, { code: "announcement_manifest_mismatch" }, /not what its publisher announced/],
    [400, { code: "installed_from_another_publisher" }, /from another publisher\. Remove that one first\./],
    [400, { code: "publisher_not_reached", message: null }, /may be offline/],
    [400, { code: "capsule_request_refused", message: "This app needs a helper program of its own. Home cannot install such apps yet." }, /helper program of its own/],
    [400, { code: "publisher_busy", message: null }, /is busy/],
    [400, { code: "transfer_failed", message: null }, /did not arrive completely/],
    [400, { code: "app_requires_bus_v2", message: null }, /older version of Home/],
    [400, { code: "resident_name_reserved", message: null }, /every name that starts with “home” or “wallet”/],
    [400, { code: "something_new", message: null }, /Something went wrong on this Home/],
    [400, { code: "something_new", message: "Get the app again from the publisher with the key ab12." }, /with the key ab12/],
    [403, {}, /Only the owner/],
  ]) {
    const refused = await installFoundApp({ fetch: answer(status, body), token: "t", app });
    assert.equal(refused.failed, true);
    assert.match(refused.message, words);
    assert.doesNotMatch(refused.message, /_|DID|network|Internet|Carrier/);
  }
  const kept = "The app is removed. A copy of it may still run.";
  assert.equal((await removeInstalledApp({ fetch: answer(200, { message: kept }), token: "t", app: {} })).message, kept);
  assert.equal((await removeInstalledApp({ fetch: answer(400, {}), token: "t", app: {} })).failed, true);
  await assert.rejects(readFoundApps({ fetch: answer(503, null), token: "t" }));
});

const NAME = "x-ab12cd34ef567890abcd-weather";
const offered = { ...row, bundle_cid: "bafyweather", name: "weather", human_asks: "It saves nothing.",
  service: { name: NAME }, install_state: "available" };
const here = { service: NAME, word: "weather", bundle_cid: "bafyweather", version: "0.1.0", publisher_did: "did:key:zPublisher",
  publisher_key: "ab12-cd34-ef56-7890", state: "running", words: ["It saves nothing."], saved_bytes: 10,
  used_by: [{ publisher_did: "did:key:zPublisher", app_name: "notes", install_number: 4 }] };

test("a service is offered as one, and waits for a yes without a button", async () => {
  const [service] = foundApps({ capsules: [offered] });
  assert.equal(service.service, NAME);
  assert.equal(foundAction(service), "Install");
  assert.equal(foundAction({ ...service, installState: "waiting" }), "");
  const asked = await installFoundApp({ fetch: answer(200, { service: "weather", waits: true }), token: "t", app: service });
  assert.deepEqual(asked, { done: true, asks: true, message: "Home asks you in Inbox if you want to use the service weather." });
  const updated = await installFoundApp({ fetch: answer(200, { service: "weather", waits: false }), token: "t", app: service });
  assert.equal(updated.message, "The service weather is up to date.");
  const trust = await installFoundApp({ fetch: answer(409, { code: "publisher_trust_required" }), token: "t", app: service });
  assert.match(trust.message, /The service comes when you agree/);
  for (const [body, told] of [
    [{ code: "offer_ended" }, "This service is no longer offered."],
    [{ code: "publisher_not_reached" }, "The service was not installed. Its publisher may be offline. Try again later."],
    [{ message: "The publisher withdrew this app. It was not installed." }, "The publisher withdrew this service. It was not installed."],
    [{}, "The service was not installed. Something went wrong on this Home. Try again later."],
  ]) {
    assert.deepEqual(await installFoundApp({ fetch: answer(400, body), token: "t", app: service }), { failed: true, message: told });
  }
});

test("an app names the services it still needs, with their offers", () => {
  const needs = [{ service: NAME, word: "weather", publisher_key: "ab12", here: false }, { service: "x-other", here: true }, null];
  const found = foundApps({ capsules: [{ ...row, needs }, offered] });
  const [missing, ...rest] = missingServices(found[0], found);
  assert.equal(missing.offer.cid, "bafyweather");
  assert.deepEqual(rest, []);
  assert.equal(missingServices(found[0], [found[0]])[0].offer, null);
  assert.deepEqual(missingServices(found[1], found), []);
});

test("a service on this Home says how it is, in a sentence", async () => {
  const said = (change) => servicesHere({ services: [{ ...here, ...change }] })[0].state;
  assert.equal(said({}), "It runs.");
  assert.equal(said({ update: "0.2.0" }), "It runs. Version 0.2.0 waits for your yes in Inbox.");
  assert.equal(said({ state: "waiting" }), "It waits for your yes in Inbox.");
  assert.match(said({ state: "withdrawn" }), /^Its publisher withdrew it\./);
  assert.equal(said({ state: "stopped", note: "It did not start." }), "It does not run now. It did not start.");
  assert.deepEqual(servicesHere({}), []);
  const market = await readMarket({ fetch: answer(200, { capsules: [row], services: [here, null] }), token: "t" });
  assert.deepEqual([market.apps.length, market.services.length], [1, 1]);
  await assert.rejects(readMarket({ fetch: answer(503, {}), token: "t" }));
});

test("removing a service names the apps that the page showed", async () => {
  const [service] = servicesHere({ services: [here] });
  let sent;
  const fetch = async (url, options) => {
    sent = { url, body: JSON.parse(options.body) };
    return { ok: true, status: 200, json: async () => ({ message: "The service is removed." }) };
  };
  const done = await removeService({ fetch, token: "t", service, deleteFiles: false });
  assert.equal(done.done, true);
  assert.equal(sent.url, "/api/apps/marketplace/capsules/remove-service");
  assert.deepEqual(sent.body, { service: NAME, bundle_cid: "bafyweather", delete_files: false, apps: here.used_by });
  const changed = await removeService({ fetch: answer(409, { code: "service_users_changed", error: "Your apps changed." }), token: "t", service });
  assert.deepEqual(changed, { failed: true, message: "Your apps changed." });
  const guest = await removeService({ fetch: answer(403, {}), token: "t", service });
  assert.match(guest.message, /Only the owner/);
});

test("an owner who signed in with a wallet reads to use the passkey, not that somebody else owns this Home", async () => {
  const [app] = foundApps({ capsules: [row] });
  const message = "Sign in with your passkey to do this.";
  const wallet = answer(403, { code: "passkey_sign_in", message });
  assert.deepEqual(await installFoundApp({ fetch: wallet, token: "t", app }), { failed: true, message });
  assert.deepEqual(await removeInstalledApp({ fetch: wallet, token: "t", app: {} }), { failed: true, message });
  assert.deepEqual(await askForPublisher({ fetch: wallet, token: "t", app: {} }), { failed: true, message });
  // A guest still reads who can do it, whatever else the refusal says.
  const guest = answer(403, { code: "guest_save_refused", message: "Guests cannot save on this Home." });
  assert.match((await installFoundApp({ fetch: guest, token: "t", app })).message, /^Only the owner/);
  assert.match((await removeInstalledApp({ fetch: guest, token: "t", app: {} })).message, /^Only the owner/);
  assert.match((await askForPublisher({ fetch: guest, token: "t", app: {} })).message, /^Only the owner/);
});

test("only a service made for this computer can come with the app", () => {
  const incompatible = "This service runs only on Linux.";
  const other = { ...offered, incompatible };
  const needs = [{ service: NAME, word: "weather", here: false }];
  const [app, service] = foundApps({ capsules: [{ ...row, needs }, other] });
  assert.equal(foundAction(service), "");
  assert.equal(foundAction(app), "");
  assert.equal(app.needs[0].incompatible, incompatible);
  assert.equal(missingServices(app, [service])[0].offer, null);
  const found = foundApps({ capsules: [{ ...row, needs }, other, { ...offered, bundle_cid: "local" }] });
  assert.equal(foundAction(found[0]), "Install");
  assert.equal(missingServices(found[0], found)[0].offer.cid, "local");
  const [ready] = foundApps({ capsules: [{ ...row, needs: [{ ...needs[0], here: true }] }, other] });
  assert.equal(foundAction(ready), "Install");
});

test("a WebSpace of somebody else is found, let in and ended like an app", async () => {
  const about = { schema: "elastos.webspace/v1", name: "readers.club", title: "Readers' Club", places: [] };
  const [club] = foundApps({ capsules: [{ ...row, name: "readers.club", webspace: { about } }] });
  assert.equal(club.webspace, "readers.club");
  assert.equal(foundApps({ capsules: [row] })[0].webspace, "");
  const here = await installFoundApp({ fetch: answer(200, { webspace: "readers.club" }), token: "t", app: club });
  assert.deepEqual(here, { done: true, message: "readers.club is here now. Open it in Library, under Spaces." });

  const market = await readMarket({ token: "t", fetch: answer(200, { capsules: [], webspaces: [
    { name: "readers.club", title: "Readers' Club", sha256: "ab", publisher_key: "ab12", state: "Open since now", words: ["Shelf"] },
    { name: "no file" }, null,
  ] }) });
  assert.equal(market.webspaces.length, 1);
  const [webspace] = market.webspaces;
  assert.deepEqual([webspace.title, webspace.state, webspace.words], ["Readers' Club", "Open since now", ["Shelf"]]);
  assert.deepEqual(webspacesHere({}), []);

  let sent;
  const fetch = async (url, options) => { sent = { url, ...options }; return answer(200, { message: "It is over." })(); };
  assert.deepEqual(await removeWebspace({ fetch, token: "t", webspace }), { done: true, message: "It is over." });
  assert.equal(sent.url, "/api/apps/marketplace/capsules/remove-webspace");
  // The page names the file it showed, so an old page ends no other one.
  assert.deepEqual(JSON.parse(sent.body), { name: "readers.club", sha256: "ab" });
  const other = await removeWebspace({ fetch: answer(409, { code: "webspace_changed", error: "Look again." }), token: "t", webspace });
  assert.deepEqual(other, { failed: true, message: "Look again." });
  const visitor = await removeWebspace({ fetch: answer(403, {}), token: "t", webspace });
  assert.match(visitor.message, /^Only the owner/);
});

test("a new version that only the publisher's list names is described by Home, in the person's language", (t) => {
  const again = say.again;
  t.after(() => { say.again = again; });
  say.again = (text) => `[${text}]`;
  const description = "You have 0.1.0. Update loads the new version.";
  const [listed, offered] = foundApps({ capsules: [
    { ...row, description, install_state: "update", announcement: { update: "news" } }, { ...row, description }] });
  assert.equal(foundAction(listed), "Update");
  assert.equal(listed.description, `[${description}]`);
  assert.equal(offered.description, description, "a publisher's own words stay as they are");
});
