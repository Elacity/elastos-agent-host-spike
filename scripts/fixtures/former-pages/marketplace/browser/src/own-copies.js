// The numbered copies of the person who looks: theirs, lent to them, offered to
// them, and for sale. Home keeps the register and applies its rules. This file
// only shows what Home answered and sends one step at a time. Marketplace shows
// it while the owner of this Home has switched numbered copies on.
import "../words.js";
import "./own-copies-words.js";
const sheet = globalThis.elastosSheet;
const ROUTE = "/api/apps/marketplace/copies";
/** While the page is open, an offer of somebody else appears by itself. */
const LOOK_AGAIN_MS = 10000;
const MOST_COINS = 1000000;

/** How long a copy can be lent: minutes, and the words. */
export const LOANS = [
  [2, say("marketplace.2_minutes_to_try_it")], [60, say("marketplace.1_hour")], [1440, say("marketplace.1_day")], [10080, say("marketplace.1_week")], [43200, say("marketplace.30_days")], [525600, say("marketplace.1_year")],
];

const text = (value) => String(value ?? "").replace(/[&<>"']/g, (character) => `&#${character.charCodeAt(0)};`);
const name = (value) => sheet.nameHtml(value);
const list = (value) => (Array.isArray(value) ? value : []);
const coins = (count) => say("marketplace.count_test_coins", { count: Number(count) });
const when = (seconds) => new Date(Number(seconds) * 1000).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
const howLong = (minutes) => LOANS.find(([value]) => value === minutes)?.[1].split(",")[0] || say("marketplace.minutes_minutes", { minutes });
const which = (row) => say("marketplace.copy_number_of_copies", { number: Number(row.copy.number), copies: Number(row.copies) });

/** What stands under an own copy. */
export function stateOf(row) {
  if (row.lent) return say("marketplace.lent_to_name_until_when", { name: name(row.lent.to), when: text(when(row.lent.until)) });
  if (!row.offered) return say("marketplace.yours");
  const { to, offer } = row.offered;
  if (offer.kind === "gift") return say("marketplace.offered_to_name_as_a_gift", { name: name(to) });
  if (offer.kind === "loan") return say("marketplace.offered_to_name_for_how_long", { name: name(to), howLong: text(howLong(offer.minutes)) });
  return (to ? say("marketplace.for_sale_for_coins_to_name", { coins: coins(offer.price), name: name(to) }) : say("marketplace.for_sale_for_coins", { coins: coins(offer.price) }));
}

/** What somebody offers, and the button that says yes. */
export function offerOf(row) {
  const from = name(row.from);
  if (row.offer.kind === "gift") return { words: say("marketplace.a_gift_from_from", { from }), button: say("marketplace.take_it") };
  if (row.offer.kind === "loan") return { words: say("marketplace.a_loan_from_from_for_how_long", { from, howLong: text(howLong(row.offer.minutes)) }), button: say("marketplace.borrow_it") };
  return { words: say("marketplace.sold_by_from", { from }), button: say("marketplace.buy_for_coins", { coins: coins(row.offer.price) }) };
}

/** The number of a copy, or the first letter of a work whose copy has no number yet. */
function mark(number, title = "") {
  return `<div class="store-row-icon copy-mark" aria-hidden="true">${Number(number) || text([...sheet.clean(title)][0])}</div>`;
}

function rowHtml({ at, from, number, title, words, button, step }) {
  return `
    <article class="store-row store-row-static">
      ${mark(number, title)}
      <div class="store-row-text">
        <div class="store-row-title">${name(title)}</div>
        <div class="store-row-sub">${words}</div>
      </div>
      <button class="store-pill" type="button" data-copies="${step}" data-list="${from}" data-at="${at}">${text(button)}</button>
    </article>`;
}

function section(title, rows) {
  return rows.length ? `
    <section class="store-section">
      <div class="store-section-head"><h2 class="store-section-title">${text(title)}</h2></div>
      <div class="store-row-grid copies-grid">${rows.join("")}</div>
    </section>` : "";
}

/** The whole page. `view` is Home's answer. */
export function copiesHtml(view, search = "") {
  // The place in Home's own list names a row, also while a search hides others.
  const found = (rows) => list(rows).map((row, at) => ({ row, at }))
    .filter(({ row }) => !search || String(row.title).toLowerCase().includes(search));
  const offers = found(view.offers).map(({ row, at }) => {
    const { words, button } = offerOf(row);
    return { mine: row.for_you, html: rowHtml({ at, from: "offers", number: row.copy.number, title: row.title,
      words: `${text(which(row))}. ${words}.`, button, step: "take" }) };
  });
  const yours = found(view.yours).map(({ row, at }) => rowHtml({ at, from: "yours", number: row.copy.number, title: row.title,
    words: `${text(which(row))}. ${stateOf(row)}.`, button: say("marketplace.view"), step: "view" }));
  const borrowed = found(view.borrowed).map(({ row, at }) => rowHtml({ at, from: "borrowed", number: row.copy.number, title: row.title,
    words: `${text(which(row))}. From ${name(row.from)}, until ${text(when(row.until))}.`, button: say("marketplace.give_back"), step: "return" }));
  const editions = found(view.editions).map(({ row, at }) => rowHtml({ at, from: "editions", number: "", title: row.title,
    words: say("marketplace.left_of_copies_copies_left_made_by_name", { left: Number(row.left), copies: Number(row.copies), name: name(row.maker) }),
    button: row.price ? say("marketplace.buy_for_coins", { coins: coins(row.price) }) : say("marketplace.get_a_copy"), step: "buy" }));
  const html = section(say("marketplace.for_you"), offers.filter(({ mine }) => mine).map(({ html }) => html))
    + section(say("marketplace.yours"), yours) + section(say("marketplace.lent_to_you"), borrowed)
    + section(say("marketplace.for_sale"), [...editions, ...offers.filter(({ mine }) => !mine).map(({ html }) => html)]);
  const nothing = search ? say("marketplace.no_copy_has_this_name") : say("marketplace.there_are_no_numbered_copies_on_this_home_yet");
  return `<p class="copies-note">${say("marketplace.you_have_coins_they_are_for_trying_this_out", { coins: coins(view.coins) })}</p>
    ${html || `<p class="copies-note">${nothing}</p>`}`;
}

/** What the maker lets an owner do. */
export function allowedWords(may) {
  const words = [say("marketplace.open_it_for_as_long_as_you_own_it_also_when")];
  if (may.give) words.push(say("marketplace.give_it_away"));
  if (may.lend_days) words.push(say("marketplace.lend_it_for_up_to_lend_days2_days", { lend_days: may.lend_days, lend_days2: Number(may.lend_days) }));
  if (may.sell) words.push(may.maker_share ? say("marketplace.sell_it_on_maker_share_percent_of_the_price", { maker_share: Number(may.maker_share) }) : say("marketplace.sell_it_on"));
  return words;
}

const NOTES = {
  gift: say("marketplace.the_copy_stays_yours_until_the_other_person"),
  loan: say("marketplace.the_copy_stays_yours_while_it_is_lent_only"),
  sale: say("marketplace.the_copy_stays_yours_until_somebody_pays_then"),
};

function formHtml(row, people) {
  const kinds = [["gift", say("marketplace.give_it_away_2"), row.may.give && people.length], ["loan", say("marketplace.lend_it"), row.may.lend_days && people.length],
    ["sale", say("marketplace.sell_it_on_2"), row.may.sell]].filter(([, , may]) => may);
  if (!kinds.length) {
    const some = row.may.give || row.may.lend_days;
    return some ? `<p class="modal-description">${say("marketplace.there_is_nobody_to_choose_yet_add_somebody_in")}</p>` : "";
  }
  const options = (rows) => rows.map(([value, words]) => `<option value="${text(value)}">${text(sheet.clean(words))}</option>`).join("");
  const loans = LOANS.filter(([minutes]) => minutes <= row.may.lend_days * 1440);
  return `
    <form class="copy-form" data-copies-form>
      <div class="modal-section-title">${say("marketplace.pass_it_on")}</div>
      <label class="copy-field">${say("marketplace.what")}<select name="kind">${options(kinds)}</select></label>
      <label class="copy-field">${say("marketplace.to")}<select name="to">${options(people.map(({ id, name }) => [id, name]))}
        <option value="" data-only="sale">${say("marketplace.whoever_pays_first")}</option></select></label>
      <label class="copy-field" data-only="loan">${say("marketplace.for_how_long")}<select name="minutes">${options(loans)}</select></label>
      <label class="copy-field" data-only="sale">${say("marketplace.price_in_test_coins")}<input name="price" type="number" min="0" max="${MOST_COINS}" step="1" required></label>
      <p class="modal-description" data-copies-note></p>
      <button class="modal-btn primary" type="submit">${say("marketplace.offer_it")}</button>
    </form>`;
}

/** The details of an own copy, for the page's one sheet. */
export function copyDetail(row, people) {
  const owners = list(row.owners).map((owner) => `<li>${say("marketplace.name_since_when", { name: name(owner.name), when: text(when(owner.since)) })}</li>`).join("");
  const busy = row.lent ? `<p class="modal-description">${stateOf(row)}. It comes back to you by itself.</p>`
    : row.offered ? `<p class="modal-description">${stateOf(row)}. Until somebody takes it, it stays yours.</p>
      <button class="modal-btn secondary" type="button" data-copies="withdraw">${say("marketplace.take_the_offer_back")}</button>` : formHtml(row, people);
  return {
    icon: mark(row.copy.number), title: row.title, developer: which(row), badges: "", isolateTitle: true,
    body: `<section class="modal-section">${busy}</section>
      <section class="modal-section"><div class="modal-section-title">${say("marketplace.what_you_may_do")}</div>
        <ul class="copy-list">${allowedWords(row.may).map((words) => `<li>${text(words)}</li>`).join("")}</ul>
        <p class="modal-description">${say("marketplace.you_find_it_among_your_apps_in_home_when_it")}</p></section>
      <section class="modal-section"><div class="modal-section-title">${say("marketplace.its_owners")}</div><ul class="copy-list">${owners}</ul></section>`,
  };
}

/** The step behind a form, or null when it is not complete. */
export function offerStep(copy, { kind, to, minutes, price }) {
  const whom = to || null;
  if (kind === "sale") {
    const amount = Number(price);
    const whole = /^\d+$/.test(String(price ?? "").trim()) && amount <= MOST_COINS;
    return whole ? { step: "offer", copy, to: whom, offer: { kind, price: amount } } : null;
  }
  if (!whom) return null;
  if (kind === "gift") return { step: "offer", copy, to: whom, offer: { kind } };
  return kind === "loan" ? { step: "offer", copy, to: whom, offer: { kind, minutes: Number(minutes) } } : null;
}

/** Asks Home, and gives { view } or { failed } in words for a person. */
export async function askHome({ fetch, token, step }) {
  const headers = { "x-elastos-home-token": token };
  const options = step ? { method: "POST", headers: { ...headers, "content-type": "application/json" }, body: JSON.stringify(step) } : { headers };
  const response = await fetch(ROUTE, options);
  const answer = await response.json().catch(() => null);
  if (response.ok && answer) return { view: answer };
  return { failed: String(answer?.message || say("marketplace.home_did_not_answer_nothing_was_changed_try")) };
}

/**
 * The page. `host` is Marketplace: fetch, token(), active(), repaint(),
 * openDetail(detail) with the open sheet as its answer, closeDetail(),
 * toast(words, failed).
 */
export function createOwnCopies(host) {
  let view = null;
  let failed = "";
  let shown = null;
  let busy = false;
  let timer = 0;

  async function ask(step) {
    return askHome({ fetch: host.fetch, token: host.token(), step })
      .catch(() => ({ failed: say("marketplace.home_did_not_answer_try_again") }));
  }

  function take(answer) {
    const before = JSON.stringify([view, failed]);
    if (answer.view) view = answer.view;
    failed = answer.view ? "" : answer.failed;
    if (JSON.stringify([view, failed]) !== before) host.repaint();
  }

  async function load() {
    clearTimeout(timer);
    if (!busy) {
      const answer = await ask();
      // A step that began meanwhile brings the newer answer.
      if (!busy) take(answer);
    }
    clearTimeout(timer);
    if (host.active()) timer = setTimeout(() => { if (host.active()) load(); }, LOOK_AGAIN_MS);
  }

  async function act(step, done) {
    if (busy) return;
    busy = true;
    host.closeDetail();
    const answer = await ask(step);
    busy = false;
    if (answer.view) take(answer);
    host.toast(answer.view ? done : answer.failed, !answer.view);
    if (!answer.view) await load();
  }

  const STEPS = {
    view: (row) => {
      shown = row;
      const form = host.openDetail(copyDetail(row, list(view.people))).querySelector("[data-copies-form]");
      if (form) fit(form);
    },
    take: (row) => act({ step: "take", copy: row.copy, seen: row.offer },
      row.offer.kind === "loan" ? say("marketplace.the_copy_is_lent_to_you") : say("marketplace.the_copy_is_yours")),
    buy: (row) => act({ step: "buy", edition: row.edition, price: row.price }, say("marketplace.the_copy_is_yours")),
    return: (row) => act({ step: "return", copy: row.copy }, say("marketplace.you_gave_the_copy_back")),
    withdraw: () => act({ step: "withdraw", copy: shown.copy }, say("marketplace.the_copy_is_no_longer_on_offer")),
  };

  function pressed(event) {
    const button = event.target.closest?.("[data-copies]");
    if (!button) return;
    const row = view?.[button.dataset.list]?.[Number(button.dataset.at)];
    if (row || button.dataset.copies === "withdraw") STEPS[button.dataset.copies]?.(row);
  }

  // Only the fields that the chosen kind needs are there.
  function fit(form) {
    const kind = form.elements.kind.value;
    for (const part of form.querySelectorAll("[data-only]")) {
      const used = part.dataset.only === kind;
      part.hidden = !used;
      if (part.matches("option")) part.disabled = !used;
      for (const field of part.querySelectorAll("input, select")) field.disabled = !used;
    }
    const to = form.elements.to;
    if (to.selectedOptions[0]?.disabled || !to.selectedOptions.length) to.value = [...to.options].find((option) => !option.disabled)?.value ?? "";
    form.querySelector("[data-copies-note]").textContent = NOTES[kind] || "";
  }

  function submitted(event) {
    const form = event.target.closest?.("[data-copies-form]");
    if (!form) return;
    event.preventDefault();
    const step = offerStep(shown.copy, Object.fromEntries(new FormData(form)));
    if (step) act(step, step.offer.kind === "sale" ? say("marketplace.the_copy_is_for_sale") : say("marketplace.the_offer_is_made_the_other_person_finds_it"));
    else host.toast(say("marketplace.choose_who_gets_it_and_a_price_in_whole_test"), true);
  }

  return {
    load,
    html: (search) => (view ? copiesHtml(view, search) : `<p class="copies-note">${text(failed || say("marketplace.home_looks_for_your_copies"))}</p>`),
    /** Listens once for everything in `root`, whatever is painted there later. */
    bind(root) {
      root.addEventListener("click", pressed);
      root.addEventListener("submit", submitted);
      root.addEventListener("change", (event) => {
        const form = event.target.closest?.("[data-copies-form]");
        if (form) fit(form);
      });
    },
  };
}
