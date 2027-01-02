import "./home-wallet-question-words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { connectRetryWords, knownWalletAnswer } from "./home-wallet-browser.js";

// Home's own question before a payment, a signature, a removed address or a
// recovery key. The words come from Home's service `wallet`; no app writes any
// of them, and none of them goes back to an app. A recovery key is asked for
// and shown here and nowhere else.
export class SaidNo extends Error {
  constructor(message = say("home.you_said_no_nothing_was_changed")) {
    super(message);
    this.name = "SaidNo";
  }
}

const KEY_SCHEMA = "elastos.wallet.recovery-key/v1";
const KEY_FIELDS = ["schema", "account_id", "chain_namespace", "address", "secret_type", "private_key_hex", "note"];
const DECLINED = say.english("home.your_wallet_declined_the_request");
const UNSURE = say.english("home.home_could_not_confirm_the_result_check_your");
// So long Home waits for a wallet that is to be connected.
const CONNECT_MS = 3 * 60 * 1000;
const CHANGED = say.english("home.this_payment_changed_so_nothing_was_signed");
const USED = new Set([
  say.english("home.switch_to_the_connected_account_before"),
  say.english("home.switch_to_the_connected_bitcoin_account"),
  say.english("home.wallet_account_changed_before_signing"),
  say.english("home.unisat_account_changed_before_signing"),
]);
const CHAIN = say.english("home.wallet_did_not_switch_to_the_runtime_selected");
// What Home says when a wallet did not get the request, and what helps.
const WAITS = new Map([
  [say.english("home.home_cannot_confirm_access_to_the_account"), say.english("home.no_wallet_in_this_browser_offers_this_address")],
  [say.english("home.a_wallet_request_is_already_active"), say.english("home.your_wallet_still_has_an_earlier_request")],
]);

// The words of Home's question of Wallet in the person's language. Only what
// Home itself wrote is said again. What a site, an app or a person wrote stays
// as it is, so the person signs what they read.

const known = (keys) => new Map(keys.map((key) => [say.english(key), key]));

const OWN = known([
  "home.sign_and_send", "wallet.allow", "wallet.approve", "wallet.connect", "wallet.continue", "wallet.remove",
  "home.show_the_key", "wallet.import_2", "home.connect_a_wallet_of_this_browser", "home.connect_unisat",
  "home.import_a_wallet_recovery_key", "wallet.payment", "wallet.message", "wallet.data", "wallet.address",
]);

// The marks that Home writes where a text hides something.
function marks(text) {
  if (typeof text !== "string" || !text.includes("⟦")) return text;
  return text.replace(/⟦(\d+) (spaces|empty lines|lines with only spaces)⟧|⟦new line⟧/g, (_, count, what) => {
    if (!what) return say("wallet.new_line");
    if (what === "spaces") return say("wallet.count_spaces", { count });
    return `⟦${count} ${say(what === say.english("wallet.empty_lines") ? "wallet.empty_lines" : "wallet.lines_with_only_spaces")}⟧`;
  });
}

/** A title, a heading, a warning, a note or the word on the yes. */
function walletWords(text) {
  if (typeof text !== "string") return text;
  const key = OWN.get(text);
  return key ? say(key) : marks(say.again(text));
}

/** What is signed: only Home's marks in it change. */
const signedWords = marks;

