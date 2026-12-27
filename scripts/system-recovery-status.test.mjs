import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../capsules/system/browser/system.js", import.meta.url), "utf8");
const controller = source.slice(
  source.indexOf("const RECOVERY_ROOT_CHECKED_SENTENCE"),
  source.indexOf("async function onRecoveryDownload("),
);
const recoveryImport = source.slice(
  source.indexOf("async function submitRecoveryImport("),
  source.indexOf("function recoveryImportPlan("),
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

const LEFT = "Not everything in this Recovery Kit came back. This version of Home cannot use the keys of what you published in Creator. Keep this kit, and import it again when a later version can.";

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
      choices: 0,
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
  const rust = readFileSync(new URL("../elastos/crates/elastos-server/src/api/auth_gateway.rs", import.meta.url), "utf8");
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
  assert.equal(texts[0], "Your account was recovered, but your Profile and contacts are not back yet. This is not a complete account restore.");
  assert.equal(texts[1], "Your account and Wallet were recovered. Only this Home's recovery record did not save. Choose Retry Recovery completion below to finish it.");
  assert.equal(texts[2], "Your account was recovered, but none of its 3 Wallet keys. Wallet did not respond. This Home's recovery record did not save either. Choose Retry Recovery completion below.");
  for (const text of texts) assert.doesNotMatch(text, /\b(root|provider|runtime|audit|authority|identity)\b/i);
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
    requestPasskeyStepUp: options.requestPasskeyStepUp || (async () => "fresh-import-proof"),
    currentAccess: { role: options.openedAs || options.role || "admin" },
    setAccessPolicy: (access) => { context.currentAccess = access; },
    readText: (value) => (typeof value === "string" ? value.trim() : ""),
    shortText: (value) => (typeof value === "string" ? value.trim() : ""),
    publicSystemError: (value) => String((value && value.message) || value || ""),
    pendingRecoveryImport: null,
    recoveryImportInput: { value: "" },
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryPendingNode: pending,
    recoveryPendingTextNode: pending,
    recoveryNoteNode: note,
    recoveryStatusNode: statusNode,
    recoveryAttachButton: button,
    recoveryDownloadButton: null,
    recoveryExportBusy: false,
    setRecoveryStatus: () => {},
    focusRequestedSettingsAction: () => {},
    systemSummaryInFlight: null,
    refreshSystemSummary: async () => {},
    refreshAccountList: async () => {},
    notifyHomeSummaryChanged: () => {},
  });
  const refreshSource = source.slice(
    source.indexOf("async function refreshRecoveryStatus("),
    source.indexOf("const RECOVERY_ROOT_CHECKED_SENTENCE"),
  );
  vm.runInContext(`${refreshSource}\n${flowSource}`, context);
  return { context, calls, posts, pending, note, statusNode };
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
    recoverySavingNode: null,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryImportInput: { value: "" },
    pendingRecoveryImport: null,
    currentAccess: { role: "admin" },
    crypto: globalThis.crypto,
    TextEncoder,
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
    recoverySavingNode: null,
    recoveryProfileName: null,
    recoveryPasswordInput: { value: "" },
    recoveryPasswordRepeat: { value: "" },
    recoveryImportInput: { value: "" },
    pendingRecoveryImport: null,
    currentAccess: { role: "admin" },
    crypto: globalThis.crypto,
    TextEncoder,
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

test("an unfinished recovery asks for the same kit in System", () => {
  const shown = render({ ...ready, required_actions: ["finish_recovery_import"] });
  assert.equal(shown.status, "Not finished");
  assert.equal(shown.note, "Recovery is not finished. Import the same Recovery Kit again, and keep that file: it has Wallet accounts that this Home does not have yet.");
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
    hasShellAccess: () => true, recoveryProfileStatus: "ready", recoveryProfileRequired: false,
    recoveryDownloadButton: button, recoveryExportBusy: false, recoveryProfileName: null,
    recoveryPasswordInput: { value: "" }, recoveryImportInput: { value: "" }, pendingRecoveryImport: null,
    clearRecoveryPending() {}, shellHeaders: () => ({}), recoveryDownloadPassword: () => "",
    recoveryPasswordRepeat: { value: "" }, recoveryPasswordProblem: () => "", clearRecoveryPassword() {},
    readText: value => typeof value === "string" ? value.trim() : "",
    setRecoveryButton: (label, disabled) => { Object.assign(button, { textContent: label, disabled: disabled || context.recoveryExportBusy }); },
    showRecoveryStatus: text => { shown.status = text; },
    showRecoveryNote: text => { shown.note = text; },
    requestPasskeyStepUp: async (_, intent) => { shown.approvals.push(intent); return "step-up"; },
    downloadRecoveryKit: () => "kit.json", notifyHomeSummaryChanged() {}, refreshSystemSummary: async () => {},
    renderRecoveryProfileSetup() {}, refreshRecoveryStatus: async () => {},
    recoveryKitGiven: null, recoverySavingNode: { hidden: true }, recoverySavingTextNode: { textContent: "" },
    recoveryHaveFileButton: { disabled: false },
    fetchJson: async (url, init) => {
      if (url === "/api/auth/recovery/kit-saved") return { saved: true };
      if (String(url).includes("/api/auth/recovery/status")) {
        return { principal_id: "person:current", localhost_root: "localhost://Users/current", required_actions: shown.actions || [] };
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

test("System shows Home's own sentence, and its own words for everything else", () => {
  const note = { hidden: true, textContent: "", dataset: {} };
  const context = vm.createContext({ recoveryNoteNode: note });
  vm.runInContext([
    recoverySource,
    source.slice(source.indexOf("function readText(value) {"), source.indexOf("const HOSTED_KEY_CHECK_PENDING")),
    source.slice(source.indexOf("function showRecoveryNote(message, tone) {"), source.indexOf("async function refreshChainNetworks(")),
  ].join("\n"), context);
  // What Home answers to Download Recovery Kit when a protected file is damaged.
  const kit = "Home could not prepare your Recovery Kit: Documents/schema 500 provider.pdf does not carry the label this Home writes on encrypted files: it may be damaged, written by other software, or your own file that looks like one. Otherwise move it out of your Home's data folder; if it is your own unencrypted file, upload it again in Library. After that, select Download Recovery Kit again; you will approve with your passkey again.";
  context.showRecoveryNote(context.recoveryRefusal(new Error(`request failed: 409 ${kit}`)), "error");
  assert.equal(note.textContent, kit);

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
    clearRecoveryPassword: () => {},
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
    refreshRecoveryStatus: async () => {},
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
