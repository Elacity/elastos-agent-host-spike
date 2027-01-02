import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { test } from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";
import { agentReply } from "../capsules/home/browser/settings/agent-screen.js";
import { LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, MAX_RECOVERY_KIT_FILE_BYTES, readRecoveryKitFile, recoveryKitKind, RECOVERY_KIT_SIZE_MESSAGE } from "../capsules/home/browser/recovery-kit-file.js";

const source = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
const controller = source.slice(
  source.indexOf("const RECOVERY_ROOT_CHECKED_SENTENCE"),
  source.indexOf("async function onRecoveryDownload("),
);
// The field for a first Profile, and what decides whether it stands there.
const profileSetup = source.slice(source.indexOf("function renderRecoveryProfileSetup("), source.indexOf("function renderSystemSummary("));
const recoveryImport = source.slice(
  source.indexOf("async function submitRecoveryImport("),
  source.indexOf("function recoveryImportPlan("),
);

// What System takes from Home to read a kit's file, and the button beside the download.
const KIT_FILES = { LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, readRecoveryKitFile, recoveryKitKind, recoverySaveLocalButton: { hidden: true } };

function render(status, recoveryProfileRequired = false) {
  const shown = {};
  const context = vm.createContext({
    recoverySaveLocalButton: {},
    recoveryProfileStatus: "unavailable", recoveryProfileRequired: false, recoveryStatusSnapshot: null,
    recoveryProfileSetup: {}, recoveryProfileName: null, recoveryProfileDraftInitialized: false,
    readText: value => typeof value === "string" ? value.trim() : "",
    showRecoveryStatus: (text, tone) => { shown.status = text; shown.statusTone = tone; },
    showRecoveryNote: (text, tone) => { shown.note = text; shown.noteTone = tone; },
    setRecoveryButton: (label, disabled) => { shown.button = label; shown.disabled = disabled; },
  });
  const identity = { profile_readiness: { schema: "elastos.profile.readiness/v1", status: recoveryProfileRequired ? "setup_required" : "ready" } };
  // The summary of Home comes again and again, also after the status.
  vm.runInContext(`${profileSetup}\n${controller}\nrenderRecoveryProfileSetup(${JSON.stringify(identity)});
    setRecoveryStatus(${JSON.stringify(status)}); renderRecoveryProfileSetup(${JSON.stringify(identity)});`, context);
  shown.asksForProfile = context.recoveryProfileSetup.hidden === false;
  assert.equal(context.recoveryProfileRequired, shown.asksForProfile, "a save takes a name only from a field that stands there");
  shown.localExportVisible = context.recoverySaveLocalButton.hidden === false;
  return shown;
}

const ready = { recovery_configured: true, recovery_download_available: true, protection_configured: true, required_actions: [] };
const checked = "No unencrypted file was found in your protected Home folders, and each file there is labelled for this Home's current key. Each file's contents are checked when you open it.";

test("System offers a local archive save only when Runtime enables it", () => {
  assert.equal(render(ready).localExportVisible, false);
  assert.equal(render({ ...ready, local_archive_export_available: true }).localExportVisible, true);
});

test("an encrypted root states what start checked, and nothing more", () => {
  const shown = render({ ...ready, root_encrypted: true });
  assert.equal(shown.status, "");
  assert.ok(shown.note.startsWith(`${checked} Saves your Profile`), shown.note);
  assert.doesNotMatch(shown.note, /verified|authenticated|intact/);
  assert.equal(shown.button, "Download Recovery Kit");
  assert.ok(!render({ ...ready, root_encrypted: false }).note.includes(checked));
});

test("damaged files are named once with their action", () => {
  const action = "Documents/a.bin does not carry the label this Home writes on encrypted files.";
  const shown = render({
    ...ready,
    root_encrypted: true,
    objects_needing_attention: [{ path: "Documents/a.bin", problem: "label_unreadable", action }],
    objects_needing_attention_count: 3,
  });
  assert.equal(shown.status, "Needs attention");
  assert.equal(shown.note, `3 file(s) in your protected Home folders need attention: ${action} And 2 more.`);
  assert.equal(shown.button, "Download Recovery Kit");
  const one = render({
    ...ready,
    objects_needing_attention: [{ path: "Documents/a.bin", problem: "label_unreadable", action }],
    objects_needing_attention_count: 1,
  });
  assert.equal(one.note, `1 file(s) in your protected Home folders need attention: ${action}`);
});

test("a pending encryption step is explained", () => {
  const shown = render({ ...ready, root_encrypted: false, required_actions: ["finish_interrupted_principal_root_migration"] });
  assert.equal(shown.status, "Needs attention");
  assert.equal(shown.note, 'An earlier encryption step did not finish. Restart Home. It finishes that when it starts, or when you unlock it, and keeps your files.');
});

test("plaintext that arrived while Home runs is explained", () => {
  const encrypts = "Save your Recovery Kit and confirm with your passkey to encrypt them. One save takes at most 64 files and 64 MiB in total, each file up to 16 MiB. If more are waiting, move some out of your protected Home folders, save, then move them back and save again. Move a file over 16 MiB out and upload it again in Library (up to 100 MiB).";
  const shown = render({ ...ready, root_encrypted: false, required_actions: ["migrate_declared_plaintext_objects"] });
  assert.equal(shown.status, "Needs attention");
  assert.equal(shown.note, `Some files in your protected Home folders are not encrypted yet; until they are, Home will not start again. ${encrypts}`);
  assert.equal(shown.button, "Download Recovery Kit");
  // An unprotected root reports the same action; the start sentence is for protected roots only.
  const unprotected = render({ required_actions: ["migrate_declared_plaintext_objects"], protection_configured: false });
  assert.equal(unprotected.note, `Some files in your protected Home folders are not encrypted yet. ${encrypts}`);
});

const STAY = "Agents and their data stay on the Home where you created them; this bundle does not carry them.";
const recoverySource = source.slice(
  source.indexOf("const AGENTS_STAY_ON_THIS_HOME"),
  source.indexOf("function recoveryImportIsComplete"),
);
const pendingSource = source.slice(
  source.indexOf("function showRecoveryPending"),
  source.indexOf("function showWalletRestorePending"),
);

function recoveryPage(agentsBuilt) {
  const shown = {};
  const pending = { hidden: true, textContent: "" };
  const note = { hidden: true, textContent: "", dataset: {} };
  const button = { textContent: "", disabled: false };
  const context = vm.createContext({
    readText: (value) => (typeof value === "string" ? value.trim() : ""),
    shortText: (value) => (typeof value === "string" ? value.trim() : ""),
    recoveryPendingNode: pending,
    recoveryPendingTextNode: pending,
    recoveryNoteNode: note,
    recoveryAttachButton: button,
    hasShellAccess: () => true,
    showRecoveryNote: (text) => {
      note.textContent = text;
    },
    fetchJson: () => Promise.resolve({ agents: [] }),
    shellHeaders: () => ({}),
  });
  vm.runInContext(`${recoverySource}\n${pendingSource}`, context);
  return {
    pendingText: (plan) => {
      context.showRecoveryPending(plan, agentsBuilt);
      return pending.textContent;
    },
    success: (response) => context.recoveryImportSuccessMessage(response, agentsBuilt),
    refusal: (error) => context.recoveryRefusal(error),
  };
}

test("recovery text says agents stay on the Home where they were created", async () => {
  const on = recoveryPage(true);
  const off = recoveryPage(false);
  const plan = { kitRoot: "localhost://Users/ab" };
  assert.equal(on.pendingText(plan).endsWith(STAY), true);
  assert.equal(off.pendingText(plan).includes(STAY), false);
  assert.equal(on.success({}).endsWith(STAY), true);
  assert.equal(off.success({}), "Recovery Kit imported.");
  const stop = "1 agent on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead.";
  const stopMany = "2 agents on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead.";
  const kit = "1 agent on this Home uses a key this Home can't put in a Recovery Kit yet, so nothing was changed.";
  const kitMany = "2 agents on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed.";
  assert.equal(on.refusal({ message: `request failed: 409 ${stop}` }), stop);
  assert.equal(on.refusal({ message: `request failed: 409 ${stopMany}` }), stopMany);
  assert.equal(on.refusal({ message: `request failed: 409 ${kit}` }), kit);
  assert.equal(on.refusal({ message: `request failed: 409 ${kitMany}` }), kitMany);
  const retire = "1 agent on this Home would stop opening. Retire that agent on this Home, or import on another Home.";
  assert.match(on.refusal({ message: `request failed: 409 ${retire}` }), /request failed/);
  const wrongVerb = "1 agent on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed.";
  assert.match(on.refusal({ message: `request failed: 409 ${wrongVerb}` }), /request failed/);
  const extra = "1 agent on this Home would stop opening tomorrow, so nothing was changed. Use this Recovery Kit on another Home instead.";
  assert.match(on.refusal({ message: `request failed: 409 ${extra}` }), /request failed/);
  assert.equal(source.includes("would stop opening, so nothing was changed\\. Use this Recovery Kit on another Home instead\\."), true);
  assert.equal(source.includes("uses a key this Home can't put in a Recovery Kit yet, so nothing was changed\\."), true);
  assert.equal(source.includes("agents on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed\\."), true);
  assert.equal(source.includes("Retire that agent"), false);
  const orphan = "1 agent on this Home would belong to nobody. This recovery changes the owner id its record names.";
  assert.equal(on.refusal({ message: `request failed: 409 ${orphan}` }), orphan);
  const orphans = "2 agents on this Home would belong to nobody. This recovery changes the owner id their records name.";
  assert.equal(on.refusal({ message: `request failed: 409 ${orphans}` }), orphans);
  const unreadable = "This Home has an agents file this build cannot read, so a root-key change is refused.";
  assert.equal(on.refusal({ message: `request failed: 409 ${unreadable}` }), unreadable);
  const wrap = "This Home cannot open the key that wraps an agent's data, so a root-key change is refused.";
  assert.equal(on.refusal({ message: `request failed: 409 ${wrap}` }), wrap);
  const rust = spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8"));
  assert.equal(rust.includes(`const AGENTS_STAY_ON_THIS_HOME: &str = "${STAY}";`), true);
});

test("an import says what this Home kept and what came from the kit", () => {
  const { success } = recoveryPage(false);
  const imported = (people) => success({ people_identity_restore: { status: "restored", ...people } });
  assert.equal(imported({ contact_store_restored: true }),
    "Recovery Kit imported. Restored your Profile and contacts.");
  assert.equal(imported({ profile_kept: true, contact_store_kept: true }),
    "Recovery Kit imported. Kept the Profile and contacts already on this Home.");
  assert.equal(imported({ profile_kept: true, contact_store_restored: true }),
    "Recovery Kit imported. Kept the Profile already on this Home. Restored your contacts.");
  assert.equal(imported({ contact_store_kept: true }),
    "Recovery Kit imported. Kept the contacts already on this Home. Restored your Profile.");
});