function amount(text) {
  const [, units] = /^(\d+) of the smallest unit$/.exec(text) || [];
  if (units) return say("shared.units_of_the_smallest_unit", { units });
  const [, bigInt, pay_token] = /^(\d+) of the smallest unit of ([\s\S]+)$/.exec(text) || [];
  return bigInt ? say("wallet.big_int_of_the_smallest_unit_of_pay_token", { bigInt, pay_token }) : text;
}
function fee(text) {
  const [, coinAmount, bigInt, bigInt2] = /^([\s\S]+) \((\d+) units at (\d+) wei\)$/.exec(text) || [];
  return coinAmount ? say("wallet.coin_amount_big_int_units_at_big_int2_wei", { coinAmount: amount(coinAmount), bigInt, bigInt2 }) : amount(text);
}
function extra(text) {
  if (text === say.english("wallet.not_known_home_could_not_look_it_up_so_this")) return say("wallet.not_known_home_could_not_look_it_up_so_this");
  const after = say.english("wallet.coin_amount_twice_of_what_base_asks_now", { coinAmount: "" });
  return text.endsWith(after) ? say("wallet.coin_amount_twice_of_what_base_asks_now", { coinAmount: amount(text.slice(0, -after.length)) }) : text;
}
function numbered(text) {
  const [, bigInt] = /^(\d+) \(counted by Home for this address\)$/.exec(text) || [];
  return bigInt ? say("wallet.big_int_counted_by_home_for_this_address", { bigInt }) : text;
}
function got(text) {
  if (text === say.english("wallet.access_to_one_item")) return say("wallet.access_to_one_item");
  const before = say.english("wallet.one_pass_for_visible_name", { visibleName: "" });
  return text.startsWith(before) ? say("wallet.one_pass_for_visible_name", { visibleName: text.slice(before.length) }) : text;
}
const only = (keys) => (text) => {
  const key = keys.find((each) => say.english(each) === text);
  return key ? say(key) : text;
};
const same = (text) => text;

// Home's labels, and what Home writes behind each of them.
const FACTS = new Map([
  ["wallet.app", same], ["server.site_in_browser", same], ["server.signs_with", same], ["wallet.address", same],
  ["wallet.name", same], ["wallet.to", same], ["wallet.from", same], ["wallet.chain", same], ["wallet.allowed_chains", same],
  ["wallet.access_until", same], ["wallet.number_of_passes", same], ["wallet.in_the_channel", same],
  ["wallet.receiver", same], ["wallet.through_the_contract", same], ["wallet.at_the_contract", same],
  ["wallet.amount", amount], ["wallet.sent_with_it", amount], ["wallet.highest_fee_with_bases_extra_charge", amount],
  ["wallet.price_of_one_pass", amount], ["wallet.you_pay", amount], ["wallet.you_allow", amount],
  ["wallet.highest_fee", fee], ["shared.highest_fee_without_bases_extra_charge", fee], ["wallet.bases_extra_charge", extra],
  ["wallet.transaction_number", numbered], ["wallet.payment_number", numbered], ["wallet.you_get", got],
  ["wallet.the_site_can_see", only(["wallet.your_wallet_address"])],
].map(([key, value]) => [say.english(key), [key, value]]));
const EMPTY = only(["wallet.empty_list", "wallet.empty", "wallet.empty_text"]);
const PURPOSE = only(["home.for_prices", "home.to_check_balances"]);

/** The label and the value of one fact of `title`'s question. */
function walletFact(title, { label, value }) {
  if (title === say.english("server.may_wallet_ask_these_addresses")) return [marks(label), PURPOSE(value)];
  const own = FACTS.get(label);
  if (own) return [say(own[0]), typeof value === "string" ? marks(own[1](value)) : value];
  // A field of data that a site sent: "path (type)".
  return [marks(label), typeof value === "string" ? marks(EMPTY(value)) : value];
}

// Nobody saw the question, so nobody said yes, and no wallet was asked.
const neverShown = (error) => Object.assign(error, { unsure: false });

/** `passkey(token, operation, request, {signal})` is Home's own passkey step.
 *  `confirm(shown)` tells Home that the person said yes to the shown payment.
 *  `wallets(connector, token, action, {signal, saving, handed})` talks to an
 *  extension of this browser, which gives its object to Home's page and to no app. */
