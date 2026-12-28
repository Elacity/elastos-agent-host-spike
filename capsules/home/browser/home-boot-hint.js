(() => {
  try {
    const hintKey = "elastos.home.active-shell-hint";
    const hintedShell = window.localStorage.getItem(hintKey);
    if (hintedShell !== "home-cli") {
      window.localStorage.removeItem(hintKey);
      return;
    }
    document.documentElement.dataset.homeShellHint = "alternate";
    document.documentElement.dataset.homeShellBoot = "alternate";
  } catch (_error) {}
})();
// The two questions every visit of Home begins with: does the session still
// stand, and what does this Home look like now. They are asked here, while the
// large files are on their way. fetchJson (shell-core.js) gives each answer out
// once; whoever asks later, such as the page after a sign-in, asks anew.
window.homeFirstAnswers = new Map([
  ["/api/auth/sessions/refresh", "POST"],
  ["/api/apps/home/summary", "GET"],
].map(([url, method]) => {
  const answer = fetch(url, { method, headers: { "content-type": "application/json" } });
  answer.catch(() => {}); // whoever takes it hears of it
  return [url, answer];
}));

// "Welcome home": the picture between the passphrase and the open desktop. The
// page loads again there. The page before leaves a note for the next one in
// this tab, which reads it once and shows the same picture from its first
// moment. The note holds the person's name and whether a kit was saved.
(() => {
  const NOTE = "elastos.home.arrival/v1", FRESH_MS = 60_000;
  const picture = () => document.getElementById("home-arrival");
  const show = ({ name, kit }) => {
    const node = picture(), person = typeof name === "string" ? name.trim().slice(0, 64) : "";
    node.querySelector("#home-arrival-name").hidden = !person;
    node.querySelector("bdi").textContent = person;
    node.querySelector("#home-arrival-letter").textContent = person ? [...person][0].toUpperCase() : "e";
    node.querySelector("#home-arrival-kit").hidden = kit !== true;
    node.classList.remove("home-arrival-leaving");
    node.hidden = false;
  };
  const words = (shown) => {
    const node = document.getElementById("home-opening");
    if (node) node.hidden = !shown;
  };
  globalThis.homeArrival = Object.freeze({
    // From here until end() the page says that Home opens (#home-opening).
    wait() { words(true); },
    begin(details) {
      show(details);
      try { sessionStorage.setItem(NOTE, JSON.stringify({ ...details, at: Date.now() })); } catch (_error) {}
    },
    // Until the picture is on the screen, so that no black page follows.
    async painted() {
      const landscape = new Image();
      landscape.src = "/apps/home-gui/wallpaper.webp";
      await landscape.decode().catch(() => {});
      if (!document.hidden) await new Promise((next) => { requestAnimationFrame(() => requestAnimationFrame(next)); });
    },
    end() {
      words(false);
      const node = picture();
      if (!node || node.hidden) return;
      node.classList.add("home-arrival-leaving");
      const [leaving] = node.getAnimations();
      if (!leaving) { node.hidden = true; return; }
      leaving.finished.then(() => { node.hidden = true; }, () => {});
    },
  });
  let note = null;
  try {
    note = JSON.parse(sessionStorage.getItem(NOTE));
    sessionStorage.removeItem(NOTE);
  } catch (_error) {}
  if (!note || !(Math.abs(Date.now() - note.at) < FRESH_MS)) return;
  const body = new MutationObserver(() => {
    if (!picture()?.querySelector("#home-arrival-end")) return;
    body.disconnect();
    show(note);
  });
  body.observe(document.documentElement, { childList: true, subtree: true });
})();