const LEFT = "Not everything in this Recovery Kit came back. It has a part that this version of Home does not know. Keep this kit, and import it again when a later version can use that part.";

test("a kit of a newer version is never called whole", async () => {
  const { success } = recoveryPage(false);
  assert.equal(success({ left_in_kit: LEFT, people_identity_restore: { status: "restored" } }), `${LEFT} Restored your Profile.`);
  const flow = recoveryFlow({ importResponse: { left_in_kit: LEFT } });
  await flow.context.submitRecoveryImport({ schema: "elastos.full-recovery-bundle.import.request/v1" });
  assert.equal(flow.note.textContent, LEFT);
  assert.equal(flow.note.dataset.tone, "muted");
  assert.equal(flow.statusNode.textContent, "Account recovered");
  // Wallet did not answer either: both are said.
  const both = recoveryFlow({ importResponse: { left_in_kit: LEFT, wallet_restore: { status: "incomplete", expected_count: 2 } } });
  await both.context.submitRecoveryImport({ schema: "elastos.full-recovery-bundle.import.request/v1" });
  assert.match(both.note.textContent, /none of its 2 Wallet keys/);
  assert.ok(both.note.textContent.endsWith(LEFT));
  // The card with the way on stays there, so it says the same, and never that only the record is missing.
  const record = recoveryFlow({ importResponse: { left_in_kit: LEFT, runtime_audit: { status: "incomplete" } } });
  await record.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
  const said = `Your account and Wallet were recovered. This Home's recovery record did not save. Choose Retry Recovery completion below to finish it. ${LEFT}`;
  assert.deepEqual([record.pending.hidden, record.pending.textContent, record.note.textContent], [false, said, said]);
  const whole = recoveryFlow();
  await whole.context.submitRecoveryImport({ schema: "elastos.full-recovery-bundle.import.request/v1" });
  assert.equal(whole.note.textContent, "Recovery Kit imported.");
  assert.equal(whole.note.dataset.tone, "success");
});

test("what an import brought is said whatever the looks after it answer", async () => {
  const summarySource = source.slice(source.indexOf("async function refreshSystemSummary("), source.indexOf("async function fetchJson("));
  for (const fresh of [async () => ({ of: "the recovered account" }), async () => { throw new Error("request failed: 503"); }]) {
    const flow = recoveryFlow({ importResponse: { status: "reassigned", left_in_kit: LEFT } });
    const drawn = [];
    let refuse;
    let summary = () => new Promise((_, reject) => { refuse = reject; });
    Object.assign(flow.context, {
      choices: 0, currentAppearance: null,
      runtimeUpdateActive: true,
      homeEndsUpdate: () => false,
      showCommunityUnavailable: () => {},
      renderSystemSummary: (shown) => drawn.push(shown.of),
      refreshCommunityMembership: async () => {},
      refreshCommunityPresence: async () => {},
      refreshAccountList: async () => { throw new Error("request failed: 503"); },
      fetchRuntimeUpdateJson: () => summary(),
    });
    vm.runInContext(summarySource, flow.context);
    await flow.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
    // System asks every few seconds. This one still carries the session that the recovery ends.
    const before = flow.context.refreshSystemSummary().catch((error) => error.status);
    summary = fresh;
    const attached = flow.context.onRecoveryAttach();
    setImmediate(() => refuse(Object.assign(new Error("request failed: 401"), { status: 401 })));
    await attached;
    assert.equal(await before, 401);
    assert.deepEqual([flow.statusNode.textContent, flow.note.textContent, flow.pending.hidden],
      ["Account recovered", `Recovered root attached. ${LEFT}`, true]);
    assert.deepEqual(drawn, await fresh().then(({ of }) => [of], () => []));
  }
});

test("an import says what happens to the account in use, and which kit to save first", () => {
  const page = recoveryPage(false);
  const asked = page.pendingText({ kitRoot: "localhost://Users/ab" });
  assert.equal(asked, "This kit belongs to another Home account (localhost://Users/ab). Recover that account with this passkey? The passkey will then open that account, and no longer the one you use now.");
  const first = "Save this account's Recovery Kit first. Without it you cannot come back to its files and Wallet.";
  assert.equal(page.refusal({ message: `request failed: 409 Conflict ${first}` }), first);
  const rust = spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8"));
  assert.equal(rust.includes(`const SAVE_THIS_KIT_FIRST: &str = "${first}";`), true);
});

test("an unfinished import says what is back, what is missing and what to press", () => {
  const context = vm.createContext({ readText: (value) => (typeof value === "string" ? value.trim() : "") });
  vm.runInContext(source.slice(source.indexOf("function recoveryImportIncompleteMessage("), source.indexOf("function recoveryDownloadPassword(")), context);
  const said = (people, wallet, record, reason_code) => context.recoveryImportIncompleteMessage({
    people_identity_restore: { status: people }, wallet_restore: { status: wallet, expected_count: 3, reason_code }, runtime_audit: { status: record } });
  const texts = [
    said("incomplete", "complete", "complete"),
    said("restored", "complete", "incomplete"),
    ...["wallet_provider_unavailable", "wallet_provider_invalid_response", "wallet_authority_invalid", "wallet_provider_rejected"]
      .map((reason) => said("restored", "incomplete", "incomplete", reason)),
  ];
  assert.equal(texts[0], "Your account was recovered, but your Profile or contacts are not back yet. This is not a complete account restore.");
  assert.equal(texts[1], "Your account and Wallet were recovered. Only this Home's recovery record did not save. Choose Retry Recovery completion below to finish it.");
  assert.equal(texts[2], "Your account was recovered, but none of its 3 Wallet keys. Wallet did not respond. This Home's recovery record did not save either. Choose Retry Recovery completion below.");
  for (const text of texts) assert.doesNotMatch(text, /\b(root|provider|runtime|audit|authority|identity)\b/i);
});

test("an import counts the Wallet keys that are here, and says so when it cannot", () => {
  const context = vm.createContext({ readText: (value) => (typeof value === "string" ? value.trim() : "") });
  vm.runInContext(source.slice(source.indexOf("function recoveryImportIncompleteMessage("), source.indexOf("function recoveryDownloadPassword(")), context);
  const said = (wallet) => context.recoveryImportIncompleteMessage({ people_identity_restore: { status: "restored" },
    wallet_restore: { status: "incomplete", reason_code: "wallet_provider_rejected", ...wallet }, runtime_audit: { status: "complete" } });
  const retry = "Choose Retry Recovery completion below.";
  assert.equal(said({ expected_count: 5, imported_count: 3 }), `Your account was recovered. Of its 5 Wallet keys, 3 are here. Wallet did not take the others. ${retry}`);
  assert.equal(said({ expected_count: 5, imported_count: 1 }), `Your account was recovered. Of its 5 Wallet keys, 1 is here. Wallet did not take the others. ${retry}`);
  assert.equal(said({ expected_count: 5, imported_count: 0 }), `Your account was recovered, but none of its 5 Wallet keys. Wallet did not take the keys. ${retry}`);
  const unknown = { imported_count: 0, count_unknown: true, reason_code: "wallet_provider_unavailable" };
  assert.equal(said({ expected_count: 5, ...unknown }), `Your account was recovered. Home could not see which of its 5 Wallet keys are here. Wallet did not respond. ${retry}`);
  assert.equal(said({ expected_count: 1, ...unknown }), `Your account was recovered. Home could not see if its Wallet key is here. Wallet did not respond. ${retry}`);
  assert.equal(said({ expected_count: 5, ...unknown, reason_code: "wallet_locked" }), `Your account was recovered. Home could not see which of its 5 Wallet keys are here. Wallet is closed. Open Home keys to see why. ${retry}`);
  // A second import of the same kit restores nothing, and its keys are here all the same.
  const { success } = recoveryPage(false);
  assert.equal(success({ wallet_restore: { imported_count: 5 } }), "Recovery Kit imported. All 5 built-in Wallet accounts of the kit are on this Home.");
  assert.equal(success({ wallet_restore: { imported_count: 1 } }), "Recovery Kit imported. The kit's built-in Wallet account is on this Home.");
});

const SAME_KIT = "Recovery is not finished. Import the same Recovery Kit again, and keep that file: it may have Wallet keys that this Home does not have yet.";

test("System asks for a first Profile only when no recovery is unfinished", () => {
  const F = "finish_recovery_import", L = "recover_profile_from_kit", P = "download_recovery_kit_with_profile";
  const create = "Create Profile and save kit", download = "Download Recovery Kit";
  const table = [
    // Profile is here, what Home asks for, status, button, field for a first Profile
    [true, [], "", download, false],
    [true, [P], "Profile needs backup", "Save complete Recovery Kit", false],
    [true, [F], "Not finished", download, false],
    [false, [], "Finish setup", create, true],
    [false, [L], "Profile is missing", create, true],
    [false, [F], "Not finished", download, false],
    [false, [F, L], "Not finished", download, false],
  ];
  for (const [here, required_actions, status, button, field] of table) {
    const shown = render({ ...ready, required_actions }, !here);
    assert.deepEqual([shown.status, shown.button, shown.asksForProfile], [status, button, field], `${here} ${required_actions}`);
    if (required_actions.includes(F)) {
      assert.equal(shown.note, SAME_KIT + (required_actions.includes(L) ? " Your Profile did not come back either. Another kit of this account may have it." : ""));
    }
  }
  // Home's summary comes before the status, and says already that a recovery is not finished.
  const context = vm.createContext({ recoveryStatusSnapshot: null, recoveryProfileSetup: {}, recoveryProfileName: null,
    recoveryProfileDraftInitialized: false, readText: String });
  const first = { profile_readiness: { schema: "elastos.profile.readiness/v1", status: "setup_required" }, recovery_readiness: { reason: "recovery_unfinished" } };
  vm.runInContext(`${profileSetup}\nrenderRecoveryProfileSetup(${JSON.stringify(first)});`, context);
  assert.equal(context.recoveryProfileSetup.hidden, true);
});