export function createWalletQuestion({ document, passkey, confirm, wallets, copy }) {
  let dialog = null;
  let settle = null;
  let timer = 0;
  // What it means when the person leaves the question that is open now.
  let leave = () => finish(new SaidNo());
  // The same when Home ends it: it locks, or the person signs out.
  let retire = () => finish(new SaidNo());
  const work = elastosSheet.run(() => retire());

  const node = (tag, text = "", className = "") => {
    const made = document.createElement(tag);
    if (className) made.className = className;
    if (text) made.textContent = text;
    return made;
  };
  const named = (tag, text) => {
    const made = node(tag);
    made.append(elastosSheet.nameNode(text, document));
    return made;
  };
  const button = (label, act, className = "") => {
    const made = node("button", label, `home-prompt-button ${className}`.trim());
    made.type = "button";
    made.addEventListener("click", act);
    return made;
  };

  function until(seconds) {
    return new Date(seconds * 1000).toLocaleString(globalThis.elastosWords?.locale(), {
      year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit",
    });
  }

  // Every part or none: a part this page does not know ends the question.
  function draw(part, title) {
    const [kind, value] = Object.entries(part)[0] ?? [];
    if (kind === "heading") return named("h3", walletWords(value));
    if (kind === "warning") {
      const warning = named("p", walletWords(value));
      warning.className = "home-question-warning";
      warning.setAttribute("role", "note");
      return warning;
    }
    if (kind === "note") return named("p", walletWords(value));
    if (kind === "long") {
      // Never cut and never in a box of its own that scrolls.
      const long = named("div", signedWords(value));
      long.className = "home-question-long";
      return long;
    }
    if (kind === "facts" && Array.isArray(value)) {
      const list = node("dl");
      for (const fact of value) {
        const [label, shown] = walletFact(title, fact);
        list.append(named("dt", label), named("dd", fact.when ? until(fact.when) : shown));
      }
      return list;
    }
    throw new Error(say.english("home.home_cannot_show_this_question_so_it_cannot"));
  }

  function finish(result) {
    const done = settle;
    settle = null;
    clearTimeout(timer);
    work.end();
    if (dialog) {
      // Nothing of a key stays in the page.
      dialog.replaceChildren();
      if (dialog.open) dialog.close();
      dialog.remove();
      dialog = null;
    }
    if (result instanceof Error) done?.reject(result);
    else done?.resolve(result);
  }

  function open(title, nodes, buttons) {
    if (settle) return Promise.reject(neverShown(new Error(say.english("home.answer_the_open_question_first"))));
    leave = retire = () => finish(new SaidNo());
    dialog = node("dialog", "", "home-question");
    const heading = node("h2", title);
    heading.id = "home-question-title";
    heading.tabIndex = -1;
    dialog.setAttribute("aria-labelledby", heading.id);
    const status = node("p", "", "home-question-status");
    status.setAttribute("role", "status");
    const row = node("div", "", "home-question-buttons");
    row.append(...buttons(status));
    // The buttons stand below the end of all that the person says yes to.
    dialog.append(heading, ...nodes, status, row);
    dialog.addEventListener("cancel", (event) => {
      event.preventDefault();
      leave();
    });
    document.body.append(dialog);
    const answer = new Promise((resolve, reject) => { settle = { resolve, reject }; });
    dialog.showModal();
    heading.focus();
    return answer;
  }

  function keyForm() {
    const key = node("textarea");
    Object.assign(key, { rows: 8, spellcheck: false, autocomplete: "off", placeholder: say("home.paste_your_wallet_recovery_key") });
    const name = node("input");
    Object.assign(name, { autocomplete: "off", maxLength: 40, placeholder: say("home.recovered_address") });
    const label = (text, field) => {
      const made = node("label", text);
      made.append(field);
      return made;
    };
    const read = () => {
      const text = key.value.trim();
      if (!text) throw new Error(say.english("home.paste_a_wallet_recovery_key"));
      let recovery_key;
      try { recovery_key = JSON.parse(text); } catch { throw new Error(say.english("home.this_is_not_a_whole_wallet_recovery_key_copy")); }
      if (recovery_key?.schema !== KEY_SCHEMA) throw new Error(say.english("home.this_is_not_a_valid_wallet_recovery_key"));
      return { recovery_key, label: name.value.trim() || null };
    };
    return { nodes: [label(say("home.wallet_recovery_key"), key), label(say("home.name"), name)], read, wipe: () => { key.value = ""; } };
  }

  /** The person's yes with everything that belongs to it, or `SaidNo`. */
  function ask(question) {
    let parts, form;
    try {
      parts = question.parts.map((part) => draw(part, question.title));
      if (question.wallet?.connector === "wallet-metamask" && question.wallet.confirms) {
        parts.push(node("p", say("shared.your_wallet_uses_its_own_connection")));
      }
      form = question.asks_for_key ? keyForm() : null;
    } catch (error) {
      return Promise.reject(neverShown(error));
    }
    return open(walletWords(question.title), [...parts, ...(form?.nodes ?? [])], (status) => {
      const no = button(say("home.cancel"), () => leave());
      const approves = question.wallet?.action.kind === "approve";
      // From here on a no would be untrue: the wallet has the request in hand.
      let had = false;
      const handed = () => {
        had = true;
        no.textContent = say("home.stop_waiting");
        leave = () => finish(Object.assign(new Error(UNSURE), { unsure: true }));
        // Home is closed then, so nothing opens over it.
        retire = () => finish(Object.assign(new Error(UNSURE), { unsure: true, silent: true }));
      };
      // Home saves the address now. What cannot be stopped offers no way to stop.
      const saving = () => {
        clearTimeout(timer);
        no.disabled = true;
        leave = () => {};
      };
      const yes = button(walletWords(question.yes), (event) => { if (event.isTrusted !== false) void answer(); },
        question.danger ? "home-question-danger" : "home-question-yes");
      const choices = node("div", "", "home-question-choices");
      async function answer(choice) {
        if (work.busy) return;
        const run = work.begin();
        yes.disabled = true;
        choices.replaceChildren();
        try {
          const filled = form?.read() ?? null;
          const proof = { step_up_token: "", filled };
          if (question.passkey) {
            status.textContent = say("home.confirm_with_your_passkey");
            const request = filled ?? question.passkey.request;
            proof.step_up_token = await passkey(question.app_token, question.passkey.operation, request, { signal: run.signal });
            if (!run.live()) return;
          }
          if (question.wallet) {
            const { connector, token, action, confirms } = question.wallet;
            if (confirms) {
              await confirm(confirms).catch(() => { throw new Error(CHANGED); });
              if (!run.live()) return;
            }
            status.textContent = approves ? say("home.look_for_the_window_of_your_wallet_and_answer")
              : say("home.look_for_the_window_of_your_wallet_home_waits");
            clearTimeout(timer);
            if (!approves) {
              timer = setTimeout(() => {
                work.end();
                choices.replaceChildren();
                status.textContent = say("home.your_wallet_did_not_answer_in_time_try_again");
                yes.disabled = false;
              }, CONNECT_MS);
            }
            await wallets(connector, token, choice ? { ...action, walletChoiceId: choice } : action,
              { signal: run.signal, saving, handed });
            // What an extension did after the question ended still happened.
            if (!run.live()) return;
          }
          form?.wipe();
          run.done();
          finish(proof);
        } catch (error) {
          if (!run.live()) return;
          run.done();
          clearTimeout(timer);
          no.disabled = false;
          leave = () => finish(new SaidNo());
          if (Array.isArray(error.walletChoices)) {
            status.textContent = say("home.choose_the_wallet");
            for (const wallet of error.walletChoices) {
              const pick = button("", () => void answer(wallet.id));
              pick.append(elastosSheet.nameNode(wallet.name, document));
              choices.append(pick);
            }
            return;
          }
          const text = String(error?.message || "");
          if (approves && (error.over || error.waits || had || !knownWalletAnswer(text))) {
            // Home gave the request away once, or took the yes to it, so it is not tried again here.
            const known = text === CHANGED || text === CHAIN || USED.has(text) || error.over === true || error.waits === true;
            const setup = error.over && text === say.english("shared.add_this_chain_in_your_wallet");
            const ended = new Error(text === CHANGED || setup ? text
              : error.waits && WAITS.has(text) ? WAITS.get(text)
              : text === CHAIN ? say.english("home.select_this_wallet_address_and_chain_then_try")
              : USED.has(text) ? say.english("home.your_wallet_uses_another_address_now_choose")
                : text === DECLINED ? say.english("home.your_wallet_said_no_nothing_was_signed")
                  : known ? say.english("home.your_wallet_was_not_asked_so_nothing_was") : UNSURE);
            ended.unsure = !known;
            finish(ended);
            return;
          }
          status.textContent = question.wallet
            ? connectRetryWords(text)
            : say.again(text) || say("home.this_did_not_work_try_again");
          yes.disabled = false;
        }
      }
      return [choices, no, yes];
    });
  }

  /** Shows a recovery key until the person closes it. */
  function show(key) {
    const record = Object.fromEntries(KEY_FIELDS.map((field) => [field, String(key?.[field] ?? "")]));
    const text = JSON.stringify(record, null, 2);
    const code = node("code", text, "home-question-secret");
    const nodes = [
      node("p", say("home.keep_this_private_and_offline_the_whole_text")),
      code,
    ];
    return open(say("home.recovery_key"), nodes, (status) => [
      button(say("home.copy_the_key"), () => copy(text).then(
        () => { status.textContent = say("home.copied_clear_the_clipboard_after_you_have"); },
        () => { status.textContent = say("home.this_browser_did_not_copy_it_select_the_text"); },
      )),
      button(say("home.done"), () => finish({}), "home-question-yes"),
    ]);
  }

  /** Something the person has to know before they go on. */
  function tell(title, text) {
    return open(title, [node("p", text)], () => [button(say("home.done"), () => finish({}), "home-question-yes")]);
  }

  return { ask, show, tell, end: () => leave(), get open() { return Boolean(settle); } };
}

