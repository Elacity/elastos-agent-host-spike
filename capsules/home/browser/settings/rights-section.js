import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";

// "Who may do what": everybody and every app that can use something of this
// person, and one press to take it back. Home's server makes the list, says
// each right in words, and ends it with the check that right has.
const PATH = "/api/apps/system/rights";
const DAY = 86_400;

// What the server could not read, so that a shorter list is not taken for all.
const UNREAD = {
  answers: say("system.what_you_answered_your_apps"),
  apps: say("system.the_apps_that_run_now"),
  people: say("system.what_your_contacts_may_use"),
  files: say("system.the_files_you_share"),
  models: say("system.online_models"),
  agents: say("system.agents_that_work_for_you"),
  web: say("system.the_addresses_your_apps_may_use"),
  agents: say("system.your_agents"),
  agents_passkey: say("system.your_agents_sign_in_with_your_passkey_to_see"),
  browser: say("system.whether_browser_opens_websites"),
  walletconnect: say("system.whether_walletconnect_connects"),
  community: say("system.how_community_shows_you"),
};
// Another look changes nothing about these.
const WITH_PASSKEY = "agents_passkey";

const dateLocale = () => (elastosWords.language() === "en" ? "en-GB" : elastosWords.locale());
const nameOf = (row) => (row.outside ? row.name : say.again(row.name));

export function usedText(at, now = Date.now() / 1000) {
  if (!Number.isFinite(at)) return "";
  const day = (time) => new Date(time * 1000).toDateString();
  if (day(at) === day(now)) return say("system.used_today");
  if (day(at) === day(now - DAY)) return say("system.used_yesterday");
  const date = new Date(at * 1000);
  const sameYear = date.getFullYear() === new Date(now * 1000).getFullYear();
  return say("system.last_used_on_to_locale_date_string", { toLocaleDateString: date.toLocaleDateString(dateLocale(), { day: "numeric", month: "long", ...(sameYear ? {} : { year: "numeric" }) }) });
}

function endsText(at) {
  return Number.isFinite(at)
    ? say("system.until_to_locale_date_string", { toLocaleDateString: new Date(at * 1000).toLocaleDateString(dateLocale(), { day: "numeric", month: "long", year: "numeric" }) }) : "";
}

const UNTIL = { app_ends: ` ${say("system.until_the_app_ends_2")}`, one_use: ` ${say("system.for_one_use")}`, app_removed: ` ${say("system.they_go_with_the_app")}`, taken_back: "" };
const PEOPLE = "M9 11.500a3.500 3.500 0 1 0 0-7 3.500 3.500 0 0 0 0 7zM2.500 19.500a6.500 6.500 0 0 1 13 0M16 5a3.300 3.300 0 0 1 0 6.300M18 14a6.500 6.500 0 0 1 3.500 5.500";