test("after an import System's button belongs to what the import brought", async () => {
  for (const [readiness, required_actions, label, hidden] of [
    ["ready", [], "Download Recovery Kit", true],
    ["setup_required", ["finish_recovery_import"], "Download Recovery Kit", true],
    ["setup_required", [], "Create Profile and save kit", false],
  ]) {
    const flow = recoveryFlow({ fetchJson: async () => ({ ...ready, principal_id: "person:current", localhost_root: "localhost://Users/current", required_actions }) });
    const button = { textContent: "Create Profile and save kit", disabled: false };
    // Before it there was no Profile here, and the page asked for a first one.
    Object.assign(flow.context, { recoverySaveLocalButton: {}, recoveryDownloadButton: button, recoveryProfileSetup: { hidden: false },
      recoveryProfileStatus: "setup_required", recoveryProfileRequired: true, recoveryProfileName: null, recoveryProfileDraftInitialized: true });
    vm.runInContext(`${profileSetup}\n${controller}`, flow.context);
    const identity = { profile_readiness: { schema: "elastos.profile.readiness/v1", status: readiness } };
    flow.context.refreshSystemSummary = async () => flow.context.renderRecoveryProfileSetup(identity);
    await flow.context.submitRecoveryImport({ schema: "elastos.full-recovery-bundle.import.request/v1" });
    assert.deepEqual([button.textContent, flow.context.recoveryProfileSetup.hidden], [label, hidden]);
  }
});

test("an import that lacks people says what Wallet still needs too", () => {
  const context = vm.createContext({ readText: (value) => (typeof value === "string" ? value.trim() : "") });
  vm.runInContext(source.slice(source.indexOf("function recoveryImportIncompleteMessage("), source.indexOf("function recoveryDownloadPassword(")), context);
  const said = (reason, wallet, audit = "complete") => context.recoveryImportIncompleteMessage({
    people_identity_restore: { status: "incomplete", reason }, wallet_restore: { expected_count: 2, ...wallet }, runtime_audit: { status: audit } });
  const retry = "Choose Retry Recovery completion below.";
  const locked = { status: "incomplete", reason_code: "wallet_locked", count_unknown: true };
  for (const [reason, lacks] of [
    ["the contacts in this Recovery Kit cannot be used. Your Profile is back", "the contacts in this Recovery Kit cannot be used. Your Profile is back. Keep this kit."],
    ["the Profile in this Recovery Kit cannot be used", "the Profile in this Recovery Kit cannot be used. Keep this kit."],
    ["no space left", "your Profile or contacts are not back yet (no space left)."],
  ]) {
    const head = `Your account was recovered, but ${lacks} This is not a complete account restore.`;
    assert.equal(said(reason, { status: "complete" }), head);
    assert.equal(said(reason, { status: "complete" }, "incomplete"), `${head} This Home's recovery record did not save either. ${retry}`);
    assert.equal(said(reason, locked), `${head} Wallet is not finished either. Wallet is closed. Open Home keys to see why. ${retry}`);
    assert.equal(said(reason, { status: "incomplete", imported_count: 1 }), `${head} Wallet is not finished either. Wallet did not take the others. ${retry}`);
  }
});

test("a Profile that did not come back is told as that, and not as a first setup", async () => {
  const first = render({ ...ready }, true);
  assert.deepEqual([first.status, first.note], ["Finish setup",
    "If you have a Recovery Kit, import it: with a new Profile your contacts do not know that it is you. If not, confirm your Profile name, then save the complete kit offline."]);
  const lost = render({ ...ready, required_actions: ["recover_profile_from_kit", "download_recovery_kit_with_wallet_keys"] }, true);
  assert.equal(lost.status, "Profile is missing");
  // Wallet's keys are still to come, so this is no first setup either.
  const unfinished = render({ ...ready, required_actions: ["finish_recovery_import"] }, true);
  assert.deepEqual([unfinished.status, unfinished.note], ["Not finished", SAME_KIT]);
  assert.equal(lost.note, "Your Profile did not come back from your Recovery Kit. Keep that kit. Import another kit of this account that has your Profile, or the same one again. If you create a new Profile, your contacts do not know that it is you.");
  // The same kit again brings nothing, so the card that offers it goes.
  const importWith = async (more) => {
    const flow = recoveryFlow({ importResponse: { wallet_restore: { status: "complete", imported_count: 1 }, ...more } });
    await flow.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
    return [flow.note.textContent, flow.pending.hidden];
  };
  const refused = (reason) => ({ people_identity_restore: { status: "incomplete", reason } });
  assert.deepEqual(await importWith(refused("the Profile in this Recovery Kit cannot be used")),
    ["Your account was recovered, but the Profile in this Recovery Kit cannot be used. Keep this kit. This is not a complete account restore.", true]);
  assert.deepEqual(await importWith(refused("the contacts in this Recovery Kit cannot be used. Your Profile is back")),
    ["Your account was recovered, but the contacts in this Recovery Kit cannot be used. Your Profile is back. Keep this kit. This is not a complete account restore.", true]);
  // What a second try can bring keeps the card: a full disk, or Wallet.
  assert.deepEqual(await importWith(refused("no space left")),
    ["Your account was recovered, but your Profile or contacts are not back yet (no space left). This is not a complete account restore.", false]);
  assert.equal((await importWith({ ...refused("the Profile in this Recovery Kit cannot be used"), wallet_restore: { status: "incomplete", expected_count: 2 } }))[1], false);
  const rust = readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8");
  for (const said of ["the Profile in this Recovery Kit cannot be used", "the contacts in this Recovery Kit cannot be used. Your Profile is back"]) assert.ok(rust.includes(`"${said}"`));
});

const LATER = "A later version of Home made this Recovery Kit, and this version cannot check its keys safely. Update Home first.";

test("a kit that only a later version can check is refused with that reason", async () => {
  const note = spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/api/recovery_note.rs", import.meta.url), "utf8"));
  assert.ok(note.includes(`"${LATER}"`));
  assert.equal(recoveryPage(false).refusal({ message: `request failed: 422 ${LATER}` }), LATER);
  assert.equal(recoveryPage(false).refusal({ message: "request failed: 403 invalid full recovery bundle password or ciphertext" }),
    "This password does not open the Recovery Kit. Check it, then choose the kit again.");
  // A file of the next format is a kit all the same.
  const flow = recoveryFlow();
  const file = new Blob([JSON.stringify({ schema: "elastos.full-recovery-bundle.package/v2" })]);
  await flow.context.onRecoveryImport({ target: { files: [file] } });
  assert.deepEqual([flow.note.textContent, flow.posts], ["A later version of Home made this Recovery Kit. Update Home first, then choose the kit again.", []]);
});

test("the agents sentence is shown only for a confirmed agents answer", async () => {
  const plan = { kitRoot: "localhost://Users/ab" };
  assert.equal(recoveryPage(false).pendingText(plan).includes(STAY), false);
  assert.equal(recoveryPage(false).success({}).includes(STAY), false);
  assert.equal(recoveryPage(true).pendingText(plan).endsWith(STAY), true);
  assert.equal(recoveryPage(true).success({}).endsWith(STAY), true);
  for (const fetchJson of [
    async () => {
      throw new Error("request failed: 409 agents are not built into this Runtime");
    },
    async () => {
      throw new Error("network");
    },
    async () => ({}),
    async () => null,
  ]) {
    const hidden = recoveryFlow({ fetchJson });
    await hidden.context.submitRecoveryImport({
      schema: "elastos.full-recovery-bundle.import.request/v1",
    });
    assert.equal(hidden.note.textContent.includes(STAY), false);
  }
  const shown = recoveryFlow({ agentsBuilt: true });
  await shown.context.submitRecoveryImport({
    schema: "elastos.full-recovery-bundle.import.request/v1",
  });
  assert.equal(shown.note.textContent.endsWith(STAY), true);
  const absent = recoveryFlow({ omitAgentsBuilt: true });
  await absent.context.submitRecoveryImport({
    schema: "elastos.full-recovery-bundle.import.request/v1",
  });
  assert.equal(absent.note.textContent.includes(STAY), false);
});

const flowSource = source.slice(
  source.indexOf("async function onRecoveryImport("),
  source.indexOf("async function refreshChainNetworks("),
);
const FEATURE_OFF = "request failed: 409 agents are not built into this Runtime";

function recoveryFlow(options = {}) {
  const calls = [];
  const posts = [];
  const pending = { hidden: true, textContent: "" };
  const note = { hidden: true, textContent: "", dataset: {} };
  const statusNode = {
    hidden: true,
    textContent: "",
    dataset: {},
    classList: { toggle() {} },
  };
  const button = { textContent: "", disabled: false };
  const agentsError = options.agentsError || FEATURE_OFF;
  const context = vm.createContext({
    recoveryStatusSnapshot: null,
    hasShellAccess: () => true,
    fetchJson: async (url, init) => {
      calls.push(String(url));
      if (init?.method === "POST") posts.push({ url: String(url), ...init });
      if (String(url).includes("/api/apps/system/agents")) {
        throw new Error(agentsError);
      }
      if (String(url).includes("/api/auth/recovery/status")) {
        if (options.fetchJson) {
          return options.fetchJson(url);
        }
        const status = {
          principal_id: "person:current",
          localhost_root: "localhost://Users/current",
        };
        if (!options.omitAgentsBuilt) {
          status.agents_built = options.agentsBuilt === true;
        }
        return status;
      }
      if (String(url) === "/api/apps/system/summary") {
        if (options.summary) return options.summary();
        return { access: { role: options.role || "admin" } };
      }
      if (String(url).includes("/api/auth/recovery/full-import")) {
        return {
          schema: "elastos.full-recovery-bundle.import.response/v2",
          status: "imported",
          wallet_restore: { status: "complete", imported_count: 0 },
          runtime_audit: { status: "complete" },
          ...options.importResponse,
        };
      }
      throw new Error(`unexpected ${url}`);
    },
    shellHeaders: (extra) => ({ ...extra }),
    crypto: globalThis.crypto,
    TextEncoder,
    ...KIT_FILES,
    requestPasskeyStepUp: options.requestPasskeyStepUp || (async () => "fresh-import-proof"),
    currentAccess: { role: options.openedAs || options.role || "admin" },
    setAccessPolicy: (access) => { context.currentAccess = access; },
    readText: (value) => (typeof value === "string" ? value.trim() : ""),
    shortText: (value) => (typeof value === "string" ? value.trim() : ""),
    publicSystemError: (value) => String((value && value.message) || value || ""),
    pendingRecoveryImport: null,
    recoveryImportInput: { value: "" },
    AbortController, setTimeout, clearTimeout,
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryPendingNode: pending,
    recoveryPendingTextNode: pending,
    recoveryNoteNode: note,
    recoveryStatusNode: statusNode,
    recoveryAttachButton: button,
    recoveryCancelButton: {},
    recoveryDownloadButton: null,
    recoveryExportBusy: false,
    renderLocalRecoveryArchives: () => {},
    setRecoveryStatus: () => {},
    focusRequestedSettingsAction: () => {},
    systemSummaryInFlight: null,
    refreshSystemSummary: async () => {},
    refreshAccountList: async () => {},
    notifyHomeSummaryChanged: () => {},
  });
  const refreshSource = source.slice(
    source.indexOf("function freshRecoveryStatus("),
    source.indexOf("// What to do with a kit that does not fit"),
  );
  vm.runInContext(`${refreshSource}\n${flowSource}`, context);
  return { context, calls, posts, pending, note, statusNode };
}

