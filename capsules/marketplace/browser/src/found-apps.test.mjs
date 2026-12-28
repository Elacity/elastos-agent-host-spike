import assert from "node:assert/strict";
import test from "node:test";
import { askForPublisher, foundAction, foundApps, installFoundApp, readFoundApps, removeInstalledApp } from "./found-apps.js";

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