/** Requests of Home's own page about one question. A refusal says Home's words. */
export function walletQuestionPost(fetchJson) {
  return (path, body) => fetchJson(`/api/apps/home/wallet-question${path}`, { method: "POST", body: JSON.stringify(body) })
    .catch((error) => {
      let told = {};
      try { told = JSON.parse(/\{.*\}$/s.exec(error?.message ?? "")?.[0] ?? ""); } catch { /* no words of Home's */ }
      const said = told.error;
      // `unsigned`: Home looked, and its record says that no other wallet signed anything.
      throw Object.assign(new Error(typeof said === "string" && said ? said : say.english("home.home_did_not_answer_try_again")),
        { unsigned: told.unsigned === true });
    });
}

/** Brings one question from Home to the person, and their yes straight back to
 *  Home. The window of the app only knows the number. `post(path, body)` is a
 *  request of Home's own page. */
export async function answerWalletQuestion(number, { question, post, signal }) {
  const asked = await post("", { number });
  const answer = (more) => post("/answer", { number, ...more });
  // The page shares one dialog. Only the request showing it can close it.
  async function sheet(open) {
    if (signal?.aborted) throw new SaidNo();
    if (!signal || question.open) return open();
    signal.addEventListener("abort", question.end, { once: true });
    try {
      return await open();
    } finally {
      signal.removeEventListener("abort", question.end);
    }
  }
  let proof;
  try {
    proof = await sheet(() => question.ask(asked));
  } catch (error) {
    if (error instanceof SaidNo || !asked.wallet) {
      await answer({ yes: false });
      return;
    }
    const tell = (text) => sheet(() => question.tell(say("home.your_wallet"), say.again(text))).catch(() => {});
    if (error.unsure === false) {
      // Nothing was signed from here. Another window of Home may have given the
      // same request away: Home's own record knows, so it is asked first. Without
      // its word nobody says so. A connection that did not begin signs nothing.
      const why = await answer({ yes: true, not_signed: true }).then(() => null, (refused) => refused);
      if (why) await tell(why.unsigned || asked.wallet.action.kind !== "approve" ? error.message : UNSURE);
      return;
    }
    // The other wallet had it. Home's own record says what became of it.
    if (!error.silent) await tell(error.message);
    await answer({ yes: true, not_signed: false }).catch(() => {});
    return;
  }
  const { step_up_token, filled } = proof;
  const done = await answer({ yes: true, step_up_token, ...(filled ? { filled } : {}) }).catch((error) => {
    // Home tells the app as well, which says what it means.
    if (!asked.asks_for_key) return null;
    return sheet(() => question.tell(say("home.not_imported"), say.again(error.message))).then(() => null, () => null);
  });
  if (done?.shows) await sheet(() => question.show(done.shows)).catch(() => {});
}