function kitFile(principalId, root) {
  return new Blob([JSON.stringify({
    schema: "elastos.full-recovery-bundle/v1",
    principal_id: principalId,
    localhost_root: root,
  })]);
}

test("import and Create Recovery Kit show the refusal, not a raw request failed", async () => {
  const stop = "1 agent on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead.";
  const kit = "1 agent on this Home uses a key this Home can't put in a Recovery Kit yet, so nothing was changed.";
  const download = source.slice(
    source.indexOf("async function onRecoveryDownload("),
    source.indexOf("async function onRecoveryImport("),
  );
  assert.equal(download.includes("recoveryRefusal(error)"), true);
  assert.equal(download.includes("String(error.message"), false);
  const note = { hidden: true, textContent: "", dataset: {} };
  const context = vm.createContext({
    crypto: globalThis.crypto, TextEncoder, requestPasskeyStepUp: async () => "import-proof",
    recoveryStatusSnapshot: null,
    hasShellAccess: () => true,
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false,
    recoveryDownloadButton: { textContent: "Create Recovery Kit", disabled: false },
    recoveryExportBusy: false,
    recoverySavingNode: null,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryImportInput: { value: "" },
    AbortController, setTimeout, clearTimeout,
    pendingRecoveryImport: null,
    currentAccess: { role: "admin" },
    crypto: globalThis.crypto,
    TextEncoder,
    ...KIT_FILES,
    recoveryNoteNode: note,
    clearRecoveryPending: () => {},
    setRecoveryButton: () => {},
    showRecoveryStatus: () => {},
    refreshRecoveryStatus: async () => {},
    shellHeaders: () => ({}),
    recoveryDownloadPassword: () => "",
    recoveryPasswordProblem: () => "",
    clearRecoveryPassword: () => {},
    requestPasskeyStepUp: async () => "step-up",
    downloadRecoveryKit: () => "kit.json",
    notifyHomeSummaryChanged: () => {},
    refreshSystemSummary: async () => {},
    fetchJson: async (url) => {
      const path = String(url);
      if (path.includes("/api/auth/recovery/full-export")) {
        throw new Error(`request failed: 409 ${kit}`);
      }
      if (path.includes("/api/auth/recovery/full-import")) {
        throw new Error(`request failed: 409 ${stop}`);
      }
      if (path.includes("/api/auth/recovery/status")) {
        return {
          principal_id: "person:current",
          localhost_root: "localhost://Users/current",
        };
      }
      throw new Error(`unexpected ${path}`);
    },
  });
  const readerSource = source.slice(
    source.indexOf("function readText(value) {"),
    source.indexOf("const HOSTED_KEY_CHECK_PENDING"),
  );
  const noteSource = source.slice(
    source.indexOf("function showRecoveryNote(message, tone) {"),
    source.indexOf("async function refreshChainNetworks("),
  );
  const flow = source.slice(
    source.indexOf("async function onRecoveryDownload("),
    source.indexOf("function recoveryImportIsComplete"),
  );
  context.agentReply = agentReply;
  vm.runInContext(`${readerSource}\n${noteSource}\n${flow}`, context);
  await context.onRecoveryDownload();
  assert.equal(note.textContent, kit);
  assert.equal(note.textContent.includes("request failed"), false);
  await context.onRecoveryImport({
    target: { files: [kitFile("person:current", "localhost://Users/current")] },
  });
  assert.equal(note.textContent, stop);
  assert.equal(note.textContent.includes("request failed"), false);
  assert.equal(note.textContent.includes("Retire"), false);
});

const AGENT_REFUSALS = [
  "1 agent on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead.",
  "2 agents on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead.",
  "1 agent on this Home uses a key this Home can't put in a Recovery Kit yet, so nothing was changed.",
  "2 agents on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed.",
  "1 agent on this Home would belong to nobody. This recovery changes the owner id its record names.",
  "2 agents on this Home would belong to nobody. This recovery changes the owner id their records name.",
  "This Home has an agents file this build cannot read, so a root-key change is refused.",
  "This Home cannot open the key that wraps an agent's data, so a root-key change is refused.",
  "This passkey no longer names the account this recovery started with, so the recovery is refused.",
  "The agents lock changed while this Home was taking it, so the write is refused.",
  ...[
    "agent file path is not a regular file",
    "agent file mode is wider than 0600",
    "agent file cannot be read",
    "agent file does not parse",
    "agent file holds a field or value this Runtime does not write",
    "agent file schema is unknown",
    "agent file sequence is invalid",
    "agent record version is unknown",
    "agent file holds a record that is not an agent",
    "agent record carries a role an agent never has",
    "agent id is repeated",
    "agent root is repeated",
    "agent id, root or binding is held by a record in the sign-in file",
    "agent storage protection is invalid",
    "agent file custody is unsupported on Windows",
    "agent kind binding mismatch",
    "agent admission kind invalid",
    "agent admission id invalid",
    "agent admission subject mismatch",
    "agent admission root mismatch",
    "agent admission owner missing",
    "agent admission request id missing",
    "agent admission package name missing",
    "agent admission package cid missing",
    "agent admission binding id mismatch",
  ].map((cause) => `agents are unavailable: ${cause}`),
];

test("each named agent refusal is shown as the server said it", async () => {
  const note = { hidden: true, textContent: "", dataset: {} };
  let refused = AGENT_REFUSALS[0];
  const context = vm.createContext({
    recoveryStatusSnapshot: null,
    hasShellAccess: () => true,
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false,
    recoveryDownloadButton: { textContent: "Create Recovery Kit", disabled: false },
    recoveryExportBusy: false,
    recoverySavingNode: null,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryImportInput: { value: "" },
    AbortController, setTimeout, clearTimeout,
    pendingRecoveryImport: null,
    currentAccess: { role: "admin" },
    crypto: globalThis.crypto,
    TextEncoder,
    ...KIT_FILES,
    recoveryNoteNode: note,
    clearRecoveryPending: () => {},
    setRecoveryButton: () => {},
    showRecoveryStatus: () => {},
    refreshRecoveryStatus: async () => {},
    shellHeaders: () => ({}),
    recoveryDownloadPassword: () => "",
    recoveryPasswordProblem: () => "",
    clearRecoveryPassword: () => {},
    requestPasskeyStepUp: async () => "step-up",
    downloadRecoveryKit: () => "kit.json",
    notifyHomeSummaryChanged: () => {},
    refreshSystemSummary: async () => {},
    fetchJson: async (url) => {
      const path = String(url);
      if (path.includes("/api/auth/recovery/full-export")) {
        throw new Error(`request failed: 409 ${refused}`);
      }
      if (path.includes("/api/auth/recovery/status")) {
        return {
          principal_id: "person:current",
          localhost_root: "localhost://Users/current",
        };
      }
      throw new Error(`unexpected ${path}`);
    },
  });
  const readerSource = source.slice(
    source.indexOf("function readText(value) {"),
    source.indexOf("const HOSTED_KEY_CHECK_PENDING"),
  );
  const noteSource = source.slice(
    source.indexOf("function showRecoveryNote(message, tone) {"),
    source.indexOf("async function refreshChainNetworks("),
  );
  const flow = source.slice(
    source.indexOf("async function onRecoveryDownload("),
    source.indexOf("function recoveryImportIsComplete"),
  );
  context.agentReply = agentReply;
  vm.runInContext(`${readerSource}\n${noteSource}\n${flow}`, context);
  assert.equal(readerSource.includes("function publicSystemError("), true);
  assert.equal(context.publicSystemError === undefined, false);
  for (const sentence of AGENT_REFUSALS) {
    refused = sentence;
    await context.onRecoveryDownload();
    assert.equal(note.textContent, sentence, sentence);
    assert.equal(note.textContent.includes("request failed"), false, sentence);
  }
  refused = "agents are unavailable: not a cause this Runtime writes";
  await context.onRecoveryDownload();
  assert.equal(note.textContent, "Recovery action could not be completed.");
  assert.equal(note.textContent.includes("request failed"), false);
});

test("onRecoveryImport reads agents_built and does not decide from a 409", async () => {
  const hidden = recoveryFlow();
  await hidden.context.onRecoveryImport({
    target: { files: [kitFile("person:other", "localhost://Users/other")] },
  });
  assert.equal(hidden.calls.includes("/api/apps/system/agents"), false);
  assert.equal(hidden.pending.textContent.includes(STAY), false);
  assert.equal(hidden.pending.textContent.includes("another Home account"), true);

  const shown = recoveryFlow({
    agentsBuilt: true,
    agentsError: "request failed: 409 agents are not turned on for this Home",
  });
  await shown.context.onRecoveryImport({
    target: { files: [kitFile("person:other", "localhost://Users/other")] },
  });
  assert.equal(shown.calls.includes("/api/apps/system/agents"), false);
  assert.equal(shown.calls.filter((url) => String(url).includes("/api/auth/recovery/status")).length, 1);
  assert.equal(shown.pending.textContent.includes(STAY), true);
});

test("submitRecoveryImport reads agents_built and does not decide from a 403", async () => {
  const hidden = recoveryFlow();
  await hidden.context.submitRecoveryImport({
    schema: "elastos.full-recovery-bundle.import.request/v1",
  });
  assert.equal(hidden.calls.includes("/api/apps/system/agents"), false);
  assert.equal(hidden.note.textContent.includes(STAY), false);
  assert.equal(hidden.note.textContent, "Recovery Kit imported.");

  const shown = recoveryFlow({
    agentsBuilt: true,
    agentsError: "request failed: 403 admin passkey required",
  });
  await shown.context.submitRecoveryImport({
    schema: "elastos.full-recovery-bundle.import.request/v1",
  });
  assert.equal(shown.calls.includes("/api/apps/system/agents"), false);
  assert.equal(shown.calls.filter((url) => String(url).includes("/api/auth/recovery/status")).length, 1);
  assert.equal(shown.note.textContent.endsWith(STAY), true);
});

