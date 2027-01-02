// Draws what this computer's own program says about Home, and sends back what
// is pressed. All sentences about the state come from that program.
const get = (id) => document.getElementById(id);
let seen = 0;
let view = null;
let opening = null;
let sending = false;
let missedPress = false;

const amount = (bytes) => bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${(bytes / 1e6).toFixed(bytes < 1e7 ? 1 : 0)} MB`;

async function send(body) {
  if (sending) return;
  sending = true;
  missedPress = false;
  const report = seen;
  const hash = location.hash;
  // Placing just the icon can go straight to running, without a setup report.
  if (body.do === "install") opening = "page";
  // Open Home asks the icon to open the page itself.
  if (body.do === "open") opening = "icon";
  if (["stop", "remove"].includes(body.do)) opening = null;
  get("with").disabled = true;
  document.querySelectorAll("button").forEach((button) => { button.disabled = true; });
  const answer = await fetch("do", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  }).catch(() => null);
  // A refusal can reach the page without an intermediate "removing" report.
  if (answer?.ok && body.do === "remove" && location.hash === "#remove") {
    history.replaceState(null, "", location.pathname);
  }
  missedPress = !answer?.ok && seen === report && location.hash === hash;
  sending = false;
  get("with").disabled = false;
  draw();
}

function draw() {
  if (!view) return;
  const asking = location.hash === "#remove" && ["running", "stopped", "trouble", "new"].includes(view.phase);
  // A fresh question starts on Keep. Status updates leave an open form alone.
  if (!asking || get("remove").hidden) get("remove").reset();
  get("remove").hidden = !asking;
  get("now").hidden = asking;
  document.querySelectorAll("button").forEach((button) => { button.disabled = sending; });
  if (get("title").textContent !== view.title) get("title").textContent = view.title;
  const retry = missedPress ? "Home could not confirm your request. Please try again." : "";
  const status = asking ? retry : "";
  if (get("remove-status").textContent !== status) get("remove-status").textContent = status;
  const text = !asking && retry ? `${view.text} ${retry}` : view.text;
  if (get("text").textContent !== text) get("text").textContent = text;
  document.querySelectorAll("[data-in]").forEach((part) => {
    const recovery = view.removal_paused && ["open", "stop"].includes(part.dataset.do);
    part.hidden = !recovery && !part.dataset.in.split(" ").includes(view.phase);
  });
  get("again").hidden = view.phase !== "trouble" || !view.again;
  get("log").hidden = view.phase !== "trouble" || !view.exact;
  const working = ["installing", "starting", "updating", "stopping", "removing"].includes(view.phase);
  const known = view.phase === "installing" && view.all > 0;
  const part = known ? Math.floor(view.have * 100 / view.all) : 0;
  get("bar").hidden = !working;
  get("bar").classList.toggle("open", !known);
  get("bar").firstElementChild.style.width = known ? `${part}%` : "";
  if (known) get("bar").setAttribute("aria-valuenow", part);
  else get("bar").removeAttribute("aria-valuenow");
  get("count").hidden = view.phase !== "installing";
  const some = !known ? "" : view.step === 2 ? ` · ${amount(view.have)} of ${amount(view.all)}` : ` · ${view.have} of ${view.all}`;
  get("count").textContent = `Step ${view.step} of 4${some}`;
  get("version").textContent = view.version ? `Version ${view.version}` : "";
  get("left").hidden = !view.left.length;
  get("left").replaceChildren(...view.left.map((text) => Object.assign(document.createElement("li"), { textContent: text })));
  // Before the installation the switch is a wish, and it stays as the person
  // left it when the first try did not work.
  if (["running", "stopped"].includes(view.phase)) get("with").checked = view.start_with;
  if (view.again === "install") get("with").checked = view.install_start ?? view.start_with;
  sure();
}

function sure() {
  const all = document.querySelector("input[name=what]:checked").value === "all";
  get("sure").hidden = !all;
  get("yes").textContent = all ? "Delete everything" : "Remove Home";
  get("yes").disabled = sending || all && get("typed").value.trim().toLowerCase() !== "delete everything";
}

function show(next) {
  const before = view?.phase;
  if (next.phase !== before || next.text !== view?.text) missedPress = false;
  view = next;
  if (before === undefined) get("with").checked = true;
  // After installation, Try again starts Home without another installing phase.
  if (view.phase === "trouble" && view.again !== "start") opening = null;
  if (opening && view.phase === "running" && !view.start_failed) {
    // A different tab can read this report first. Only the tab opening Home
    // releases the installer, even when its own next poll was delayed.
    const here = opening === "page";
    opening = null;
    void fetch("opened", {
      method: "POST", keepalive: true, headers: { "Content-Type": "application/json" }, body: JSON.stringify(seen),
    }).catch(() => {});
    if (here) return location.replace(view.home);
  }
  if (["removing", "removed"].includes(view.phase)) history.replaceState(null, "", location.pathname);
  draw();
}

async function look() {
  for (let missed = 0; missed < 3;) {
    try {
      const answer = await fetch(`now?after=${seen}`);
      if (!answer.ok) throw new Error(answer.status);
      const next = await answer.json();
      seen = next.count;
      missed = 0;
      show(next.view);
    } catch {
      if (view?.phase === "removed") return;
      missed += 1;
      await new Promise((later) => setTimeout(later, 500 * missed));
    }
  }
  get("now").hidden = get("remove").hidden = true;
  get("lost").hidden = false;
}

document.querySelectorAll("[data-do]").forEach((button) => button.addEventListener("click", () => {
  const body = { do: button.dataset.do };
  if (body.do === "install") body.start_with = get("with").checked;
  send(body);
}));
get("again").addEventListener("click", () => {
  if (view.again === "remove") location.hash = "remove";
  else send({ do: view.again, start_with: get("with").checked });
});
get("with").addEventListener("change", () => {
  if (view.phase !== "new") send({ do: "start-with", on: get("with").checked });
});
get("ask").addEventListener("click", () => { location.hash = "remove"; });
get("keep").addEventListener("click", () => {
  missedPress = false;
  history.replaceState(null, "", location.pathname);
  draw();
});
get("remove").addEventListener("input", sure);
get("remove").addEventListener("submit", (event) => {
  event.preventDefault();
  if (get("yes").disabled) return;
  const all = document.querySelector("input[name=what]:checked").value === "all";
  send({ do: "remove", everything: all, typed: get("typed").value.trim().toLowerCase() });
});
window.addEventListener("hashchange", () => {
  missedPress = false;
  draw();
  if (!get("remove").hidden) get("keep").focus();
});
look();
