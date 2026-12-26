// What the apps that run now were allowed. One press takes one right back; the app keeps the others.
const PATH = "/api/apps/system/app-rights";
const UNREADABLE = "Home could not say what your apps may do. Open Security again to see it.";

export function bindAppRights(document, fetchJson, shellHeaders) {
  const section = document.querySelector("#app-rights");
  const list = section.querySelector("#app-rights-list");
  const status = section.querySelector("[role=status]");
  // Only the newest answer is shown. A list that was asked for before or
  // during a change can still hold the right that is gone.
  let newest = 0;
  let taking = false;
  let shown = "";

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
    list.replaceChildren(...(apps.length ? apps.map(appRow) : [line("No app is open.")]));
    // The keyboard stays on the right it was on, or goes to what became of it.
    const same = [...list.querySelectorAll("button")].find((button) => button.dataset.right === held);
    if (held) (same ?? status).focus();
    return true;
  }

  function appRow({ launch, app, opened_by_another: another, rights }) {
    const row = document.createElement("div");
    row.className = "pc2-group-row";
    row.append(line(app, "pc2-card-label"));
    if (another) row.append(line("Another person on this Home opened it."));
    for (const right of rights) row.append(rightRow(launch, app, right));
    if (!rights.length) row.append(line("You allowed this app nothing, or took it back."));
    return row;
  }

  function rightRow(launch, app, right) {
    const row = document.createElement("div");
    row.className = "pc2-card-row";
    const words = document.createElement("div");
    words.append(line(`It can ${right.does}.`));
    // It stays until Home has the confirmation, whatever happens to this page.
    if (right.unfinished) words.append(line("Home could not confirm that this right is gone. The app may still have it. Try again, or restart Home to end every right."));
    const button = document.createElement("button");
    button.className = "pc2-btn";
    button.type = "button";
    button.dataset.right = right.id;
    button.textContent = right.unfinished ? "Try again" : "Take back";
    button.setAttribute("aria-label", `${button.textContent}: ${app} can ${right.does}`);
    button.onclick = () => takeBack(launch, app, right);
    row.append(words, button);
    return row;
  }

  async function takeBack(launch, app, right) {
    if (taking) return;
    taking = true;
    newest += 1;
    status.textContent = `Taking it back: ${app} can ${right.does}.`;
    let words;
    let failed = false;
    try {
      const answer = await fetchJson(`${PATH}/withdraw`, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ launch, right: right.id }),
      });
      words = answer.still
        ? `You took this back, but ${app} can still ${right.does}: it was also allowed to ${answer.still}. Take that back too to stop it.`
        : answer.parts?.length
        ? `You took this back, but ${app} can still ${answer.parts.join(" and ")}. Take that back too to stop it.`
        : `${app} can no longer ${right.does}. If it needs this again, it asks you in Inbox.`;
      show(answer);
    } catch (error) {
      failed = true;
      words = error.status === 404
        ? `${app} had already lost this right: ${right.does}.`
        : `Home could not finish. ${app} may still ${right.does}. Try again.`;
    }
    taking = false;
    if (failed) await load();
    status.textContent = words;
  }

  // `opened` when the person comes to this page; otherwise something changed.
  async function load(opened = false) {
    if (taking) return;
    const mine = newest += 1;
    if (opened) status.textContent = "";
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
      if (show(answer) || status.textContent === UNREADABLE) status.textContent = "";
    } else if ([401, 403, 501].includes(error.status)) {
      // This Home, or this person, has no such list.
      section.hidden = true;
    } else {
      // What was known stays, with a word that it may be old.
      section.hidden = false;
      status.textContent = UNREADABLE;
    }
  }
  return load;
}
