import assert from "node:assert/strict";
import test from "node:test";
import { foundAction, foundApps, installFoundApp, readFoundApps, removeInstalledApp } from "./found-apps.js";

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
  assert.equal(sent.url, "/api/apps/marketplace/capsules/install");
  assert.deepEqual(JSON.parse(sent.body), row.announcement);
  assert.equal(sent.headers["x-elastos-home-token"], "t");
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
