import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const setup = read("capsules/home-gui/browser/shell-setup-sheet.js");
function functionSource(source, name) {
  const start = source.search(new RegExp(`(?:export )?(?:async )?function ${name}\\(`));
  assert(start >= 0, name);
  return source.slice(start, source.indexOf("\n}", start) + 2).replace(/^export /, "");
}

// Two wishes, of which one has no app on this Home, and the way past them.
function fixture() {
  const summary = { authority: { signed_in: true }, targets: ["people", "system"], identity: {
    profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "setup_required", reason: "recovery_kit_missing" },
  } };
  const f = { summary, opened: [], told: [], forgotten: 0, toasts: [], saves: 0, focused: "", saved: null, saveResult: true };
  const wish = (target) => ({ hidden: true, dataset: { setupWish: target }, querySelector: () => ({ firstChild: true }),
    focus() { f.focused = target; } });
  f.wishes = [wish("people"), wish("library")];
  f.sheet = { hidden: true, inert: true, setAttribute(name, value) { this[name] = value; } };
  f.layout = { firstWishDue: true, setupReminderDismissed: false };
  f.context = vm.createContext({
    PROFILE_READINESS_SCHEMA: "elastos.profile.readiness/v1", RECOVERY_READINESS_SCHEMA: "elastos.recovery.readiness/v1",
    SETUP_REMINDER_ID: "setup", SETUP_HOLD_TARGETS: new Set(["chat-room"]),
    shellState: { currentSummary: summary, shellLayoutState: f.layout }, sheet: f.sheet, wishes: f.wishes, recoveryActBusy: false,
    document: { querySelector: () => ({ focus() { f.focused = "menu"; } }) }, mountGlyph() {},
    targetById: (one, id) => one.targets.includes(id) ? { id } : null,
    forgetChromeNotification: () => { f.forgotten += 1; }, rememberChromeNotification: (entry) => f.told.push(entry),
    showHomeReminderToast: (...toast) => f.toasts.push(toast), saveShellLayoutState: () => { f.saved = { ...f.layout }; },
    openTarget: (id, options) => f.opened.push([id, options?.query]),
    openSystemRecoverySave: async () => { f.saves += 1; await f.saving; return f.saveResult; },
  });
  vm.runInContext(["typedReadinessStatus", "homeSetupStatus", "homeRecoveryStatus", "setupFinished", "homeSetupNeedsAct", "setupSheetOpen",
    "holdHomeSetupAct", "syncSetupSheet", "rememberSetupReminder", "endSetupSheet", "hideSetupSheet", "showSetupSheet", "openRecoveryAct"]
    .map((name) => functionSource(setup, name)).join("\n"), f.context);
  return f;
}

test("the question comes on the first desktop, with the wishes this Home can grant, and never again", () => {
  const f = fixture();
  f.context.syncSetupSheet(null, f.summary);
  assert.equal(f.sheet.hidden, false);
  assert.equal(f.sheet["aria-hidden"], "false");
  assert.deepEqual(f.wishes.map((wish) => wish.hidden), [false, true]);
  assert.equal(f.focused, "people");
  f.focused = "library";
  f.context.syncSetupSheet(f.summary, f.summary);
  assert.equal(f.focused, "library", "a routine refresh keeps focus where the person is");
  f.context.endSetupSheet();
  assert.equal(f.sheet.hidden, true);
  assert.equal(f.sheet.inert, true);
  assert.equal(f.focused, "menu");
  // An earlier Home reads the second one, so its list does not come back there either.
  assert.deepEqual(f.saved, { firstWishDue: false, setupReminderDismissed: true });
  for (const previous of [null, f.summary]) f.context.syncSetupSheet(previous, f.summary);
  assert.equal(f.sheet.hidden, true, "nothing brings an answered question back");
  assert(!read("capsules/home-gui/browser/shell-windows.js").includes("windowClosed"), "no app-close tracking");
  assert(read("capsules/home-gui/browser/shell-core.js").includes("firstWishDue: stored ? stored.firstWishDue === true : true"),
    "only somebody without a saved desktop is asked");
  assert(read("capsules/home-gui/browser/shell-keyboard.js").includes('!event.target?.closest?.("#setup-sheet")'),
    "Escape reaches the question on every Space");
  const gui = read("capsules/home-gui/browser/home-gui.js");
  const outside = gui.slice(gui.indexOf("assistantFaceActive() &&"), gui.indexOf("hideAssistantFace();", gui.indexOf("assistantFaceActive() &&")));
  assert(outside.includes('!event.target.closest("#setup-sheet")'), "answering does not close the Assistant");
});

test("an app that opens in another way answers the question, and nothing lies over it", () => {
  const f = fixture();
  f.context.syncSetupSheet(null, f.summary);
  assert.equal(f.context.holdHomeSetupAct("library"), false, "the app opens");
  assert.equal(f.sheet.hidden, true);
  assert.equal(f.saved.firstWishDue, false);
});

