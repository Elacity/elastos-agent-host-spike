const PATH = "/api/apps/system/app-rights";

export function bindAppRights(document, fetchJson, shellHeaders) {
  const section = document.querySelector("#app-rights");
  const list = section.querySelector("#app-rights-list");
  const status = section.querySelector("[role=status]");
  // Only the newest answer is shown. A list that was asked for before or
  // during a withdrawal can still hold the right that is gone.
  let newest = 0;
  let withdrawing = false;

  function show({ apps }) {
    list.replaceChildren(...apps.map(({ launch, app, rights }) => {
      const row = document.createElement("div");
      row.className = "pc2-group-row";
      const name = document.createElement("div");
      name.className = "pc2-card-label";
      name.textContent = app;
      row.append(name);
      for (const right of rights) row.append(rightRow(launch, app, right));
      if (!rights.length) row.append(text("This app has no rights that you approved."));
      return row;
    }));
    section.hidden = false;
    if (!apps.length) list.append(text("No app is open."));
  }

  function text(words) {
    const line = document.createElement("div");
    line.className = "pc2-card-sublabel";
    line.textContent = words;
    return line;
  }

  function rightRow(launch, app, right) {
    const row = document.createElement("div");
    row.className = "pc2-card-row";
    const button = document.createElement("button");
    button.className = "pc2-btn";
    button.type = "button";
    button.textContent = right.unfinished ? "Try again" : "Withdraw";
    button.setAttribute("aria-label", `Withdraw: ${right.sentence}`);
    button.onclick = async () => {
      if (withdrawing) return;
      withdrawing = button.disabled = true;
      newest += 1;
      status.textContent = "";
      try {
        const answer = await fetchJson(`${PATH}/withdraw`, {
          method: "POST",
          headers: shellHeaders({ "content-type": "application/json" }),
          body: JSON.stringify({ launch, right: right.id }),
        });
        show(answer);
        const left = answer.apps.find((open) => open.launch === launch)?.rights ?? [];
        // The app may have asked again meanwhile, and the person said yes.
        status.textContent = left.some((other) => other.sentence === right.sentence && !other.unfinished)
          ? `The earlier approval is gone. ${app} still has this right, because you approved it again.`
          : `${app} no longer has that right.`;
        withdrawing = false;
      } catch (error) {
        withdrawing = false;
        await load();
        status.textContent = error.status === 404
          ? "This app no longer has that right."
          : "Home could not finish. Try again.";
      }
    };
    const words = document.createElement("div");
    words.append(text(right.sentence));
    // It stays until Home has the confirmation, whatever happens to this page.
    if (right.unfinished) words.append(text("You took this back, and Home could not finish. The app may still use it for other things than messages."));
    row.append(words, button);
    return row;
  }

  async function load() {
    if (withdrawing) return;
    const mine = newest += 1;
    let answer = null;
    try {
      answer = await fetchJson(PATH, { headers: shellHeaders() });
    } catch {
      // Home gives no list, so there is nothing to show.
    }
    if (mine !== newest) return;
    status.textContent = "";
    if (answer) show(answer);
    else section.hidden = true;
  }
  return load;
}
