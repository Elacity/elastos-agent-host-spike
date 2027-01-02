import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { bindIdentityKey } from "../capsules/home/browser/settings/identity-key-section.js";
import { readInvite } from "../capsules/home/browser/home-invite.js";

const PATH = "/api/apps/system/identity-key";
const VIEW = { has_profile: true, renewal_file_kept: false, exchanges: 0, can_be_exchanged: true, digits: null, contacts: [] };
const digest = (text) => createHash("sha256").update(text).digest("hex");
const chosen = (text) => [{ text: async () => text }];

function panel(view, answers = {}) {
  const parts = new Map(), status = { textContent: "" };
  const section = {
    hidden: true,
    querySelector(key) {
      if (key === "[role=status]") return status;
      const name = /^\[data-identity-key=(.+)\]$/.exec(key)[1];
      if (!parts.has(name)) parts.set(name, { hidden: ["making", "exchange", "after"].includes(name), textContent: "" });
      return parts.get(name);
    },
  };
  const api = { view, posts: [], approvals: [], saved: [], error: null };
  const load = bindIdentityKey({ querySelector: () => section }, async (path, init) => {
    if (api.error) throw Object.assign(new Error("no"), api.error);
    if (init.method !== "POST") return api.view;
    const body = JSON.parse(init.body);
    api.posts.push([path, body]);
    if (path === `${PATH}/file`) return { file: body.after_exchange ? "next" : "first" };
    return answers[path](body, api);
  }, (extra) => ({ ...extra }), async (operation, intent) => {
    if (api.no) throw new Error(api.no);
    api.approvals.push([operation, intent]);
    return "proof";
  }, (name, text) => api.saved.push([name, text]));
  const part = (name) => parts.get(name);
  const choose = async (name, text) => {
    part(name).files = text === null ? [] : chosen(text);
    await part(name).onchange();
  };
  return { section, part, choose, status, api, load };
}

test("a renewal file counts only after the person gave it back", async () => {
  const kept = { ...VIEW, renewal_file_kept: true };
  const { section, part, choose, status, api, load } = panel(VIEW, { [`${PATH}/keep`]: () => kept });
  await load();
  assert.equal(section.hidden, false);
  assert.match(part("state").textContent, /no renewal file yet/);
  await part("make").onclick();
  assert.deepEqual(api.saved, [["elastos-renewal-file.json", "first"]]);
  assert.equal(part("making").hidden, false);
  assert.match(part("state").textContent, /no renewal file yet/);
  // Nothing chosen is no answer.
  await choose("keep-file", null);
  assert.equal(api.approvals.length, 0);
  await choose("keep-file", "first");
  assert.deepEqual(api.approvals, [["system.identity_key.keep_file", { file: digest("first") }]]);
  assert.deepEqual(api.posts.at(-1), [`${PATH}/keep`, { file: "first", step_up_token: "proof" }]);
  assert.match(part("state").textContent, /You have a renewal file/);
  assert.equal(part("making").hidden, true);
  assert.equal(part("make").hidden, true);
  assert.match(status.textContent, /tells your contacts/);
});

test("the exchange needs both files, and a refusal keeps what was chosen", async () => {
  let refuse = true;
  const done = { ...VIEW, renewal_file_kept: true, exchanges: 1, digits: "1111 2222 3333 4444 5555 6666",
    contacts: [{ name: "Bo", confirmed: true }, { name: "Cy", confirmed: null }] };
  const { part, choose, status, api, load } = panel({ ...VIEW, renewal_file_kept: true }, {
    [PATH]: () => {
      if (refuse) throw Object.assign(new Error("409"), { status: 409, detail: JSON.stringify({ error: "This is not the renewal file that your contacts know." }) });
      return done;
    },
  });
  await load();
  assert.equal(part("after").hidden, true);
  part("begin").onclick();
  assert.equal(part("exchange").hidden, false);
  assert.equal(part("without").hidden, true);
  assert.equal(part("now").disabled, true);
  await choose("this-file", "wrong");
  assert.equal(part("now").disabled, true);
  await part("next").onclick();
  await choose("next-file", "next");
  assert.equal(part("now").disabled, false);
  await part("now").onclick();
  assert.equal(status.textContent, "This is not the renewal file that your contacts know.");
  assert.equal(part("now").disabled, false, "both files are still chosen");
  refuse = false;
  await choose("this-file", "first");
  await part("now").onclick();
  assert.deepEqual(api.approvals.at(-1), ["system.identity_key.exchange", { file: digest("first"), next_file: digest("next") }]);
  assert.deepEqual(api.posts.at(-1), [PATH, { file: "first", next_file: "next", step_up_token: "proof" }]);
  assert.equal(part("exchange").hidden, true);
  assert.equal(part("after").hidden, false);
  assert.equal(part("digits").textContent, done.digits);
  // Home has not heard from Cy: that is not a yes.
  assert.equal(part("contacts").textContent, "Not confirmed yet: Cy");
  assert.match(status.textContent, /know your renewal file take .* the others ask you for your 24 digits/);
  part("begin").onclick();
  assert.equal(part("now").disabled, true, "used files are not kept for a second exchange");
});

test("without a renewal file the person reads what contacts have to do", async () => {
  const { part, choose, status, api, load } = panel(VIEW, { [PATH]: () => ({ ...VIEW, renewal_file_kept: true, exchanges: 1, digits: "1" }) });
  await load();
  part("begin").onclick();
  assert.equal(part("without").hidden, false);
  assert.equal(part("this-row").hidden, true);
  await part("next").onclick();
  await choose("next-file", "next");
  api.no = "Passkey verification was cancelled.";
  await part("now").onclick();
  assert.equal(status.textContent, api.no);
  assert.equal(api.posts.filter(([path]) => path === PATH).length, 0);
  api.no = null;
  await part("now").onclick();
  assert.deepEqual(api.approvals.at(-1)[1], { file: null, next_file: digest("next") });
  // Every contact waits now, so nothing says that all goes on as before.
  assert.match(status.textContent, /Each contact has to ask you for your 24 digits/);
  assert.doesNotMatch(status.textContent, /same person/);
});

test("a Home that cannot say keeps what stood there, and nobody without a passkey sees the part", async () => {
  const { section, part, status, api, load } = panel({ ...VIEW, renewal_file_kept: true });
  await load();
  api.error = { status: 503, detail: "" };
  await load();
  assert.equal(section.hidden, false);
  assert.match(part("state").textContent, /You have a renewal file/);
  assert.match(status.textContent, /did not answer/);
  api.error = { status: 403, detail: "" };
  await load();
  assert.equal(section.hidden, true);
});

test("the invite of somebody with a new key keeps both parts of the ID", () => {
  const id = "did:key:z6MkNew#z6MkFirst";
  const text = `Bo invites you to write to each other on Home.\nOpen People on your Home and paste this message:\n${id}`;
  assert.deepEqual(readInvite(text), { name: "Bo", id });
});