// A sentence that Home wrote for the person, or none.
function told(error) {
  const text = String(error?.detail ?? "").trim();
  return text && text.length < 300 && !/^[<{]/.test(text) ? say.again(text) : "";
}

export function bindRights(document, fetchJson, shellHeaders, requestPasskeyStepUp) {
  const section = document.querySelector("#rights");
  const part = (name) => section.querySelector(`[data-rights="${name}"]`);
  const [list, status, empty, note, refused, lasts, retry] =
    ["list", "status", "empty", "note", "refused", "lasts", "retry"].map(part);
  const refusedList = refused.querySelector("ul");
  const choices = [...lasts.querySelectorAll("[role=radio]")];
  let view = null;
  let busy = false;
  let reading = 0;

  const make = (tag, className = "", text = "") => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  };
  const announce = (text) => { status.textContent = text; };
  const post = (path, body) => fetchJson(`${PATH}/${path}`, {
    method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify(body),
  });

  function face(row) {
    if (row.icon) {
      const image = make("img", "rights-icon");
      image.src = `/apps/${row.icon}/icons/icon-64.png`;
      image.alt = "";
      return image;
    }
    if (row.kind === "person" && !row.outside) {
      // All contacts together are no person with a name of their own.
      const several = make("span", "rights-icon rights-letter rights-person");
      const drawing = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      drawing.setAttribute("viewBox", "0 0 24 24");
      drawing.setAttribute("aria-hidden", "true");
      const line = document.createElementNS("http://www.w3.org/2000/svg", "path");
      line.setAttribute("d", PEOPLE);
      drawing.appendChild(line);
      several.appendChild(drawing);
      return several;
    }
    const letters = String(nameOf(row)).split(/[\s._-]+/).filter(Boolean).slice(0, row.kind === "person" ? 2 : 1);
    const tile = make("span", `rights-icon rights-letter rights-${row.kind}`, letters.map((word) => [...word][0].toUpperCase()).join(""));
    tile.setAttribute("aria-hidden", "true");
    return tile;
  }

  function line(row, sentences, action) {
    const item = make("li", "rights-row");
    const words = make("div", "rights-words");
    const name = make("strong");
    if (row.outside) name.appendChild(elastosSheet.nameNode(row.name, document));
    else name.textContent = nameOf(row);
    // Two makers can give their apps one name, so the maker's key is there.
    if (row.maker) name.title = say("system.the_key_of_its_maker_elastos_sheet", { elastosSheet: elastosSheet.clean(row.maker) });
    const text = make("p");
    for (const parts of sentences) {
      const sentence = make("span");
      elastosSheet.fill(sentence, parts, document);
      text.append(sentence, " ");
    }
    words.append(name, text);
    item.append(face(row), words);
    if (action) item.appendChild(action);
    return item;
  }

  function button(label, name, press) {
    const node = make("button", "pc2-btn rights-act", label);
    node.type = "button";
    node.setAttribute("aria-label", `${label}: ${elastosSheet.clean(name)}`);
    node.disabled = busy;
    node.addEventListener("click", press);
    return node;
  }

  function show(next) {
    view = next;
    list.replaceChildren(...view.rows.map((row) => {
      const sentences = row.rights.map((right) => [...say.againParts(right.says), UNTIL[right.until] ?? ""]);
      const time = [usedText(row.used_at), endsText(row.ends_at)].filter(Boolean).join(" ");
      if (time) sentences.push([time]);
      const label = row.kind === "home_app" ? say("system.turn_off") : say("system.take_back");
      return line(row, sentences, row.can_end ? button(label, nameOf(row), () => end(row)) : null);
    }));
    empty.hidden = view.rows.length > 0 || view.unread.length > 0;
    refusedList.replaceChildren(...view.refused.map((row) =>
      line({ ...row, kind: "app", outside: true }, [say.againParts(row.says)],
        button(say("system.allow_after_all"), row.name, () => allow(row)))));
    refused.hidden = view.refused.length === 0;
    note.textContent = view.lasts === "until_taken_back"
      ? say("system.not_used_for_three_months_home_takes_an_apps") : "";
    // Home cannot say what was chosen while it cannot read the answers.
    lasts.hidden = !view.can_change || !view.lasts;
    for (const choice of choices) {
      const on = choice.dataset.lasts === view.lasts;
      choice.setAttribute("aria-checked", String(on));
      choice.tabIndex = on ? 0 : -1;
      choice.disabled = busy;
    }
    retry.hidden = view.unread.every((name) => name === WITH_PASSKEY);
    if (view.unread.length) {
      const missing = view.unread.map((name) => UNREAD[name] || name).join(", ");
      announce(say("system.home_cannot_show_everything_now_missing", { missing }));
    }
  }

  async function change(work, done, focus) {
    if (busy) return;
    const from = document.activeElement;
    busy = true;
    reading += 1;
    if (view) show(view);
    announce(say("system.one_moment"));
    try {
      const next = await work();
      busy = false;
      show(next);
      announce(next.unread.length ? `${done} ${status.textContent}` : done);
      focus?.();
    } catch (error) {
      busy = false;
      const why = told(error) || say("system.home_did_not_change_this_try_again");
      const back = (next) => {
        show(next);
        announce(why);
        pressed(from)?.focus();
      };
      if (view) back(view);
      // A part can have ended all the same.
      const mine = ++reading;
      const next = await fetchJson(PATH, { headers: shellHeaders() }).catch(() => null);
      if (next && mine === reading && !busy) back(next);
    }
  }

  // The button that was pressed, also when the list is drawn anew since. One
  // that is hidden now cannot hold the keyboard.
  function pressed(from) {
    if (!from || from.getClientRects().length) return from;
    const name = from.getAttribute("aria-label");
    return [...section.querySelectorAll("button")].find((node) => node.getClientRects().length && node.getAttribute("aria-label") === name) || section.querySelector("h1");
  }

  // After a line is gone the next one, or the heading, has the focus.
  const nextTo = (at, inside) => () => {
    const buttons = [...inside.querySelectorAll("button")];
    (buttons[Math.min(at, buttons.length - 1)] || section.querySelector("h1")).focus();
  };

  function end(row) {
    const at = view.rows.filter((other) => other.can_end).indexOf(row);
    return change(async () => {
      if (row.kind === "agent") {
        await fetchJson("/api/apps/system/agents/activate", {
          method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ agent_id: row.id.slice("agent:".length), active: false }),
        });
        return fetchJson(PATH, { headers: shellHeaders() });
      }
      const body = { id: row.id };
      if (row.step_up) {
        announce(say("system.confirm_it_with_your_passkey"));
        body.step_up_token = await requestPasskeyStepUp(row.step_up.operation, row.step_up.request);
      }
      return post("take-back", body);
    }, row.id === "shared-files"
      ? say("system.not_shared_any_more_copies_that_others_have")
      : row.kind === "home_app"
        ? say("system.name_turned_off", { name: elastosSheet.clean(nameOf(row)) })
        : say("system.name_taken_back", { name: elastosSheet.clean(nameOf(row)) }), nextTo(at, list));
  }

  function allow(row) {
    const at = view.refused.indexOf(row);
    return change(async () => {
      try {
        return await post("allow", { id: row.id });
      } catch (error) {
        // Somebody who signed in with a wallet confirms a yes with the passkey.
        if (error.status !== 403) throw error;
        announce(say("system.confirm_it_with_your_passkey"));
        const step_up_token = await requestPasskeyStepUp("system.answers.allow", { id: row.id });
        return post("allow", { id: row.id, step_up_token });
      }
    }, say("system.name_allowed", { name: elastosSheet.clean(row.name) }), nextTo(at, refusedList));
  }

  function choose(choice) {
    const next = choice.dataset.lasts;
    if (!view || next === view.lasts) return;
    const longer = next === "until_taken_back";
    change(async () => {
      if (!longer) return post("lasts", { lasts: next });
      announce(say("system.confirm_it_with_your_passkey"));
      const step_up_token = await requestPasskeyStepUp("system.answers.last", { lasts: next });
      return post("lasts", { lasts: next, step_up_token });
    }, longer ? say("system.from_now_on_home_can_keep_your_answers") : say("system.home_asks_each_time_again_the_answers_it_kept"),
    () => choices.find((other) => other.tabIndex === 0)?.focus());
  }
  for (const choice of choices) {
    choice.addEventListener("click", () => choose(choice));
    choice.addEventListener("keydown", (event) => {
      const step = { ArrowDown: 1, ArrowRight: elastosWords.along(1), ArrowUp: -1, ArrowLeft: elastosWords.along(-1) }[event.key];
      if (!step) return;
      event.preventDefault();
      choices[(choices.indexOf(choice) + step + choices.length) % choices.length].focus();
    });
  }

  async function load() {
    if (busy) return;
    const mine = ++reading;
    if (!view) announce(say("system.loading_2"));
    try {
      const next = await fetchJson(PATH, { headers: shellHeaders() });
      if (mine !== reading || busy) return;
      announce("");
      show(next);
    } catch (error) {
      if (mine !== reading || busy) return;
      retry.hidden = false;
      announce(told(error) || say("system.home_did_not_answer_try_again"));
    }
  }
  retry.addEventListener("click", load);
  return load;
}