test("a Home whose Profile needs backup still sees files needing attention", () => {
  const action = "Documents/a.bin does not carry the label this Home writes on encrypted files.";
  const shown = render({
    ...ready,
    required_actions: ["download_recovery_kit_with_profile"],
    objects_needing_attention: [{ path: "Documents/a.bin", problem: "label_unreadable", action }],
    objects_needing_attention_count: 1,
  });
  assert.equal(shown.status, "Profile needs backup");
  assert.equal(shown.note, `Save a new kit that includes your Profile. 1 file(s) in your protected Home folders need attention: ${action}`);
  assert.equal(shown.button, "Save complete Recovery Kit");
  assert.equal(render({ ...ready, required_actions: ["download_recovery_kit_with_profile"] }).note, "Save a new kit that includes your Profile.");
});

test("a kit without every Wallet key is out of date in System", () => {
  const note = "Save a new kit. A Wallet address was made or imported here after the last one was saved.";
  const shown = render({ ...ready, root_encrypted: true, required_actions: ["download_recovery_kit_with_wallet_keys"] });
  assert.equal(shown.status, "Kit is out of date");
  assert.equal(shown.note, note);
  assert.equal(shown.button, "Save complete Recovery Kit");
  assert.equal(shown.disabled, false);
  const both = render({ ...ready, required_actions: ["download_recovery_kit_with_profile", "download_recovery_kit_with_wallet_keys"] });
  assert.equal(both.note, "Save a new kit that includes your Profile.");
});

test("after an update System asks once for a new kit, and says why", () => {
  const asks = ["download_recovery_kit_with_wallet_keys", "name_wallet_keys_of_recovery_kit"];
  const shown = render({ ...ready, root_encrypted: true, required_actions: asks });
  assert.deepEqual([shown.status, shown.note, shown.button, shown.disabled], ["Save a new kit",
    "Save a new Recovery Kit once. From now on Home knows which addresses a kit holds.", "Save complete Recovery Kit", false]);
  // What a kit lacks comes first.
  const profile = render({ ...ready, required_actions: ["download_recovery_kit_with_profile", ...asks] });
  assert.deepEqual([profile.status, profile.note], ["Profile needs backup", "Save a new kit that includes your Profile."]);
  const part = render({ ...ready, required_actions: ["download_complete_recovery_kit", ...asks] });
  assert.equal(part.status, "Kit is out of date");
});

test("System does not call a kit ready when Home cannot read its Wallet keys", () => {
  const shown = render({ ...ready, root_encrypted: true, required_actions: ["check_wallet_keys"] });
  assert.equal(shown.status, "Needs attention");
  assert.equal(shown.note, "Home cannot read its list of Wallet keys, so it cannot tell if your last Recovery Kit has them all. Keep every kit you saved.");
  assert.equal(shown.disabled, false);
});

test("an unfinished recovery asks for the same kit in System", () => {
  const shown = render({ ...ready, required_actions: ["finish_recovery_import"] });
  assert.equal(shown.status, "Not finished");
  assert.equal(shown.note, SAME_KIT);
  assert.doesNotMatch(shown.note, /new kit/);
  assert.equal(shown.disabled, false);
});

test("a kit saved without a part is out of date in System", () => {
  const shown = render({ ...ready, required_actions: ["download_complete_recovery_kit", "download_recovery_kit_with_profile"] });
  assert.equal(shown.status, "Kit is out of date");
  assert.equal(shown.note, "Your last Recovery Kit was saved without a part that Home could not read. Keep the kits you saved before, and save a new one when Home can read it again.");
  assert.equal(shown.button, "Save complete Recovery Kit");
});

// The real save flow: what it asks, what it sends, and what the person reads.
function saveFlow(answer) {
  const shown = { approvals: [], sent: [] };
  const button = { textContent: "Download Recovery Kit", disabled: false };
  const context = vm.createContext({
    ...KIT_FILES,
    recoveryUnfinished: status => status.required_actions.includes("finish_recovery_import"),
    recoveryStatusSnapshot: null, hasShellAccess: () => true, recoveryProfileStatus: "ready", recoveryProfileRequired: false,
    recoveryDownloadButton: button, recoveryExportBusy: false, recoveryProfileName: null,
    recoveryPasswordInput: { value: "" }, recoveryImportInput: { value: "" }, pendingRecoveryImport: null,
    clearRecoveryPending() {}, shellHeaders: () => ({}), recoveryDownloadPassword: () => "",
    recoveryPasswordRepeat: { value: "" }, recoveryPasswordProblem: () => "", clearRecoveryPassword() {},
    readText: value => typeof value === "string" ? value.trim() : "",
    setRecoveryButton: (label, disabled, agreed = {}) => {
      Object.assign(button, { textContent: label, disabled: disabled || context.recoveryExportBusy });
      context.setRecoveryButton.agreed = agreed;
    },
    showRecoveryStatus: text => { shown.status = text; },
    showRecoveryNote: text => { shown.note = text; },
    recoveryNoteNode: { get textContent() { return shown.note; } },
    // Its own words for each status are tested with render().
    setRecoveryStatus: status => { Object.assign(shown, render({ ...ready, ...status })); },
    requestPasskeyStepUp: async (_, intent) => { shown.approvals.push(intent); return "step-up"; },
    downloadRecoveryKit: () => "kit.json", notifyHomeSummaryChanged() {}, refreshSystemSummary: async () => {},
    renderRecoveryProfileSetup() {}, refreshRecoveryStatus: async () => {},
    recoveryKitGiven: null, recoverySavingNode: { hidden: true }, recoverySavingTextNode: { textContent: "" },
    recoveryHaveFileButton: { disabled: false },
    fetchJson: async (url, init) => {
      if (url === "/api/auth/recovery/kit-saved") return { saved: true };
      if (String(url).includes("/api/auth/recovery/status")) {
        if (shown.silent) throw new Error("request failed: 503");
        return { principal_id: "person:current", localhost_root: "localhost://Users/current", required_actions: shown.actions || [], creator_kit_coverage: shown.creator };
      }
      const body = JSON.parse(init.body);
      shown.sent.push(body);
      return answer(body);
    },
  });
  vm.runInContext(source.slice(source.indexOf("async function onRecoveryDownload("), source.indexOf("function recoveryImportIsComplete")), context);
  return { context, shown, button };
}

test("System saves a kit without a part only after the person agreed to it by name", async () => {
  const unread = words => new Error(`request failed: 500 Internal Server Error Home cannot read your ${words} now, so this Recovery Kit would not have them. You can save it without them.`);
  const kit = without => ({ included: { people_identity: true, ...(without ? { left_out: without } : {}) } });
  const { context, shown, button } = saveFlow((body) => {
    if (!body.leave_out) throw unread("Wallet keys");
    if (!body.leave_out.includes("contacts")) throw unread("Wallet keys and contacts");
    return kit(body.leave_out);
  });
  assert.equal(await context.onRecoveryDownload(), false);
  assert.equal(shown.status, "Not saved yet");
  assert.equal(shown.note, "Home cannot read your Wallet keys now, so a Recovery Kit would not have them. Save it without them? It still has the key to your private files. Keep every kit you saved before.");
  assert.deepEqual([button.textContent, button.disabled], ["Save kit without Wallet keys", false]);
  // Home's own setup starts a save too. Nobody read the question there.
  assert.equal(await context.onRecoveryDownload({ isActive: () => true }), false);
  assert.equal(shown.sent.at(-1).leave_out, undefined);
  // One agreed part is not two.
  assert.equal(await context.onRecoveryDownload({ type: "click" }), false);
  assert.deepEqual([...shown.sent.at(-1).leave_out], ["wallet_keys"]);
  assert.equal(button.textContent, "Save kit without Wallet keys and contacts");
  assert.equal(await context.onRecoveryDownload({ type: "click" }), true);
  assert.deepEqual([...shown.sent.at(-1).leave_out], ["wallet_keys", "contacts"]);
  assert.deepEqual([...shown.approvals.at(-1).leave_out], ["wallet_keys", "contacts"], "the passkey approves the same");
  assert.equal(shown.status, "Not saved yet");
  await context.onRecoveryKitSaved();
  assert.equal(shown.status, "Kit is out of date");
  assert.match(shown.note, / It does not have your Wallet keys and contacts\. Keep the kits you saved before\.$/);
  // The agreement is used up.
  assert.equal(await context.onRecoveryDownload({ type: "click" }), false);
  assert.equal(shown.sent.at(-1).leave_out, undefined);
});

test("only the button that says so makes a Profile or leaves a part out", async () => {
  const start = source.indexOf("function setRecoveryButton("), real = source.slice(start, source.indexOf("\n}\n", start) + 3);
  const press = { "Download": undefined, "Home computer": { saveToHome: true }, "Save again": { again: true } };
  for (const [label, local, required, sends] of [
    // What each of the three buttons sends: a Profile, a part to leave out, or nothing at all.
    ["Download Recovery Kit", "Save kit on Home computer", false, { "Download": "", "Home computer": "", "Save again": "" }],
    ["Create Recovery Kit", "Save kit on Home computer", false, { "Download": "", "Home computer": "", "Save again": "" }],
    ["Save kit without contacts", "Save kit on Home computer without contacts", false, { "Download": "contacts", "Home computer": "contacts", "Save again": "" }],
    ["Create Profile and save kit", "Create Profile and save kit on Home computer", true, { "Download": "Alex", "Home computer": "Alex", "Save again": null }],
    ["Create Profile and save kit without contacts", "Create Profile and save kit on Home computer without contacts", true,
      { "Download": "Alex contacts", "Home computer": "Alex contacts", "Save again": null }],
    // The page asks for a first Profile, and the buttons do not say so yet.
    ["Download Recovery Kit", "Save kit on Home computer", true, { "Download": null, "Home computer": null, "Save again": null }],
    ["Save kit without contacts", "Save kit on Home computer without contacts", true, { "Download": null, "Home computer": null, "Save again": null }],
  ]) for (const [which, options] of Object.entries(press)) {
    const { context, shown, button } = saveFlow(() => ({ included: { people_identity: true } }));
    const saveLocal = {};
    Object.assign(context, { recoverySaveLocalButton: saveLocal, recoveryProfileRequired: required, recoveryProfileName: { value: "Alex" } });
    const status = context.fetchJson;
    context.fetchJson = async (...asked) => ({ ...await status(...asked), local_archive_export_available: true });
    vm.runInContext(real, context);
    // What a button agrees to goes with it and not with its words, which are in the person's language.
    context.setRecoveryButton(label, false, { creates: label.startsWith("Create Profile"), leavesOut: label.endsWith("without contacts") ? ["contacts"] : [] });
    assert.deepEqual([button.textContent, saveLocal.textContent], [label, local]);
    await context.onRecoveryDownload(options);
    const sent = shown.sent[0], approved = shown.approvals[0];
    const named = (it) => it ? [it.profile_display_name, it.leave_out?.map((part) => part.replace("_", " "))].flat().filter(Boolean).join(" ") : null;
    assert.equal(named(sent), sends[which], `${which}: ${label}`);
    assert.equal(named(approved), sends[which], `${which}: ${label}, as the passkey approves it`);
  }
});

