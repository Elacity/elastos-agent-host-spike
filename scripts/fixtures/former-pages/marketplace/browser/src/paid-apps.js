// Paid apps in this Home: the owner's switch, and putting the pass of an app up
// for sale. Home checks everything, keeps one record for each pass and asks
// Wallet once. The first half of this file knows no page, the second half draws.
import "../words.js";
import "./paid-apps-words.js";
import { DECLINED_COPY, uint256Decimal } from "./listing.js";
import { priceText, shortKey } from "./app-pass.js";

const ROOT = "/api/apps/marketplace";
// What puts the item of a pass into the app. Only somebody who makes apps reads it.
const NEXT_COMMAND = say("marketplace.elastos_capsule_pass");
const POLL_MS = 4000;
const POLL_BUDGET_MS = 15 * 60 * 1000;

const REFUSALS = {
  paid_apps_off: say("marketplace.paid_apps_are_off_in_this_home_turn_them_on"),
  not_switched: say("marketplace.home_could_not_turn_this_on_or_off_so_all_is"),
  bad_name: say("marketplace.an_app_cannot_have_this_name_write_the_name"),
  bad_price: say("marketplace.write_the_price_as_a_number_with_a_point_for"),
  bad_copies: say("marketplace.write_how_many_passes_there_are_a_whole"),
  bad_channel: say("marketplace.write_the_address_of_your_channel_it_starts"),
  pass_unchecked: say("marketplace.the_chain_or_wallet_gave_no_answer_so_nothing"),
  web_access: say("marketplace.home_may_not_ask_the_chain_yet_allow_the"),
  no_wallet: say("marketplace.you_need_a_wallet_to_sell_a_pass_make_one_in"),
  not_enough_money: say("marketplace.your_wallet_has_less_than_the_fee_of_the"),
  channel_refused: say("marketplace.the_chain_would_refuse_this_so_nothing_was"),
  other_terms: say("marketplace.this_app_has_a_pass_already_or_gets_one_and"),
  other_person: say("marketplace.another_person_of_this_home_sells_the_pass_of"),
  unread: say("marketplace.home_cannot_read_what_it_saved_about_this"),
  not_started: say("marketplace.no_pass_is_on_its_way_for_this_app"),
  chain_refused: say("marketplace.the_chain_refused_this_nothing_is_for_sale"),
  made_otherwise: say("marketplace.the_chain_has_a_pass_for_this_app_and_not_at"),
  declined: DECLINED_COPY,
  approval_rejected: DECLINED_COPY,
  approval_expired: say("marketplace.the_request_ran_out_before_you_answered_it"),
  maybe_sent: say("marketplace.this_request_may_be_sent_already_look_in"),
  not_owner: say("marketplace.only_the_owner_of_this_home_can_do_this"),
  unavailable: say("marketplace.home_could_not_finish_this_look_at_the_list"),
};

const WAITING = {
  purchase_approval: say("marketplace.wallet_waits_for_your_answer_it_shows_the_2"),
  external_wallet_result: say("marketplace.your_wallet_got_the_request_and_home_does_not"),
  chain_settlement: say("marketplace.it_is_sent_the_chain_has_not_confirmed_the"),
};

export const saleRefusal = (answer) => answer?.message || REFUSALS[answer?.code] || REFUSALS.unavailable;

/** What one press on the form is about: the words as they were typed. */
export function askedFrom({ name, price, payToken, copies, channel }) {
  const number = /^[0-9]{1,10}$/.test(copies.trim()) ? Number(copies) : 0;
  return {
    app_name: name.trim(),
    terms: { price: price.trim(), pay_token: payToken, copies: number, channel: channel.trim() },
  };
}

