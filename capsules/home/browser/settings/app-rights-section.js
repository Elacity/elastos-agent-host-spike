// What the apps that run now were allowed. One press takes one right back; the app keeps the others.
import "./words.js";
const PATH = "/api/apps/system/app-rights";
const UNREADABLE = say("system.home_could_not_say_what_your_apps_may_do_open");

export function bindAppRights(document, fetchJson, shellHeaders) {
  const section = document.querySelector("#app-rights");
  const list = section.querySelector("#app-rights-list");
  const status = section.querySelector("[role=status]");
  // Only the newest answer is shown. A list that was asked for before or
  // during a change can still hold the right that is gone.
  let newest = 0;
  let taking = false;
  let presses = 0;
  let shown = "";
  // What became of the last press, and whether the list may be old.
  let said = "";
  let unread = false;

  function tell(words = said) {
    said = words;
    status.textContent = [said, unread && UNREADABLE].filter(Boolean).join(" ");
  }

  function line(words, className = "pc2-card-sublabel") {
    const node = document.createElement("div");
    node.className = className;
    node.textContent = words;
    return node;
  }

  // Whether the list is another one than before.
  function show({ apps }) {
    section.hidden = false;
    const now = JSON.stringify(apps);
    if (now === shown) return false;
    shown = now;
    const held = document.activeElement?.dataset?.right;
    list.replaceChildren(...(apps.length ? apps.map(appRow) : [line(say("system.no_app_is_open"))]));
    // The keyboard stays on the right it was on, or goes to what became of it.
    const same = [...list.querySelectorAll("button")].find((button) => button.dataset.right === held);
    if (held) (same ?? status).focus();
    return true;
  }

  function appRow({ launch, app, opened_by_another: another, rights }) {
    const row = document.createElement("div");
    row.className = "pc2-group-row";
    row.append(line(app, "pc2-card-label"));
    if (another) row.append(line(say("system.another_person_on_this_home_opened_it")));
    for (const right of rights) row.append(rightRow(launch, app, right));
    if (!rights.length) row.append(line(say("system.you_allowed_this_app_nothing_or_took_it_back")));
    return row;
  }

  function rightRow(launch, app, right) {
    const row = document.createElement("div");
    row.className = "pc2-card-row";
    const words = document.createElement("div");
    words.append(line(say("system.it_can_does", { does: right.does })));
    // It stays until Home has the confirmation, whatever happens to this page.
    if (right.unfinished) words.append(line(say("system.home_could_not_confirm_that_this_right_is")));
    const button = document.createElement("button");
    button.className = "pc2-btn";
    button.type = "button";
    button.dataset.right = right.id;
    button.textContent = right.unfinished ? say("system.try_again") : say("system.take_back");
    button.setAttribute("aria-label", `${button.textContent}: ${app} can ${right.does}`);
    button.onclick = () => takeBack(launch, app, right);
    row.append(words, button);
    return row;
  }

  async function takeBack(launch, app, right) {
    if (taking) return;
    taking = true;
    newest += 1;
    const press = presses += 1;
    unread = false;
    tell(say("system.taking_it_back_app_can_does", { app, does: right.does }));
    let words;
    let failed = false;
    try {
      const answer = await fetchJson(`${PATH}/withdraw`, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ launch, right: right.id }),
      });
      words = answer.still
        ? say("system.you_took_this_back_but_app_can_still_does_it", { app, does: right.does, still: answer.still })
        : answer.parts?.length
        ? say("system.you_took_this_back_but_app_can_still_parts", { app, parts: answer.parts.join(" and ") })
        : say("system.app_can_no_longer_does_if_it_needs_this_again", { app, does: right.does });
      show(answer);
    } catch (error) {
      failed = true;
      words = error.status === 404
        ? say("system.app_had_already_lost_this_right_does", { app, does: right.does })
        : say("system.home_could_not_finish_app_may_still_does_try", { app, does: right.does });
    }
    taking = false;
    if (failed) await load();
    // The person went on to another right in the meantime.
    if (press === presses) tell(words);
  }

  // `opened` when the person comes to this page; otherwise something changed.
  async function load(opened = false) {
    if (taking) return;
    const mine = newest += 1;
    if (opened) tell("");
    let answer = null;
    let error = null;
    try {
      answer = await fetchJson(PATH, { headers: shellHeaders() });
    } catch (failure) {
      error = failure;
    }
    if (mine !== newest) return;
    if (answer) {
      // What was said last is about the list that stood there.
      unread = false;
      tell(show(answer) ? "" : said);
    } else if ([401, 403, 501].includes(error.status)) {
      // This Home, or this person, has no such list.
      section.hidden = true;
    } else {
      // What was known stays, with a word that it may be old.
      section.hidden = false;
      unread = true;
      tell();
    }
  }
  return load;
}