test("the kit stays a reminder until the person has its file", async () => {
  const f = fixture();
  f.layout.firstWishDue = false;
  // The browser got the file, and may still ask where to save it. System asks if it is there.
  await f.context.openRecoveryAct();
  assert.equal(f.forgotten, 0, "the kit does not count yet");
  f.context.syncSetupSheet(f.summary, f.summary);
  assert.equal(f.told.at(-1).title, "Save your Recovery Kit");
  const before = structuredClone(f.summary);
  f.summary.identity.recovery_readiness.status = "ready";
  f.context.syncSetupSheet(before, f.summary);
  assert.equal(f.forgotten, 1, "it ends when the kit counts");
});

test("no question before the passphrase, for a guest who left, or without any wish", () => {
  for (const change of [
    (f) => { f.summary.identity.profile_readiness.status = "unavailable"; },
    (f) => { f.summary.authority.signed_in = false; },
    (f) => { f.summary.targets = ["system"]; },
  ]) {
    const f = fixture();
    change(f);
    f.context.syncSetupSheet(null, f.summary);
    assert.equal(f.sheet.hidden, true);
    assert.equal(f.layout.firstWishDue, true, "it is still to come");
  }
  const f = fixture();
  f.context.syncSetupSheet(null, f.summary);
  f.summary.authority.signed_in = false;
  f.context.syncSetupSheet(f.summary, f.summary);
  assert.equal(f.sheet.hidden, true, "signing out takes it away unanswered");
  assert.equal(f.layout.firstWishDue, true);
});

test("the Recovery Kit is a reminder, and its press saves the kit in System", async () => {
  const f = fixture();
  f.layout.firstWishDue = false;
  f.context.syncSetupSheet(null, f.summary);
  assert.equal(f.told.at(-1).title, "Save your Recovery Kit");
  assert.equal(f.toasts.length, 1);
  f.context.syncSetupSheet(f.summary, f.summary);
  assert.equal(f.toasts.length, 1, "a routine refresh does not repeat it");
  let free;
  f.saving = new Promise((done) => { free = done; });
  const pressed = [f.toasts[0][3](), f.context.openRecoveryAct()];
  free();
  await Promise.all(pressed);
  await new Promise((next) => setImmediate(next));
  assert.equal(f.saves, 1, "two presses are one save");
  await f.context.openRecoveryAct();
  assert.equal(f.saves, 2, "a kit that was not saved can be tried again");
  f.summary.identity.recovery_readiness.status = "ready";
  f.context.syncSetupSheet(f.summary, f.summary);
  assert.equal(f.forgotten, 1);
});

test("without a Profile the way leads to System's setup, and Chat waits for it", async () => {
  for (const status of ["setup_required", "unavailable"]) {
    const f = fixture();
    f.summary.identity.profile_readiness.status = status;
    assert.equal(f.context.holdHomeSetupAct("chat-room"), true);
    assert.equal(f.context.holdHomeSetupAct("library"), false);
    assert.equal(JSON.stringify(f.opened), JSON.stringify([["system", { settings: "security" }]]));
    assert.equal(f.saves, 0);
  }
});

test("Home looks for updates by itself, and System installs them", () => {
  assert(read("capsules/system/browser/index.html").includes('id="runtime-update"'), "System keeps the update row");
  assert.match(read("elastos/crates/elastos-server/src/api/gateway_update_notice.rs"), /background_checks: true,/, "the check is on in a new Home");
  assert(!read("capsules/home-gui/browser/home-gui-template.html").includes("signed releases"));
});

test("the reminder names what a Recovery Kit gives back, and no other key", () => {
  const f = fixture();
  f.context.rememberSetupReminder();
  assert.match(f.told.at(-1).body, / keep it off the computer that runs Home\. It restores your identity and wallet keys if you lose that computer\. /);
});

test("A kit that lacks something on this Home is called out of date, not a first setup", () => {
  const f = fixture();
  f.layout.firstWishDue = false;
  f.summary.identity.recovery_readiness.reason = "recovery_kit_missing";
  f.context.rememberSetupReminder();
  assert.equal(f.told.at(-1).title, "Save your Recovery Kit");
  f.summary.identity.recovery_readiness.reason = "recovery_kit_outdated";
  f.context.syncSetupSheet(null, f.summary);
  assert.deepEqual([f.told.at(-1).title, f.told.at(-1).body], [
    "Save a new Recovery Kit",
    "Your last Recovery Kit does not have everything on this Home. Download a new one in System and keep it off the computer that runs Home.",
  ]);
  assert.equal(f.toasts.length, 0, "an older kit still helps, so this one stays quiet");
});

test("An unfinished recovery asks for the same kit and never for a new one", async () => {
  const f = fixture();
  f.layout.firstWishDue = false;
  f.summary.identity.recovery_readiness.reason = "recovery_unfinished";
  f.context.syncSetupSheet(null, f.summary);
  assert.equal(f.told.at(-1).title, "Recovery is not finished");
  assert.equal(f.told.at(-1).body, "Import the same Recovery Kit again in System, and keep that file.");
  assert.equal(f.toasts.length, 0, "nothing offers to save a new one");
  // The press leads to the import. It saves no kit.
  await f.context.openRecoveryAct();
  assert.equal(f.saves, 0);
  assert.equal(JSON.stringify(f.opened), JSON.stringify([["system", { settings: "security" }]]));
});
