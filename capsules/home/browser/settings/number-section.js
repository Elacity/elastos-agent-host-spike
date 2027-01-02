// A person's Elastos Number, and the owner's switch for numbers on this Home (docs/ELASTOS_NUMBERS.md).
import "./words.js";
const PATH = "/api/apps/system/number";
const HOMES = "home"; // In the list: another Home. Its ID stands in the field beside it.

function told(error) {
  try { return JSON.parse(error.detail); } catch { return {}; }
}

/** `signal` ends it with the page. Gives what reads the number, and `load(true)`
    also takes the keyboard there. */
export function bindNumber(root, fetchJson, shellHeaders, signal, words = elastosWords) {
  const document = root.ownerDocument ?? root;
  const when = (at) => new Date(at * 1000).toLocaleString(words.locale(), { dateStyle: "medium", timeStyle: "short" });
  const section = root.querySelector("#number");
  const part = (name) => section.querySelector(`[data-number=${name}]`);
  const body = part("body"), owner = part("owner"), choice = part("switch"), home = part("home"), save = part("save");
  const own = part("own"), note = part("note"), problem = part("problem"), keeper = part("keeper");
  const take = part("take"), giveBack = part("give-back"), resting = part("resting"), offers = part("offers");
  const pass = part("pass"), to = part("to"), offer = part("offer"), offered = part("offered"), stop = part("stop-offer");
  const typed = part("typed"), whose = part("whose"), found = part("found"), believe = part("believe");
  const status = section.querySelector("[role=status]");
  const buttons = [save, take, giveBack, offer, stop, whose, believe];
  const fixed = buttons.length;
  let revision = 0;
  let visit = 0;
  let checking = null;
  let view = null;
  let busy = false;
  // The owner is changing the switch: what Home says of it does not take their choice away.
  let choosing = false;
  // Counts what the person typed or asked. An answer to an earlier question is not shown.
  let question = 0;

  const button = (text, press) => {
    const made = document.createElement("button");
    made.type = "button";
    made.className = "pc2-btn pc2-btn-secondary";
    made.textContent = text;
    made.onclick = press;
    made.disabled = busy;
    buttons.push(made);
    return made;
  };
  const option = (value, text) => {
    const made = document.createElement("option");
    made.value = value;
    made.textContent = text;
    return made;
  };

  function showSwitch({ now, connection }) {
    const known = ["off", "here", "connection"].includes(now);
    choice.replaceChildren(
      option("off", words.say("system.numbers_off")),
      option("here", words.say("system.numbers_this_home")),
      option(HOMES, words.say("system.numbers_another_home")),
      ...(connection || now === "connection" ? [option("connection", words.say("system.numbers_the_connection"))] : []),
    );
    // A setting that cannot be read is no choice. The words about it stand below.
    choice.value = known ? now : now.startsWith("did:") ? HOMES : "";
    home.value = known || now === "?" ? "" : now;
    chosen();
  }
  const wanted = () => (choice.value === HOMES ? home.value.trim() : choice.value);
  function chosen() {
    home.hidden = choice.value !== HOMES;
    save.disabled = busy || !wanted() || wanted() === view?.switch?.now;
  }

  function show(next) {
    if (view && (view.on !== next.on || view.switch?.now !== next.switch?.now || view.keeper_id !== next.keeper_id)) {
      forget();
    }
    for (const button of buttons.splice(fixed)) button.onclick = null;
    view = next;
    owner.hidden = !view.switch;
    if (view.switch && !choosing) showSwitch(view.switch);
    section.hidden = view.section === "hidden" || (!view.section && !view.on && !view.switch);
    body.hidden = !view.on;
    own.textContent = view.number ?? (view.unread ? words.say("system.unknown_now") : words.say("system.none"));
    note.hidden = Boolean(view.unread) || (Boolean(view.number) && !view.stand_in);
    problem.hidden = !view.problem;
    problem.textContent = view.problem ? words.say.again(view.problem) : "";
    if (view.known_at) problem.textContent += ` ${words.say("system.they_said_it_on_time", { time: when(view.known_at) })}`;
    // A number that rests comes first: there are only a few of them for each person.
    take.hidden = Boolean(view.number) || Boolean(view.unread);
    giveBack.hidden = !view.number;
    resting.replaceChildren(...(view.number ? [] : view.resting).map((number) => button(
      words.say("system.take_number_again", { number }),
      () => change({ take_again: { number } }, words.say("system.number_is_yours_again", { number })),
    )));
    offers.replaceChildren(...(view.offers ?? []).map(({ number, name, from }) => button(
      words.say("system.take_number_from_name", { number, name: name || words.say("system.somebody_without_a_name") }),
      () => change({ take_again: { number, from } }, words.say("system.number_is_yours_now", { number })),
    )));
    const contacts = view.contacts ?? [];
    pass.hidden = !view.number || Boolean(view.offered_to) || !contacts.length;
    const before = to.value;
    to.replaceChildren(option("", words.say("system.choose_a_contact")), ...contacts.map(({ id, name }) => option(id, name)));
    to.value = contacts.some(({ id }) => id === before) ? before : "";
    offered.hidden = stop.hidden = !view.offered_to;
    offered.textContent = view.offered_to ? words.say("system.name_can_take_your_number", { name: view.offered_to.name }) : "";
    keeper.hidden = !view.keeper_id;
    keeper.querySelector("code").textContent = view.keeper_id ?? "";
  }
  function explanation() {
    const parts = [];
    if (!view.on && view.problem) parts.push(words.say.again(view.problem));
    if (view.passkey) {
      if (view.section === "off") parts.push(words.say("system.numbers_are_off_and_kept"));
      parts.push(words.say("system.who_keeps_the_numbers") + "?", words.say("system.sign_in_with_your_passkey_to_do_this"));
    }
    return parts.join(" ");
  }
  const ask = (what) => fetchJson(PATH, {
    signal, method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify(what),
  });
  function forget() {
    question += 1;
    found.textContent = "";
    believe.hidden = true;
    believe.onclick = null;
  }
  async function alone(work) {
    if (signal?.aborted || busy) return;
    // An older read can finish after this action.
    revision += 1;
    busy = true;
    for (const one of buttons) one.disabled = true;
    status.textContent = "";
    try {
      const result = await work();
      if (!signal?.aborted) status.textContent = result;
    } catch (error) {
      if (signal?.aborted) return;
      const { error: why } = told(error);
      status.textContent = why ? words.say.again(why) : words.say("system.home_did_not_answer_try_again");
      // Home may have learned something from the refusal.
      if (why) await look();
    } finally {
      busy = false;
      if (!signal?.aborted) {
        for (const one of buttons) one.disabled = false;
        chosen();
      }
    }
  }
  // `done` says what is so now. What it says can depend on what Home answered.
  const change = (what, done) => alone(async () => {
    const next = await ask(what);
    if (signal?.aborted) return;
    show(next);
    return typeof done === "function" ? done(next) : done;
  });

  function describe(answer) {
    const { number, name, id_end: end } = answer;
    const said = [answer.contact ? words.say("system.number_is_name_one_of_your_contacts", { number, name })
      : name ? words.say("system.number_calls_themselves_name", { number, name, end })
        : words.say("system.number_is_somebody_without_a_name", { number, end })];
    if (answer.near) {
      const other = answer.near.number;
      said.push(answer.near.name ? words.say("system.nearly_the_number_of_name", { other, name: answer.near.name })
        : words.say("system.nearly_the_number_of_somebody", { other }));
    }
    return said.join(" ");
  }
  function changed({ number, before, name, id_end: end, id }) {
    const who = { number, end, before: before || words.say("system.somebody_else"), name: name || words.say("system.somebody_without_a_name") };
    found.textContent = words.say("system.number_led_to_before_and_now_to_name", who);
    believe.hidden = false;
    believe.textContent = words.say("system.take_it_for_name", { name: who.name });
    believe.onclick = () => lookUp({ believe: { number, id } });
  }
  const lookUp = (what) => alone(async () => {
    forget();
    const asked = question;
    let show = () => {};
    let message = "";
    try {
      const answer = await ask(what);
      show = () => { found.textContent = describe(answer); };
    } catch (error) {
      const { error: why, changed: other } = told(error);
      if (other) show = () => changed(other);
      else message = why ? words.say.again(why) : words.say("system.home_did_not_answer_try_again");
    }
    // The person typed something else meanwhile.
    if (signal?.aborted || asked !== question) return "";
    show();
    return message;
  });

  /** Home as it is now. What was known stays when it does not answer. */
  async function look() {
    if (!status.textContent) status.textContent = words.say("shared.checking_status");
    try {
      const next = await ask({ look: {} });
      if (signal?.aborted) return;
      show(next);
      return explanation();
    } catch {
      return words.say("system.home_did_not_answer_try_again");
    }
  }

  choice.onchange = home.oninput = () => {
    choosing = true;
    if (!busy) status.textContent = "";
    chosen();
  };
  const saveChoice = () => alone(async () => {
    const to = wanted();
    const next = await ask({ switch: { to } });
    if (signal?.aborted) return;
    // They may have chosen something else since. That is not saved, and it stays.
    if (wanted() === to) choosing = false;
    forget();
    show(next);
    if (!next.on) {
      return (next.section ?? next.switch?.now) === "off" ? words.say("system.numbers_are_off_and_kept") : explanation();
    }
    await look();
    return words.say("system.numbers_are_on");
  });
  save.onclick = saveChoice;
  take.onclick = () => change({ take: { digits: 8 } }, words.say("system.tell_it_to_people_you_know"));
  // Home does it to the number that stands here. In another window it may be another one by now.
  giveBack.onclick = () => {
    const { number } = view;
    // Whoever keeps the numbers may have forgotten it. Then it does not rest.
    return change({ give_back: { number } }, ({ rests }) => (rests
      ? words.say("system.you_gave_the_number_back_nobody_else_gets_it")
      : words.say("system.you_gave_the_number_back_it_is_not_known")));
  };
  offer.onclick = () => {
    const contact = view.contacts.find(({ id }) => id === to.value);
    if (!contact) {
      status.textContent = words.say("system.choose_a_contact_first");
      return undefined;
    }
    return change({ offer: { number: view.number, to: contact.id } }, words.say("system.it_stays_yours_until_name_takes_it", { name: contact.name }));
  };
  stop.onclick = () => change({ offer: { number: view.number, to: null } }, words.say("system.nobody_can_take_your_number_now"));
  typed.oninput = () => { forget(); if (!busy) status.textContent = explanation(); };
  whose.onclick = () => lookUp({ whose: { number: typed.value } });

  async function refresh(focus) {
    const read = ++revision;
    try {
      const next = await fetchJson(PATH, { signal, headers: shellHeaders() });
      if (signal?.aborted || read !== revision) return;
      show(next);
    } catch (error) {
      if (signal?.aborted || read !== revision) return;
      if (error?.status === 403) {
        section.hidden = true;
        return;
      }
      // Not known is not off. Without anything to show, only the words are there.
      section.hidden = false;
      if (!view) owner.hidden = body.hidden = true;
      status.textContent = words.say("system.home_did_not_answer_try_again");
      return;
    }
    if (view.on) {
      if (focus()) status.scrollIntoView?.({ block: "nearest" });
      checking = alone(look);
      await checking;
      checking = null;
    } else {
      status.textContent = explanation();
    }
    return true;
  }

  async function load(requested = false) {
    if (signal?.aborted) return;
    const here = ++visit;
    const before = root.activeElement;
    const focus = () => requested && !signal?.aborted && here === visit &&
      root.activeElement === before && !section.hidden;
    // A second destination can reuse the keeper read. Only its focus request stands.
    if (checking) await checking;
    else if (busy || !await refresh(focus)) return;
    if (!focus()) return;
    const first = [choice, take, giveBack, ...buttons.slice(fixed), typed].find((node) =>
      !node.disabled && !node.hidden && !(node === choice ? owner : body).hidden && node.checkVisibility?.() !== false);
    const target = first ?? status;
    if (!first) status.tabIndex = -1;
    target.scrollIntoView?.({ block: "center" });
    target.focus?.();
  }

  signal?.addEventListener("abort", () => {
    for (const button of buttons) button.onclick = null;
    choice.onchange = home.oninput = typed.oninput = null;
    section.hidden = true;
    typed.value = home.value = to.value = "";
    status.textContent = "";
    forget();
  }, { once: true });

  return load;
}