test("a first kit that cannot have a part asks again with a button that still names the Profile", async () => {
  const { context, shown, button } = saveFlow((body) => {
    if (!body.leave_out) throw new Error("request failed: 500 Home cannot read your contacts now, so this Recovery Kit would not have them. You can save it without them.");
    return { included: { people_identity: true, left_out: body.leave_out } };
  });
  Object.assign(context, { recoveryProfileRequired: true, recoveryProfileName: { value: "Alex" } });
  context.setRecoveryButton("Create Profile and save kit", false, { creates: true });
  assert.equal(await context.onRecoveryDownload(), false);
  assert.equal(button.textContent, "Create Profile and save kit without contacts");
  assert.equal(await context.onRecoveryDownload(), true);
  assert.deepEqual([shown.sent.at(-1).profile_display_name, ...shown.sent.at(-1).leave_out], ["Alex", "contacts"]);
});

test("a new kit during an unfinished recovery does not replace the kit it needs", async () => {
  const { context, shown } = saveFlow(() => ({ included: { people_identity: true } }));
  shown.actions = ["finish_recovery_import"];
  assert.equal(await context.onRecoveryDownload(), true);
  await context.onRecoveryKitSaved();
  assert.match(shown.note, / Recovery is not finished: keep the kit you recovered with, and import it again\.$/);
  shown.actions = [];
  await context.onRecoveryDownload();
  await context.onRecoveryKitSaved();
  assert.equal(shown.note, "Recovery Kit saved as kit.json. Store it offline. It includes your Profile.");
});

test("a kit is not called whole when something was made after it in another window", async () => {
  const { context, shown } = saveFlow(() => ({ included: { people_identity: true } }));
  const saved = async (change) => {
    Object.assign(shown, { actions: [], creator: undefined, silent: false });
    await context.onRecoveryDownload();
    Object.assign(shown, change);
    await context.onRecoveryKitSaved();
    return [shown.status, shown.note];
  };
  assert.deepEqual(await saved({ actions: ["download_recovery_kit_with_wallet_keys"] }), ["Kit is out of date",
    "Recovery Kit saved as kit.json. Keep it. Save a new kit. A Wallet address was made or imported here after the last one was saved."]);
  assert.deepEqual(await saved({ creator: { status: "outdated", missing_count: 1 } }), ["Needs attention",
    "Recovery Kit saved as kit.json. Keep it. Recovery records for 1 minted item are missing from your last kit. Save a new Recovery Kit to include them."]);
  const whole = ["", "Recovery Kit saved as kit.json. Store it offline. It includes your Profile."];
  assert.deepEqual(await saved({}), whole);
  // The file is there, also when Home does not answer the look after it.
  assert.deepEqual(await saved({ silent: true }), whole);
});

test("a locked kit asks for its password before the passkey, also when the question about the account stood there", async () => {
  const kit = { schema: "elastos.full-recovery-bundle.package/v1", principal_id: "person:other", localhost_root: "localhost://Users/other" };
  const shown = { asked: 0, focused: 0 };
  let password = "";
  const context = vm.createContext({
    ...KIT_FILES, hasShellAccess: () => true, readText: value => typeof value === "string" ? value.trim() : "",
    readRecoveryKitFile: async () => kit, clearRecoveryPending() {}, recoveryDownloadPassword: () => password,
    recoveryPasswordInput: { focus: () => { shown.focused += 1; } }, recoveryImportInput: { value: "" }, recoveryAttachButton: { disabled: false },
    recoveryCancelButton: { disabled: false }, AbortController, setTimeout, clearTimeout,
    recoveryExportBusy: false, pendingRecoveryImport: null, showRecoveryStatus: text => { shown.status = text; }, showRecoveryNote: text => { shown.note = text; },
    fetchJson: async () => { shown.asked += 1; throw new Error("Home was asked"); }, shellHeaders: () => ({}),
  });
  vm.runInContext(source.slice(source.indexOf("async function onRecoveryImport("), source.indexOf("async function submitRecoveryImport(")), context);
  vm.runInContext(recoverySource, context);
  await context.onRecoveryImport({ target: { files: [{}] } });
  assert.deepEqual({ ...shown }, { asked: 0, focused: 1, status: "Import failed", note: "Enter the Recovery Kit password, then choose the file again." });
  // The password was there for the choice and is gone at "Recover account".
  context.pendingRecoveryImport = { imported: kit };
  await context.onRecoveryAttach();
  assert.deepEqual([shown.asked, shown.focused, shown.note], [0, 2, "Enter the Recovery Kit password, then go on."]);
  assert.equal(context.recoveryAttachButton.disabled, false);
  password = "a password";
  await context.onRecoveryAttach();
  await context.onRecoveryImport({ target: { files: [{}] } });
  assert.equal(shown.asked, 2);
});

test("System shows Home's own sentence, and its own words for everything else", () => {
  const note = { hidden: true, textContent: "", dataset: {} };
  const context = vm.createContext({ recoveryNoteNode: note, agentReply });
  vm.runInContext([
    recoverySource,
    source.slice(source.indexOf("function readText(value) {"), source.indexOf("const HOSTED_KEY_CHECK_PENDING")),
    source.slice(source.indexOf("function showRecoveryNote(message, tone) {"), source.indexOf("async function refreshChainNetworks(")),
  ].join("\n"), context);
  // What Home answers to Download Recovery Kit when a protected file is damaged.
  const kit = "Home could not prepare your Recovery Kit: Documents/schema 500 provider.pdf does not carry the label this Home writes on encrypted files: it may be damaged, written by other software, or your own file that looks like one. Otherwise move it out of your Home's data folder; if it is your own unencrypted file, upload it again in Library. After that, select Download Recovery Kit again; you will approve with your passkey again.";
  context.showRecoveryNote(context.recoveryRefusal(new Error(`request failed: 409 ${kit}`)), "error");
  assert.equal(note.textContent, kit);
  for (const asks of ["Enter the Recovery Kit password, then choose the file again.", "Enter the Recovery Kit password, then go on."]) {
    context.showRecoveryNote(asks, "error");
    assert.equal(note.textContent, asks);
  }

  const shown = (answer) => context.publicSystemError(new Error(`request failed: ${answer}`), "In System's words.");
  assert.equal(shown("409 Another change is being saved. Try again."), "Another change is being saved. Try again.");
  for (const answer of [
    "500 active shell is not a launchable shell",
    '409 {"error":"Another change is being saved."}',
    "502 <html>Bad gateway.</html>",
    "503 Service Unavailable",
    "409 The provider did not answer.",
    "409 The network is off.",
  ]) assert.equal(shown(answer), "In System's words.", answer);
});

test("System Security reads both kit formats and keeps the password on the package request", async () => {
  const status = { principal_id: "person:owner", localhost_root: "localhost://owner" };
  const password = "fixture pass ".repeat(100).trim();
  const requests = [];
  const notes = [];
  let statusReads = 0;
  const picker = { files: [], value: "" };
  const context = vm.createContext({
    hasShellAccess: () => true,
    clearRecoveryPending() {},
    showRecoveryStatus() {},
    showRecoveryNote: message => notes.push(message),
    shellHeaders: () => ({}),
    fetchJson: async () => { statusReads++; return status; },
    LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, readRecoveryKitFile, recoveryKitKind,
    readText: value => typeof value === "string" ? value.trim() : "",
    recoveryDownloadPassword: () => password,
    recoveryExportBusy: false,
    pendingRecoveryImport: null,
    recoveryImportInput: picker,
    AbortController, setTimeout, clearTimeout,
    submitRecoveryImport: async body => { requests.push(structuredClone(body)); },
    recoveryImportIsComplete: () => true,
  });
  const handler = source.slice(source.indexOf("async function onRecoveryImport("), source.indexOf("async function onRecoveryAttach("));
  const plan = source.slice(source.indexOf("function recoveryImportPlan("), source.indexOf("async function exportFullRecoveryBundle("));
  const request = source.slice(source.indexOf("function fullRecoveryImportRequest("), source.indexOf("function recoveryImportSuccessMessage("));
  vm.runInContext(handler + plan + request, context);
  picker.files = [new Blob(["{"])];
  await context.onRecoveryImport({ target: picker });
  assert.equal(notes.at(-1), "Choose a valid full Recovery Kit JSON file.");
  const block = new Blob([" ".repeat(1024 * 1024)]);
  picker.files = [new Blob(['{"value":"', ...Array(MAX_RECOVERY_KIT_FILE_BYTES / block.size).fill(block), '"}'])];
  await context.onRecoveryImport({ target: picker });
  assert.equal(notes.at(-1), RECOVERY_KIT_SIZE_MESSAGE);
  assert.equal(statusReads, 0);
  assert.equal(requests.length, 0);
  for (const [field, schema] of [
    ["bundle", "elastos.full-recovery-bundle/v1"],
    ["package", "elastos.full-recovery-bundle.package/v1"],
  ]) {
    const kit = { schema, ...status, bundle_id: "fixture" };
    picker.files = [new Blob([" ".repeat(1024 * 1024), JSON.stringify(kit, null, 2)])];
    await context.onRecoveryImport({ target: picker });
    assert.deepEqual(requests.at(-1)[field], kit);
    assert.equal(requests.at(-1).password, field === "package" ? password : undefined);
  }
  assert.equal(requests.length, 2);
  for (const kind of ["bundle", "package"]) {
    const ref = { schema: LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, has_profile: false, kind, ...status, bytes: 64_000_000,
      sha256: "a".repeat(64), capability: "c".repeat(64), filename: "a".repeat(64) + ".json" };
    picker.files = [new Blob([JSON.stringify(ref)])];
    await context.onRecoveryImport({ target: picker });
    assert.deepEqual(requests.at(-1)[kind], ref);
    assert.equal(Object.hasOwn(requests.at(-1), "require_profile"), false);
    assert.equal(requests.at(-1).password, kind === "package" ? password : undefined);
  }
  assert.equal(requests.length, 4);
  context.recoveryDownloadPassword = () => "";
  context.recoveryPasswordInput = { focus() {} };
  await context.onRecoveryImport({ target: picker });
  assert.match(notes.at(-1), /Enter the Recovery Kit password/);
  assert.equal(requests.length, 4);
});