/** One pass of the list, in words. */
export function saleRow(pass, press) {
  const price = pass.currency ? priceText({ price: pass.price, currency: pass.currency })
    : say("marketplace.uint256decimal_of_the_smallest_unit_of_pay", { uint256Decimal: uint256Decimal(pass.price), pay_token: shortKey(pass.pay_token) });
  const terms = say("marketplace.price_for_one_pass_copies_passes_in_all", { copies: pass.copies, price });
  if (["on_sale", "sold_out", "stock_unknown"].includes(pass.state)) {
    const state = pass.state === "on_sale" ? say("marketplace.on_sale")
      : pass.state === "sold_out" ? say("marketplace.sold_out") : say("marketplace.unknown");
    return { terms, state,
      text: say("marketplace.to_let_the_app_open_for_this_pass_run_this_in"),
      command: NEXT_COMMAND };
  }
  if (press?.answer?.state === "waiting") {
    return { terms, state: say("marketplace.not_on_sale_yet"), text: WAITING[press.answer.stage] || WAITING.chain_settlement,
      button: press.answer.stage === "purchase_approval" ? "wallet" : "" };
  }
  if (press && !press.answer) return { terms, state: say("marketplace.not_on_sale_yet"), text: say("marketplace.home_is_at_work") };
  const text = pass.state === "sent" ? say("marketplace.it_was_sent_and_home_has_not_looked_yet_if")
    : say("marketplace.wallet_was_asked_and_home_has_not_looked_yet");
  return pass.mine ? { terms, state: say("marketplace.not_on_sale_yet"), text, button: "continue" }
    : { terms, state: say("marketplace.not_on_sale_yet"), text: REFUSALS.other_person };
}

/**
 * What the page knows and does, without a page. `changed` is called after each
 * change of `state`. An answer that a later press or look has overtaken changes
 * nothing.
 */
export function createPaidApps({ fetch, getToken, changed, pause = (ms) => new Promise((done) => setTimeout(done, ms)), now = () => Date.now() }) {
  const state = {
    // Unknown until Home has said it, and never guessed.
    on: null,
    passes: null,
    unread: 0,
    currencies: null,
    looking: false,
    lookFailed: false,
    switching: false,
    // What the last press on the switch or the form came to, in words.
    switchText: "",
    formText: "",
    // The one press that is under way: { name, answer }.
    press: null,
    channels: null,
    channelText: "",
    searching: false,
  };
  let looks = 0;

  async function ask(path, body, signal = AbortSignal.timeout(6e4)) {
    const response = await fetch(`${ROOT}/${path}`, {
      method: body ? "POST" : "GET",
      headers: { "x-elastos-home-token": getToken(), ...(body ? { "content-type": "application/json" } : {}) },
      ...(body ? { body: JSON.stringify(body) } : {}),
      signal,
    });
    const answer = await response.json().catch(() => null);
    if (response.status === 403) {
      return { state: "refused", code: "not_owner", ...(answer?.code === "passkey_sign_in" ? { message: answer.message } : {}) };
    }
    // An answer that is none is not a "no": who asked has to look again.
    if (!answer || typeof answer !== "object" || (!response.ok && answer.state !== "refused")) throw new Error(say.english("marketplace.no_answer"));
    return answer;
  }

  async function look() {
    const mine = ++looks;
    state.looking = true;
    changed();
    const answer = await ask("passes").catch(() => null);
    if (mine !== looks) return;
    state.looking = false;
    state.lookFailed = typeof answer?.on !== "boolean";
    if (answer?.code === "not_owner") state.switchText = saleRefusal(answer);
    if (!state.lookFailed) {
      state.on = answer.on;
      state.currencies = Array.isArray(answer.currencies) ? answer.currencies : null;
      state.passes = Array.isArray(answer.passes) ? answer.passes : null;
      state.unread = Number(answer.unread) || 0;
    }
    changed();
  }

  /** The switch. True when paid apps are as asked for now. */
  async function turn(on) {
    if (state.switching) return false;
    state.switching = true;
    state.switchText = "";
    changed();
    const answer = await ask("paid-apps", { on }).catch(() => null);
    state.switching = false;
    if (typeof answer?.on === "boolean") state.on = answer.on;
    else state.switchText = answer ? saleRefusal(answer) : say("marketplace.home_did_not_answer_look_here_again_before");
    changed();
    await look();
    return answer?.on === on;
  }

  /** Go on until this pass is on sale or the attempt has ended. */
  async function follow(name, first) {
    if (state.press) return null;
    const press = { name, answer: null };
    state.press = press;
    state.formText = "";
    changed();
    const until = now() + POLL_BUDGET_MS;
    let body = first;
    let answer = null;
    let silent = 0;
    while (now() < until) {
      answer = await ask("passes/sell", body).catch(() => null);
      // From here on only the name: the terms again could start a new sale after
      // a no that this page has not heard.
      body = { app_name: name };
      silent = answer ? 0 : silent + 1;
      if (answer && answer.state !== "waiting") break;
      if (silent > 2) break;
      if (answer) press.answer = answer;
      if (answer) await look();
      await pause(POLL_MS);
    }
    state.press = null;
    // With the name, because the form may hold another app by now.
    if (answer?.state === "refused") state.formText = `${name}: ${saleRefusal(answer)}`;
    else if (!answer) state.formText = `${name}: Home did not answer. What it has begun, it keeps. Look at the list above before you press again.`;
    await look();
    changed();
    return answer;
  }

  /** The channels that the directory knows for the maker's wallet. */
  async function findChannels() {
    if (state.searching) return;
    state.searching = true;
    state.channelText = "";
    changed();
    const answer = await ask("passes/channels", {}).catch(() => null);
    state.searching = false;
    const found = Array.isArray(answer?.channels) ? answer.channels : null;
    if (found?.length) state.channels = found;
    if (answer?.state === "refused") state.channelText = saleRefusal(answer);
    else if (answer?.needs_approval) state.channelText = say("marketplace.home_may_not_ask_the_directory_of_channels");
    else if (!answer?.known) state.channelText = say("marketplace.the_directory_of_channels_did_not_answer_you");
    else if (!found?.length) state.channelText = say("marketplace.the_directory_knows_no_channel_where_your");
    changed();
  }

  return {
    state,
    look,
    turn,
    findChannels,
    /** `words` are the fields of the form. Answers what became of it. */
    sell(words) {
      const asked = askedFrom(words);
      if (asked.terms.copies < 1) {
        state.formText = REFUSALS.bad_copies;
        changed();
        return Promise.resolve(null);
      }
      return follow(asked.app_name, asked);
    },
    goOn: (name) => follow(name, { app_name: name }),
    /** Other words are in the form now, so what was said of the earlier ones goes. */
    typed() {
      if (!state.formText) return;
      state.formText = "";
      changed();
    },
  };
}

