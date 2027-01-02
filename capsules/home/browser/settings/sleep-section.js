// Whether this computer sleeps while Home runs. The switch saves at once.
import "./words.js";
const PATH = "/api/apps/system/sleep";

/** `signal` ends it with the page: no late answer, and no press. */
export function bindSleep(root, fetchJson, shellHeaders, signal, words = elastosWords) {
  const row = root.querySelector("#computer-sleep");
  const choice = row.querySelector("input");
  const switched = row.querySelector(".system-switch");
  const label = row.querySelector("[data-sleep=label]");
  const message = row.querySelector("[data-sleep=message]");
  let view = null;
  let busy = false;
  let revision = 0;

  function show(next) {
    view = next;
    label.textContent = words.say.again(view.label);
    message.textContent = words.say.again(view.message);
    choice.checked = view.on === true;
    choice.disabled = false;
    switched.hidden = !view.can_change;
    row.hidden = false;
  }
  choice.onchange = async () => {
    if (signal?.aborted || busy || !view) return;
    revision += 1;
    busy = true;
    choice.disabled = true;
    try {
      const next = await fetchJson(PATH, {
        signal, method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ on: choice.checked }),
      });
      if (!signal?.aborted) show(next);
    } catch {
      if (signal?.aborted) return;
      show(view);
      message.textContent = words.say("system.home_could_not_save_your_change_try_again");
    } finally {
      busy = false;
    }
  };
  signal?.addEventListener("abort", () => {
    choice.onchange = null;
    row.hidden = true;
  }, { once: true });

  return async () => {
    if (signal?.aborted || busy) return;
    const read = ++revision;
    try {
      const next = await fetchJson(PATH, { signal, headers: shellHeaders() });
      if (!signal?.aborted && read === revision) show(next);
    } catch {
      if (!signal?.aborted && read === revision) row.hidden = true;
    }
  };
}