test("full Recovery Kit import sends a fresh passkey approval bound to the exact request", async () => {
  const approvals = [];
  const posts = [];
  const response = {
    schema: "elastos.full-recovery-bundle.import.response/v2",
    status: "imported",
    wallet_restore: { status: "complete", imported_count: 0 },
    runtime_audit: { status: "complete" },
  };
  const context = vm.createContext({
    apiHomeToken: "system-token",
    crypto: globalThis.crypto,
    TextEncoder,
    recoveryPasswordInput: null,
    clearRecoveryPassword() {},
    readText: value => typeof value === "string" ? value.trim() : "",
    shellHeaders: extra => ({ "x-elastos-home-token": "system-token", ...extra }),
    requestPasskeyStepUp: async (operation, request) => {
      approvals.push({ operation, request: structuredClone(request) });
      return "fresh-import-proof";
    },
    fetchJson: async (url, init) => {
      posts.push({ url, ...init });
      return response;
    },
    freshRecoveryStatus: async () => null,
    setRecoveryStatus: () => {},
    renderLocalRecoveryArchives: () => {},
    clearRecoveryPending: () => {},
    recoveryStatusSnapshot: null,
    recoveryCancelButton: null, recoveryAttachButton: null,
    AbortController, setTimeout, clearTimeout,
    systemSummaryInFlight: null,
    refreshSystemSummary: async () => {},
    refreshAccountList: async () => {},
    notifyHomeSummaryChanged: () => {},
    recoveryImportIsComplete: () => true,
    recoveryImportSuccessMessage: () => "Recovery Kit imported.",
    showRecoveryStatus: () => {},
    showRecoveryNote: () => {},
  });
  vm.runInContext(recoveryImport, context);
  const request = {
    schema: "elastos.full-recovery-bundle.import.request/v1",
    principal_id: "person:owner",
    localhost_root: "localhost://owner",
    reassign_to_current_principal: false,
    bundle: { schema: "elastos.full-recovery-bundle/v1", bundle_id: "fixture" },
  };

  await context.submitRecoveryImport(request);

  assert.deepEqual(approvals, [{
    operation: "auth.full-recovery-bundle.import",
    request: {
      schema: "elastos.full-recovery-bundle.import.step-up-intent/v1",
      request_sha256: "sha256:fd0fc10eedf101f1007c54da28c907e14ec14dc1996c28ebcf436a1041ca59d2",
    },
  }]);
  assert.equal(posts.length, 1);
  assert.equal(posts[0].url, "/api/auth/recovery/full-import");
  assert.equal(posts[0].headers["x-elastos-step-up-token"], "fresh-import-proof");
  assert.deepEqual(JSON.parse(posts[0].body), {
    ...request,
    package: null,
    password: null,
    did_recovery_proof: null,
  });

  approvals.length = 0;
  posts.length = 0;
  const largePackage = {
    schema: "elastos.full-recovery-bundle.package/v1",
    ciphertext: "a".repeat(128 * 1024),
  };
  await context.submitRecoveryImport({
    schema: request.schema,
    principal_id: request.principal_id,
    localhost_root: request.localhost_root,
    package: largePackage,
    password: "fixture password",
    reassign_to_current_principal: false,
  });
  assert.equal(approvals.length, 1);
  assert.equal(approvals[0].operation, "auth.full-recovery-bundle.import");
  assert.equal(approvals[0].request.schema, "elastos.full-recovery-bundle.import.step-up-intent/v1");
  assert.match(approvals[0].request.request_sha256, /^sha256:[0-9a-f]{64}$/);
  assert(JSON.stringify(approvals[0]).length < 1024, "large encrypted kits use a compact approval intent");
  assert.equal(JSON.parse(posts[0].body).package.ciphertext.length, 128 * 1024);

  const ref = { schema: LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA, has_profile: false, kind: "bundle", bytes: 50_000_000,
    principal_id: request.principal_id, localhost_root: request.localhost_root, sha256: "a".repeat(64), capability: "c".repeat(64), filename: "a".repeat(64) + ".json" };
  await context.submitRecoveryImport({ ...request, bundle: ref });
  const body = posts.at(-1).body;
  assert.deepEqual(JSON.parse(body).bundle, ref);
  assert.equal(approvals.at(-1).request.request_sha256, "sha256:" + createHash("sha256").update(body).digest("hex"));
  assert(!JSON.stringify(approvals.at(-1)).includes(ref.capability));
});

test("recovery download restores status after a non-cancel failure and refreshes after success", () => {
  const fragment = source.slice(
    source.indexOf("async function onRecoveryDownload("),
    source.indexOf("async function onRecoveryImport("),
  );
  assert.match(fragment, /recoveryStatusSnapshot/);
  assert.match(fragment, /showRecoveryStatus\("Error", "error"\)/);
  assert.doesNotMatch(fragment, /if\s*\(saveToHome\)\s*setRecoveryStatus\(status\)/);
  assert.match(fragment, /freshStatus[\s\S]*setRecoveryStatus\(freshStatus\)/);
});

test("System surfaces outdated, unknown, and unavailable creator Recovery Kit coverage", () => {
  const outdated = render({
    ...ready,
    creator_kit_coverage: { status: "outdated", finalized_count: 2, missing_count: 1, unavailable_count: 0 },
  });
  assert.equal(outdated.status, "Needs attention");
  assert.match(outdated.note, /1 minted item.*missing from your last kit/);

  const unknown = render({
    ...ready,
    creator_kit_coverage: { status: "unknown", finalized_count: 1, missing_count: 0, unavailable_count: 0 },
  });
  assert.equal(unknown.status, "Needs attention");
  assert.match(unknown.note, /cannot verify which creator recovery records/);

  const unavailableCount = render({
    ...ready,
    creator_kit_coverage: { status: "unavailable", finalized_count: 2, missing_count: 2, unavailable_count: 2 },
  });
  assert.equal(unavailableCount.status, "Needs attention");
  assert.match(unavailableCount.note, /2 minted items are unavailable/);

  const unavailableCheck = render({
    ...ready,
    creator_kit_coverage: { status: "unavailable", finalized_count: 0, missing_count: 0, unavailable_count: 0 },
  });
  assert.match(unavailableCheck.note, /could not check creator Recovery Kit coverage/);

  const current = render({
    ...ready,
    creator_kit_coverage: { status: "current", finalized_count: 1, missing_count: 0, unavailable_count: 0 },
  });
  assert.equal(current.status, "");
  assert.match(current.note, /available creator recovery records/);
});

test("System labels saved plain-text and encrypted local Recovery Kits and reveals remove list", () => {
  const created = [];
  const childrenByNode = new Map();
  const makeNode = (tag) => ({
    tag,
    children: [],
    dataset: {},
    replaceChildren() { this.children = []; },
    append(...items) { this.children.push(...items); },
  });
  const container = makeNode("div");
  const context = vm.createContext({
    recoverySaveLocalButton: {},
    recoveryLocalArchivesNode: container,
    document: { createElement: makeNode },
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false, recoveryProfileSetup: {},
    readText: value => typeof value === "string" ? value.trim() : "",
    showRecoveryStatus: () => {},
    showRecoveryNote: () => {},
    setRecoveryButton: () => {},
  });
  const plainSha = "a".repeat(64);
  const encSha = "b".repeat(64);
  vm.runInContext(`${profileSetup}\n${controller}\nsetRecoveryStatus(${JSON.stringify({
    ...ready,
    local_saved_archives: [
      { folder: "recovery-kit-transfer", sha256: plainSha, filename: `${plainSha}.json`, bytes: 4096, kind: "bundle", encrypted: false },
      { folder: "recovery-kit-transfer", sha256: encSha, filename: `${encSha}.json`, bytes: 2048, kind: "package", encrypted: true },
    ],
  })});`, context);
  assert.equal(container.hidden, false);
  const serialized = JSON.stringify(container.children);
  assert.match(serialized, /Plain text \(not encrypted; no password was set\)/);
  assert.match(serialized, /Password-protected/);
  assert.match(serialized, /Remove from Home computer/);

  vm.runInContext(`setRecoveryStatus(${JSON.stringify({ ...ready, local_saved_archives: [] })});`, context);
  assert.equal(container.hidden, true);
  assert.equal(container.children.length, 0);
});

test("a kit that the passkey did not approve is not sent, and the typed password stays", async () => {
  const said = "You did not confirm with your passkey, so Home did not go on.";
  const page = recoveryFlow({ requestPasskeyStepUp: async () => { throw new Error(said); } });
  page.context.recoveryPasswordInput.value = "kit password";
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
  assert.equal(page.posts.length, 0);
  assert.equal(page.statusNode.textContent, "Import failed");
  assert.equal(page.note.textContent, said);
  assert.equal(page.context.recoveryPasswordInput.value, "kit password");
});

test("the passkey answers for the kit that was chosen first", async () => {
  let answer;
  const page = recoveryFlow({ requestPasskeyStepUp: () => new Promise((resolve) => { answer = resolve; }) });
  const first = page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
  const late = Date.now() + 5_000;
  while (!answer) {
    assert.ok(Date.now() < late, "System asks for no passkey");
    await new Promise((resolve) => setImmediate(resolve));
  }
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  assert.match(page.note.textContent, /^Home is still busy with the first kit\./);
  assert.equal(page.posts.length, 0);
  answer("fresh-import-proof");
  await first;
  assert.equal(page.posts.length, 1);
  assert.equal(JSON.parse(page.posts[0].body).bundle.principal_id, "person:current");
  assert.equal(page.note.textContent, "Recovery Kit imported.");
  // The next file is taken again.
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  assert.match(page.pending.textContent, /another Home account/);
  // A kit that is being saved comes first too: its yes may be for a first Profile.
  const saving = recoveryFlow();
  saving.context.recoveryExportBusy = true;
  await saving.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
  assert.match(saving.note.textContent, /^Home is still busy with the first kit\./);
  assert.deepEqual([saving.calls.length, saving.posts.length], [0, 0]);
});

