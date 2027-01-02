// The key of the person's own identity: the renewal file, and the exchange of a stolen key.
// Home decides everything here. This page only carries files between Home and the person.
import "./words.js";
const PATH = "/api/apps/system/identity-key";
const FAILED = say("system.home_did_not_answer_nothing_was_changed_try");

function reason(error) {
  try { return JSON.parse(error.detail).error || ""; } catch { return ""; }
}

async function digest(text) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(bytes)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function bindIdentityKey(document, fetchJson, shellHeaders, requestPasskeyStepUp, saveFile) {
  const section = document.querySelector("#identity-key");
  const part = (name) => section.querySelector(`[data-identity-key=${name}]`);
  const status = section.querySelector("[role=status]");
  const [state, make, making, keepFile, begin, exchange, thisRow, thisFile, without, next, nextFile, now, after, digits, contacts] = [
    "state", "make", "making", "keep-file", "begin", "exchange", "this-row", "this-file", "without",
    "next", "next-file", "now", "after", "digits", "contacts",
  ].map(part);
  let view = null;
  let busy = false;
  // What the person chose stays until the exchange is done, also when Home refuses something.
  let chosen = { file: null, next: null };

  const buttons = () => {
    for (const button of [make, keepFile, begin, thisFile, next, nextFile]) button.disabled = busy;
    now.disabled = busy || !chosen.next || (view?.renewal_file_kept && !chosen.file);
  };
  function show(shown) {
    view = shown;
    section.hidden = !view.has_profile;
    state.textContent = view.renewal_file_kept
      ? say("system.you_have_a_renewal_file_keep_it_apart_from")
      : say("system.you_have_no_renewal_file_yet_make_one_now");
    make.hidden = view.renewal_file_kept || !view.can_be_exchanged;
    if (view.renewal_file_kept) making.hidden = true;
    begin.hidden = !view.can_be_exchanged || !exchange.hidden;
    thisRow.hidden = !view.renewal_file_kept;
    without.hidden = view.renewal_file_kept;
    after.hidden = !view.exchanges;
    digits.textContent = view.digits ?? "";
    // Unknown is not "no": only a contact whose Home answered counts as done.
    const waiting = view.contacts.filter((contact) => contact.confirmed !== true).map((contact) => contact.name);
    contacts.textContent = !view.contacts.length ? ""
      : waiting.length ? say("system.not_confirmed_yet_waiting", { waiting: waiting.join(", ") }) : say("system.all_your_contacts_have_your_new_key");
    buttons();
  }
  async function act(work) {
    if (busy) return;
    busy = true;
    status.textContent = "";
    buttons();
    try {
      await work();
    } catch (error) {
      status.textContent = reason(error) || (error.status ? FAILED : error.message || FAILED);
    } finally {
      busy = false;
      buttons();
    }
  }
  const text = async (input) => {
    const file = input.files?.[0];
    input.value = "";
    return file ? file.text() : null;
  };
  async function made(afterExchange, name) {
    const { file } = await fetchJson(`${PATH}/file`, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ after_exchange: afterExchange }),
    });
    saveFile(name, file);
  }
  make.onclick = () => act(async () => {
    await made(false, "elastos-renewal-file.json");
    making.hidden = false;
  });
  keepFile.onchange = () => act(async () => {
    const file = await text(keepFile);
    if (!file) return;
    status.textContent = say("system.confirm_the_renewal_file_with_your_passkey");
    const stepUpToken = await requestPasskeyStepUp("system.identity_key.keep_file", { file: await digest(file) });
    show(await fetchJson(`${PATH}/keep`, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ file, step_up_token: stepUpToken }),
    }));
    status.textContent = say("system.home_tells_your_contacts_now_put_the_file_in");
  });
  begin.onclick = () => {
    exchange.hidden = false;
    begin.hidden = true;
    status.textContent = "";
    buttons();
  };
  thisFile.onchange = () => act(async () => {
    const file = await text(thisFile);
    if (file) chosen.file = file;
    if (chosen.file) status.textContent = say("system.your_renewal_file_is_chosen");
  });
  next.onclick = () => act(async () => {
    await made(true, "elastos-renewal-file-next.json");
    // A new file replaces the one before it.
    chosen.next = null;
    status.textContent = say("system.save_the_new_file_then_choose_it_below");
  });
  nextFile.onchange = () => act(async () => {
    const file = await text(nextFile);
    if (file) chosen.next = file;
    if (chosen.next) status.textContent = say("system.the_file_for_the_next_time_is_chosen");
  });
  now.onclick = () => act(async () => {
    const files = { file: view.renewal_file_kept ? chosen.file : null, next_file: chosen.next };
    status.textContent = say("system.confirm_the_exchange_with_your_passkey");
    const stepUpToken = await requestPasskeyStepUp("system.identity_key.exchange", {
      file: files.file === null ? null : await digest(files.file), next_file: await digest(files.next_file),
    });
    const shown = await fetchJson(PATH, {
      method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify({ ...files, step_up_token: stepUpToken }),
    });
    chosen = { file: null, next: null };
    exchange.hidden = true;
    show(shown);
    status.textContent = files.file === null
      ? say("system.your_key_is_exchanged_each_contact_has_to_ask")
      : say("system.your_key_is_exchanged_contacts_who_know_your");
  });
  const load = async () => {
    if (busy) return;
    try {
      show(await fetchJson(PATH, { headers: shellHeaders() }));
    } catch (error) {
      // Somebody without a passkey sees no such part. A Home that cannot say keeps what stands here.
      if (error.status === 403) section.hidden = true;
      else if (!section.hidden) status.textContent = reason(error) || FAILED;
    }
  };
  // The files that were chosen go with the page.
  const forget = () => { chosen = { file: null, next: null }; };
  return Object.assign(load, { forget });
}
