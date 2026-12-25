import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../capsules/system/browser/system.js", import.meta.url), "utf8");
const controller = source.slice(
  source.indexOf("const RECOVERY_ROOT_CHECKED_SENTENCE"),
  source.indexOf("async function onRecoveryDownload("),
);

function render(status) {
  const shown = {};
  const context = vm.createContext({
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false,
    readText: value => typeof value === "string" ? value.trim() : "",
    showRecoveryStatus: (text, tone) => { shown.status = text; shown.statusTone = tone; },
    showRecoveryNote: (text, tone) => { shown.note = text; shown.noteTone = tone; },
    setRecoveryButton: (label, disabled) => { shown.button = label; shown.disabled = disabled; },
  });
  vm.runInContext(`${controller}\nsetRecoveryStatus(${JSON.stringify(status)});`, context);
  return shown;
}

const ready = { recovery_configured: true, recovery_download_available: true, protection_configured: true, required_actions: [] };
const checked = "No unencrypted file was found in your protected Home folders, and each file there is labelled for this Home's current key. Each file's contents are checked when you open it.";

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
  assert.equal(shown.note, 'An earlier encryption step did not finish. Home will not start again until it is finished or undone. Reinstalling ElastOS does that and keeps your files. If the installer stops with "recovered an incomplete principal-root migration", run it once more.');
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
  const rust = readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8");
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

test("an import says what happens to the account in use, and which kit to save first", () => {
  const page = recoveryPage(false);
  const asked = page.pendingText({ kitRoot: "localhost://Users/ab" });
  assert.equal(asked, "This kit belongs to another Home account (localhost://Users/ab). Recover that account with this passkey? The passkey will then open that account, and no longer the one you use now.");
  const first = "Save this account's Recovery Kit first. Without it you cannot come back to its files and Wallet.";
  assert.equal(page.refusal({ message: `request failed: 409 Conflict ${first}` }), first);
  const rust = readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8");
  assert.equal(rust.includes(`const SAVE_THIS_KIT_FIRST: &str = "${first}";`), true);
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
    hasShellAccess: () => true,
    fetchJson: async (url) => {
      calls.push(String(url));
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
      if (String(url).includes("/api/auth/recovery/full-import")) {
        return {
          schema: "elastos.full-recovery-bundle.import.response/v2",
          status: "imported",
          wallet_restore: { status: "complete", imported_count: 0 },
          runtime_audit: { status: "complete" },
        };
      }
      throw new Error(`unexpected ${url}`);
    },
    shellHeaders: () => ({}),
    readText: (value) => (typeof value === "string" ? value.trim() : ""),
    shortText: (value) => (typeof value === "string" ? value.trim() : ""),
    publicSystemError: (value) => String((value && value.message) || value || ""),
    pendingRecoveryImport: null,
    recoveryImportInput: { value: "" },
    recoveryPasswordInput: { value: "" },
    recoveryPendingNode: pending,
    recoveryPendingTextNode: pending,
    recoveryNoteNode: note,
    recoveryStatusNode: statusNode,
    recoveryAttachButton: button,
    recoveryDownloadButton: null,
    recoveryExportBusy: false,
    setRecoveryStatus: () => {},
    focusRequestedSettingsAction: () => {},
    refreshSystemSummary: async () => {},
    refreshAccountList: async () => {},
    notifyHomeSummaryChanged: () => {},
  });
  const refreshSource = source.slice(
    source.indexOf("async function refreshRecoveryStatus("),
    source.indexOf("const RECOVERY_ROOT_CHECKED_SENTENCE"),
  );
  vm.runInContext(`${refreshSource}\n${flowSource}`, context);
  return { context, calls, pending, note };
}

function kitFile(principalId, root) {
  return {
    text: async () => JSON.stringify({
      schema: "elastos.full-recovery-bundle/v1",
      principal_id: principalId,
      localhost_root: root,
    }),
  };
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
    hasShellAccess: () => true,
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false,
    recoveryDownloadButton: { textContent: "Create Recovery Kit", disabled: false },
    recoveryExportBusy: false,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryImportInput: { value: "" },
    pendingRecoveryImport: null,
    recoveryNoteNode: note,
    clearRecoveryPending: () => {},
    setRecoveryButton: () => {},
    showRecoveryStatus: () => {},
    shellHeaders: () => ({}),
    recoveryDownloadPassword: () => "",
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
    hasShellAccess: () => true,
    recoveryProfileStatus: "ready",
    recoveryProfileRequired: false,
    recoveryDownloadButton: { textContent: "Create Recovery Kit", disabled: false },
    recoveryExportBusy: false,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryImportInput: { value: "" },
    pendingRecoveryImport: null,
    recoveryNoteNode: note,
    clearRecoveryPending: () => {},
    setRecoveryButton: () => {},
    showRecoveryStatus: () => {},
    shellHeaders: () => ({}),
    recoveryDownloadPassword: () => "",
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

test("System does not call a kit ready when Home cannot read its Wallet keys", () => {
  const shown = render({ ...ready, root_encrypted: true, required_actions: ["check_wallet_keys"] });
  assert.equal(shown.status, "Needs attention");
  assert.equal(shown.note, "Home cannot read its list of Wallet keys, so it cannot tell if your last Recovery Kit has them all. Keep every kit you saved.");
  assert.equal(shown.disabled, false);
});