function node(tag, { text, ...more } = {}, ...children) {
  const made = document.createElement(tag);
  if (text !== undefined) made.textContent = text;
  for (const [name, value] of Object.entries(more)) made.setAttribute(name, value);
  made.append(...children);
  return made;
}

/**
 * The sheet "Paid apps". It is built once: later answers change its words and
 * never a field, so nothing that a person typed is lost.
 */
export function mountPaidApps({ dialog, fetch, getToken, openWallet, access, switched = () => {} }) {
  // The addresses that Home may not ask yet. Marketplace keeps them and asks the
  // owner's passkey; here they stand where they are missed.
  const accessText = node("p", { class: "store-inline-note" });
  const allow = node("button", { type: "button", class: "modal-btn primary", text: say("marketplace.allow") });
  const allowText = node("p", { class: "store-inline-note", role: "status" });
  const status = node("p", { class: "store-inline-note", role: "status" });
  const turn = node("button", { type: "button", class: "modal-btn secondary" });
  const list = node("ul", { class: "offer-list", "aria-live": "polite" });
  const listText = node("p", { class: "store-inline-note" });
  const again = node("button", { type: "button", class: "modal-btn secondary", text: say("marketplace.look_again") });
  const field = (id, label, control, hint = "") => {
    control.id = id;
    control.classList.add("store-import-input");
    const parts = [node("label", { class: "modal-section-title", for: id, text: label }), control];
    if (hint) {
      parts.push(node("p", { id: `${id}-hint`, class: "store-inline-note", text: hint }));
      control.setAttribute("aria-describedby", `${id}-hint`);
    }
    return parts;
  };
  const plain = { type: "text", autocomplete: "off", autocapitalize: "off", spellcheck: "false", required: "" };
  const name = node("input", { ...plain, maxlength: "64" });
  const price = node("input", { ...plain, inputmode: "decimal", maxlength: "60" });
  const currency = node("select", {});
  const copies = node("input", { ...plain, inputmode: "numeric", maxlength: "10" });
  const channel = node("input", { ...plain, maxlength: "42", list: "paid-app-channels" });
  const known = node("datalist", { id: "paid-app-channels" });
  const find = node("button", { type: "button", class: "modal-btn secondary", text: say("marketplace.find_my_channels") });
  const channelText = node("p", { class: "store-inline-note", role: "status" });
  const formText = node("p", { class: "store-inline-note", role: "status" });
  const sell = node("button", { type: "submit", class: "modal-btn primary", text: say("marketplace.put_up_for_sale") });
  const form = node("form", { novalidate: "" },
    node("h3", { class: "modal-section-title", text: say("marketplace.sell_the_pass_of_your_app") }),
    node("p", { class: "store-inline-note", text: say("marketplace.the_app_opens_for_whoever_holds_the_pass_you") }),
    ...field("paid-app-name", say("marketplace.name_of_the_app"), name, say("marketplace.the_one_that_you_gave_it_when_you_began_it")),
    ...field("paid-app-price", say("marketplace.price_of_one_pass"), price),
    ...field("paid-app-currency", say("marketplace.currency"), currency),
    ...field("paid-app-copies", say("marketplace.number_of_passes"), copies),
    ...field("paid-app-channel", say("marketplace.channel"), channel, say("marketplace.the_address_on_the_chain_where_the_pass_is")),
    known, find, channelText, formText, sell);
  const title = node("h2", { id: "paid-apps-title", class: "modal-title", text: say("marketplace.paid_apps"), tabindex: "-1" });
  const close = node("button", { type: "button", class: "modal-btn secondary", text: say("marketplace.close") });
  dialog.append(
    node("div", { class: "modal-body" },
      title, status, turn, accessText, allow, allowText, listText, list, again, form),
    node("footer", { class: "modal-footer" }, node("div", { class: "modal-footer-actions" }, close)));

  const apps = createPaidApps({ fetch, getToken, changed: paint });
  const { state } = apps;
  let rows = "";

  const setText = (where, text) => {
    if (where.textContent !== text) where.textContent = text;
    where.hidden = !text;
  };

  function paintList() {
    const passes = state.passes || [];
    const drawn = passes.map((pass) => ({ pass, row: saleRow(pass, state.press?.name === pass.app_name ? state.press : null) }));
    // The same words stay as they are, and so does the focus.
    const next = JSON.stringify(drawn);
    if (next === rows) return;
    rows = next;
    const focused = list.contains(document.activeElement) ? document.activeElement.closest("li").dataset.app : "";
    list.replaceChildren(...drawn.map(({ pass, row }) => {
      const price = node("div", { class: "offer-row-price" });
      globalThis.elastosSheet.fill(price, [{ name: pass.app_name }, `: ${row.state}`]);
      const text = node("div", { class: "offer-row-text" },
        price,
        node("div", { class: "offer-row-meta", text: row.terms }),
        ...(pass.item ? [node("div", { class: "offer-row-meta", title: pass.item.contract, text: say("marketplace.item_item_id_in_the_channel_contract", { item_id: pass.item.item_id, contract: shortKey(pass.item.contract) }) })] : []),
        node("div", { class: "modal-description", text: row.text }),
        ...(row.command ? [node("input", { type: "text", readonly: "", class: "store-import-input", "aria-label": say("marketplace.what_to_run_in_the_apps_folder"), value: row.command })] : []));
      // Like the link of a listing: selected, ready for the copy key.
      text.querySelector("input")?.addEventListener("focus", (event) => event.target.select());
      const item = node("li", { class: "offer-row", "data-app": pass.app_name, tabindex: "-1" }, text);
      if (row.button) {
        const press = node("button", { type: "button", class: "modal-btn primary",
          text: row.button === "wallet" ? say("marketplace.open_wallet") : say("marketplace.continue") });
        press.addEventListener("click", () => (row.button === "wallet" ? openWallet() : apps.goOn(pass.app_name)));
        item.append(node("div", { class: "offer-row-action" }, press));
      }
      return item;
    }));
    // Whoever pressed a button of a pass stays at that pass when the button goes.
    const row = focused && list.querySelector(`[data-app="${CSS.escape(focused)}"]`);
    if (focused) (row?.querySelector("button") || row || close).focus();
  }

  function paintChoices() {
    const wanted = (state.currencies || []).map((one) => [one.address, one.symbol]);
    const there = [...currency.options].map((one) => [one.value, one.textContent]);
    if (wanted.length && JSON.stringify(wanted) !== JSON.stringify(there)) {
      const chosen = currency.value;
      currency.replaceChildren(...wanted.map(([value, text]) => node("option", { value, text })));
      if (wanted.some(([value]) => value === chosen)) currency.value = chosen;
    }
    known.replaceChildren(...(state.channels || []).map((one) => node("option", { value: one.address, text: one.name || one.address })));
  }

  function paint() {
    const said = { true: say("marketplace.paid_apps_are_on_home_checks_buys_and_sells"), false: say("marketplace.paid_apps_are_off_no_paid_app_opens_in_this") };
    const word = state.on === null ? (state.lookFailed ? say("marketplace.home_did_not_say_whether_paid_apps_are_on") : say("marketplace.home_looks_whether_paid_apps_are_on")) : said[state.on];
    setText(status, [word, state.switchText].filter(Boolean).join(" "));
    turn.hidden = state.on === null;
    turn.textContent = state.switching ? say("marketplace.one_moment") : state.on ? say("marketplace.turn_off_paid_apps") : say("marketplace.turn_on_paid_apps");
    turn.setAttribute("aria-disabled", String(state.switching));
    const unread = state.unread ? say("marketplace.home_cannot_read_what_it_saved_about_unread", { unread: state.unread, unread2: REFUSALS.unread }) : "";
    const missed = state.lookFailed || (state.on !== null && !state.passes) ? say("marketplace.home_could_not_look_at_your_passes_just_now") : "";
    setText(listText, [missed, unread].filter(Boolean).join(" "));
    again.hidden = (!missed && !state.passes?.length) || state.looking;
    paintList();
    paintChoices();
    form.hidden = state.on !== true;
    const need = state.on ? access.need() : null;
    setText(accessText, need?.text || "");
    allow.hidden = !need?.canAllow;
    setText(channelText, state.channelText);
    find.setAttribute("aria-disabled", String(state.searching));
    const noCurrency = state.on && !state.looking && !state.currencies ? say("marketplace.home_does_not_know_yet_in_which_currency_a") : "";
    setText(formText, state.formText || noCurrency);
    const busy = Boolean(state.press);
    sell.textContent = busy ? say("marketplace.home_is_at_work_2") : say("marketplace.put_up_for_sale");
    sell.setAttribute("aria-disabled", String(busy || !state.currencies));
  }

  async function press(on) {
    const done = await apps.turn(on);
    setText(allowText, "");
    await access.read();
    paint();
    switched(done);
    return done;
  }

  async function pressAllow() {
    if (allow.getAttribute("aria-disabled") === "true") return;
    allow.setAttribute("aria-disabled", "true");
    setText(allowText, "");
    try {
      await access.allow();
      await apps.look();
    } catch (error) {
      setText(allowText, access.refusal(error));
    }
    allow.removeAttribute("aria-disabled");
    paint();
  }

  turn.addEventListener("click", () => press(!state.on));
  allow.addEventListener("click", pressAllow);
  again.addEventListener("click", () => apps.look());
  find.addEventListener("click", () => apps.findChannels());
  close.addEventListener("click", () => dialog.close());
  form.addEventListener("input", () => apps.typed());
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (state.press || !state.currencies) return;
    const words = { name: name.value, price: price.value, payToken: currency.value, copies: copies.value, channel: channel.value };
    const answer = await apps.sell(words);
    // Only the words that are on sale now go away, and only if nobody wrote on.
    if (answer?.state !== "on_sale" || name.value !== words.name || price.value !== words.price
        || currency.value !== words.payToken || copies.value !== words.copies || channel.value !== words.channel) return;
    for (const field of [name, price, copies]) field.value = "";
  });
  paint();

  return {
    open() {
      if (!dialog.open) {
        dialog.showModal();
        // The sheet starts at its top, also when what comes first is not known yet.
        title.focus();
      }
      setText(allowText, "");
      apps.look();
      access.read().then(paint);
    },
    turnOn: () => press(true),
    refusal: () => state.switchText,
  };
}