test("Cancel takes the buttons away, and no sentence stays that sends the person to them", async () => {
  const walletIsMissing = { wallet_restore: { status: "incomplete", expected_count: 2 } };
  const people = { people_identity_restore: { status: "incomplete" }, left_in_kit: "Your kit also holds more." };
  const record = { runtime_audit: { status: "incomplete", retry_token: "again" } };
  // Home's own status knows only of Wallet keys that it waits for. What it knows it says itself.
  const waits = { principal_id: "person:current", localhost_root: "localhost://Users/current", required_actions: ["finish_recovery_import"] };
  for (const [importResponse, status] of [[walletIsMissing], [people], [record], [walletIsMissing, waits], [{ ...walletIsMissing, ...people }, waits]]) {
    let answer = null, asked = () => {};
    const page = recoveryFlow({ importResponse, fetchJson: status && (async () => status), requestPasskeyStepUp: () => { asked(); return answer || Promise.resolve("proof"); } });
    // What the person reads after Cancel, with System's own functions.
    Object.assign(page.context, { recoverySaveLocalButton: null, recoveryProfileStatus: "ready", recoveryProfileRequired: false, recoveryProfileSetup: null });
    const own = (name) => source.slice(source.indexOf(`function ${name}(`), source.indexOf("\n}\n", source.indexOf(`function ${name}(`)) + 3);
    vm.runInContext(["setRecoveryStatus", "recoveryUnfinished", "showRecoveryProfileSetup", "recoveryAttentionNote"].map(own).join("\n"), page.context);
    await page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
    assert.equal(page.pending.hidden, false);

    // Once Home asks for the passkey, that question is the place to say no.
    let done;
    answer = new Promise((resolve) => { done = resolve; });
    const question = new Promise((resolve) => { asked = resolve; });
    const again = page.context.onRecoveryAttach();
    await question;
    page.context.onRecoveryCancel();
    assert.equal(page.pending.hidden, false);
    done("proof");
    await again;
    assert.equal(page.posts.length, 2);

    const before = page.note.textContent;
    assert.match(before, /^Your account was recovered|^Your account and Wallet were recovered/);
    page.context.onRecoveryCancel();
    assert.equal(page.pending.hidden, true);
    const said = page.note.textContent;
    assert.doesNotMatch(said, /Retry|below/);
    // Home's own words name the Wallet keys, and not the contacts.
    if (status && !importResponse.people_identity_restore) assert.match(said, /^Recovery is not finished\. Import the same Recovery Kit again, and keep that file/);
    else {
      assert.match(said, /To go on later, import the same Recovery Kit again\./);
      assert.equal(said.slice(0, 40), before.slice(0, 40));
    }
    assert.equal(page.statusNode.textContent, "Not finished");
  }
  // A question that is answered with Cancel leaves nothing of itself.
  const page = recoveryFlow();
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  assert.equal(page.statusNode.textContent, "Review");
  page.context.onRecoveryCancel();
  assert.deepEqual([page.pending.hidden, page.statusNode.textContent, page.note.textContent], [true, "", ""]);
  assert.match(source, /recoveryCancelButton\.addEventListener\("click", onRecoveryCancel\)/);
});

test("Cancel before Home was looked at again says what this recovery still lacks, and so does every later drawing", async () => {
  const own = (name) => source.slice(source.indexOf(`function ${name}(`), source.indexOf("\n}\n", source.indexOf(`function ${name}(`)) + 3);
  for (const [importResponse, lacks] of [
    [{ runtime_audit: { status: "incomplete", retry_token: "again" } }, /^Your account and Wallet were recovered\. Only this Home's recovery record did not save\./],
    [{ people_identity_restore: { status: "incomplete" }, left_in_kit: LEFT }, /your Profile or contacts are not back yet.*Not everything in this Recovery Kit came back/],
    [{ wallet_restore: { status: "incomplete", expected_count: 2 } }, /none of its 2 Wallet keys/],
  ]) {
    // Home does not answer the look after the kit, or it fails.
    for (const fails of [false, true]) {
      let silent = false, refuse, sawLook;
      const looked = new Promise((done) => { sawLook = done; });
      const account = { principal_id: "person:current", localhost_root: "localhost://Users/current" };
      const page = recoveryFlow({ importResponse, fetchJson: () => silent ? new Promise((_, reject) => { refuse = reject; sawLook(); }) : account });
      Object.assign(page.context, { recoverySaveLocalButton: null, recoveryProfileStatus: "ready", recoveryProfileRequired: false, recoveryProfileSetup: null,
        refreshSystemSummary: async () => { silent = true; } });
      vm.runInContext(["setRecoveryStatus", "recoveryUnfinished", "showRecoveryProfileSetup", "recoveryAttentionNote"].map(own).join("\n"), page.context);
      const chosen = page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
      await Promise.race([looked, chosen]);
      assert.ok(refuse, "System looks at Home again after the kit");
      assert.equal(page.pending.hidden, false);
      assert.match(page.note.textContent, lacks);
      if (fails) { refuse(new Error("request failed: 503")); await chosen; }
      page.context.onRecoveryCancel();
      await chosen;
      const said = page.note.textContent;
      assert.match(said, lacks);
      assert.match(said, /To go on later, import the same Recovery Kit again\./);
      assert.doesNotMatch(said, /Retry|below|may have Wallet keys/);
      assert.deepEqual([page.statusNode.textContent, page.pending.hidden], ["Not finished", true]);
      page.note.textContent = "";
      page.context.setRecoveryStatus(page.context.recoveryStatusSnapshot);
      assert.equal(page.note.textContent, said);
    }
  }
});

test("a Profile that cannot be checked hides nothing of what an import still lacks", async () => {
  const own = (name) => source.slice(source.indexOf(`function ${name}(`), source.indexOf("\n}\n", source.indexOf(`function ${name}(`)) + 3);
  const account = { principal_id: "person:current", localhost_root: "localhost://Users/current" };
  const LACKS = /your Profile or contacts are not back yet/;
  // After the import Home does not answer the look any more, or it says only that the recovery is not finished.
  for (const later of [null, { ...account, required_actions: ["finish_recovery_import"] }]) {
    let checked = false;
    const buttons = [];
    const page = recoveryFlow({ importResponse: { people_identity_restore: { status: "incomplete" } }, fetchJson: () => {
      if (!checked) return account;
      if (later) return later;
      throw new Error("request failed: 503");
    } });
    Object.assign(page.context, { recoverySaveLocalButton: null, recoveryProfileStatus: "ready", recoveryProfileRequired: false, recoveryProfileSetup: null,
      setRecoveryButton: (label, disabled) => buttons.push([label, disabled]),
      refreshSystemSummary: async () => { checked = true; page.context.recoveryProfileStatus = "unavailable"; } });
    vm.runInContext(["setRecoveryStatus", "recoveryUnfinished", "showRecoveryProfileSetup", "recoveryAttentionNote"].map(own).join("\n"), page.context);
    await page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
    assert.match(page.note.textContent, LACKS);
    page.context.onRecoveryCancel();
    assert.deepEqual([page.statusNode.textContent, page.pending.hidden], ["Not finished", true]);
    assert.match(page.note.textContent, LACKS);
    assert.deepEqual(buttons.at(-1), ["Download Recovery Kit", true], "no kit is saved while the Profile cannot be checked");
    if (later) continue;
    page.note.textContent = "";
    page.context.setRecoveryStatus(page.context.recoveryStatusSnapshot);
    assert.match(page.note.textContent, LACKS, "every later drawing says it");
  }
});

test("a guest reads who can bring another account here, before any passkey question", async () => {
  const needsAdmin = "Only an admin of this Home can bring another account here. Ask an admin to make this account an admin too, then import your kit again.";
  let asked = 0;
  const page = recoveryFlow({ role: "guest", requestPasskeyStepUp: async () => { asked += 1; return "proof"; } });
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  assert.equal(page.note.textContent, needsAdmin);
  assert.equal(page.pending.hidden, true);
  assert.deepEqual([asked, page.posts.length], [0, 0]);
  // Their own kit is theirs to bring back.
  await page.context.onRecoveryImport({ target: { files: [kitFile("person:current", "localhost://Users/current")] } });
  assert.deepEqual([asked, page.posts.length], [1, 1]);
  // Home says the same when the role changed since System opened.
  const refusal = "admin passkey required for full recovery bundle reassignment";
  assert.equal(recoveryPage(false).refusal({ message: `request failed: 403 ${refusal}` }), needsAdmin);
  const rust = readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8");
  assert.equal(rust.includes(`"${refusal}"`), true);
});

test("a kit of another account goes by the role that Home gives now, not the one System opened with", async () => {
  const choose = (page) => page.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  // Made admin while System stays open: the question comes at once.
  const promoted = recoveryFlow({ openedAs: "guest", role: "admin" });
  await choose(promoted);
  assert.equal(promoted.pending.hidden, false);
  assert.match(promoted.pending.textContent, /another Home account/);
  assert.doesNotMatch(promoted.note.textContent, /Only an admin/);
  // No admin any more: said before any passkey question.
  const lowered = recoveryFlow({ openedAs: "admin", role: "guest" });
  await choose(lowered);
  assert.match(lowered.note.textContent, /^Only an admin of this Home/);
  assert.equal(lowered.pending.hidden, true);
  // A look that failed is no answer about the role.
  const unknown = recoveryFlow({ openedAs: "guest", summary: async () => { throw new Error("request failed: 503"); } });
  await choose(unknown);
  assert.equal(unknown.statusNode.textContent, "Import failed");
  assert.doesNotMatch(unknown.note.textContent, /Only an admin/);
  assert.equal(unknown.pending.hidden, true);
});

test("after a kit is in, a Home that stays silent holds System up for 15 seconds at most", async () => {
  let silent = false, timer, isSilent;
  const quiet = new Promise((done) => { isSilent = done; });
  const over = [];
  const flow = recoveryFlow({ importResponse: { left_in_kit: LEFT }, fetchJson: () => silent ? new Promise(() => {}) : { principal_id: "person:current", localhost_root: "localhost://Users/current" } });
  Object.assign(flow.context, { setTimeout: (done, ms) => (timer = { done, ms }), clearTimeout: (one) => over.push(one),
    refreshSystemSummary: async () => { silent = true; isSilent(); } });
  await flow.context.onRecoveryImport({ target: { files: [kitFile("person:other", "localhost://Users/other")] } });
  const attached = flow.context.onRecoveryAttach();
  await Promise.race([quiet, attached]);
  assert.ok(silent);
  assert.deepEqual([flow.statusNode.textContent, flow.note.textContent, flow.pending.hidden], ["Account recovered", LEFT, true]);
  assert.equal(timer.ms, 15_000);
  timer.done();
  await attached;
  assert.equal(flow.note.textContent, LEFT);
  assert.ok(over.includes(timer), "its limit is over too");
});
