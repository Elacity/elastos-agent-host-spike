import assert from "node:assert/strict";
import test from "node:test";
import { bindConnection } from "../capsules/system/browser/connection-section.js";

const MODULE = { bundle_cid: "bafy-one", name: "Quiet Line", publisher_did: "did:key:z6MkpublisherOfTheModule" };
const VIEW = { supported: true, in_use: null, chosen: null, restart_needed: false, problem: null, modules: [MODULE] };

function panel(view) {
  const choice = { options: [], replaceChildren(...options) { this.options = options; } };
  const save = {}, remove = {}, now = {}, problem = {}, warning = {}, status = {};
  const fields = { select: choice, "[data-connection=save]": save, "[data-connection=remove]": remove, "[data-connection=now]": now, "[data-connection=problem]": problem,
    "[data-connection=warning]": warning, "[role=status]": status };
  const section = { hidden: true, querySelector: (key) => fields[key] };
  const document = { querySelector: () => section, createElement: () => ({}) };
  const api = { view, posts: [], approvals: [] };
  const load = bindConnection(document, async (path, init) => {
    if (api.error) throw Object.assign(new Error(), api.error);
    if (path === "/api/apps/system/connection/remove") {
      const { bundle_cid } = JSON.parse(init.body);
      return { ...api.view, chosen: null, modules: api.view.modules.filter((entry) => entry.bundle_cid !== bundle_cid) };
    }
    assert.equal(path, "/api/apps/system/connection");
    if (init.method === "POST") {
      const change = JSON.parse(init.body);
      api.posts.push(change);
      api.view = { ...api.view, chosen: change.bundle_cid, restart_needed: change.bundle_cid !== view.chosen };
    }
    return api.view;
  }, (extra) => ({ ...extra }), async (operation, intent) => {
    api.approvals.push([operation, intent]);
    return "proof";
  });
  return { section, choice, save, remove, now, problem, warning, status, api, load };
}

test("the owner chooses a module with the passkey and goes back without one", async () => {
  const { section, choice, save, now, warning, status, api, load } = panel(VIEW);
  await load();
  assert.equal(section.hidden, false);
  assert.equal(now.textContent, "Built-in connection");
  assert.deepEqual(choice.options.map((option) => option.textContent),
    ["Built-in connection", "Quiet Line (publisher z6MkpublisherOfT…)"]);
  assert.equal(save.disabled, true);
  assert.equal(warning.hidden, true);
  choice.value = MODULE.bundle_cid;
  choice.onchange();
  assert.equal(save.disabled, false);
  assert.equal(warning.hidden, false);
  await save.onclick();
  assert.deepEqual(api.approvals, [["system.connection.set", { bundle_cid: MODULE.bundle_cid }]]);
  assert.deepEqual(api.posts, [{ bundle_cid: MODULE.bundle_cid, step_up_token: "proof" }]);
  assert.equal(status.textContent, "Restart Home to use your choice.");
  assert.equal(now.textContent, "Built-in connection");
  choice.value = "";
  choice.onchange();
  await save.onclick();
  assert.equal(status.textContent, "");
  assert.equal(api.approvals.length, 1);
  assert.deepEqual(api.posts[1], { bundle_cid: null, step_up_token: "" });
});

test("a module that is not in use is named with its reason, and the way back is open", async () => {
  const view = { ...VIEW, chosen: "bafy-gone", problem: "The file changed.", modules: [] };
  const { choice, save, now, problem, api, load } = panel(view);
  await load();
  assert.equal(now.textContent, "Not connected");
  assert.equal(problem.hidden, false);
  assert.match(problem.textContent, /^The file changed\. .*choose the built-in connection and restart Home\.$/);
  assert.equal(choice.options[1].textContent, "A module that is no longer approved");
  choice.value = "";
  choice.onchange();
  assert.equal(save.disabled, false);
  await save.onclick();
  assert.equal(api.posts[0].bundle_cid, null);
  assert.doesNotMatch(problem.textContent, /choose the built-in/);
});

test("the owner removes a module, which needs no passkey", async () => {
  const { choice, remove, now, api, load } = panel({ ...VIEW, chosen: MODULE.bundle_cid, in_use: MODULE.bundle_cid });
  await load();
  assert.equal(remove.hidden, false);
  assert.match(now.textContent, /^Quiet Line/);
  await remove.onclick();
  assert.deepEqual(choice.options.map((option) => option.value), [""]);
  assert.equal(remove.hidden, true);
  assert.equal(api.approvals.length, 0);
});

test("the section stays away from people who may not choose, and shows Home's own refusal", async () => {
  const shown = panel(VIEW);
  shown.api.error = { status: 403, detail: "" };
  await shown.load();
  assert.equal(shown.section.hidden, true);
  shown.api.error = null;
  await shown.load();
  shown.choice.value = MODULE.bundle_cid;
  shown.api.error = { status: 409, detail: '{"error":"Approve this module in Inbox first."}' };
  await shown.save.onclick();
  assert.equal(shown.status.textContent, "Approve this module in Inbox first.");
  assert.equal(shown.save.disabled, false);
});

test("a program that cannot load modules offers none", async () => {
  const { choice, status, load } = panel({ ...VIEW, supported: false });
  await load();
  assert.equal(choice.options.length, 1);
  assert.equal(status.textContent, "The ElastOS program on this computer cannot load connection modules.");
});
