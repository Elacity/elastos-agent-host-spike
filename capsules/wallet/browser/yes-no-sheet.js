/* One helper for every yes-or-no sheet, in Home and in its apps.
 *
 * Words from outside: a name another person, app or file supplies is shown
 * isolated, and its direction marks become visible signs, so they cannot turn
 * the words around it. Stored names are never changed.
 *
 * Work under way: a sheet begins a run, and Escape, Close, a person switch or
 * a lock ends it. A late answer finds its run ended and sends nothing.
 *
 * A plain script, so classic pages load it with a script tag and modules with
 * a side-effect import. Vendored by `just vendor-ui`.
 */
(() => {
  if (globalThis.elastosSheet) return;

  const MARKS = /[؜‎‏‪-‮⁦-⁩]/g;
  const ESCAPES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };

  function clean(value) {
    return String(value ?? "").replace(MARKS, "�");
  }

  function nameNode(name, doc = globalThis.document) {
    const isolated = doc.createElement("bdi");
    isolated.setAttribute("dir", "auto");
    isolated.style.unicodeBidi = "isolate";
    isolated.textContent = clean(name);
    return isolated;
  }

  function nameHtml(name) {
    const text = clean(name).replace(/[&<>"']/g, (character) => ESCAPES[character]);
    return `<bdi dir="auto" style="unicode-bidi:isolate">${text}</bdi>`;
  }

  // Parts are plain words, or { name } for words from outside. Plain words lose
  // their marks too: a sentence can carry an outside word nobody marked.
  function fill(target, parts, doc = globalThis.document) {
    if (typeof target.replaceChildren !== "function"
      || typeof doc?.createElement !== "function" || typeof doc.createTextNode !== "function") {
      target.textContent = parts.map((part) => clean(typeof part === "string" ? part : part.name)).join("");
      return;
    }
    target.replaceChildren();
    for (const part of parts) {
      if (typeof part !== "string") target.appendChild(nameNode(part.name, doc));
      else if (part) target.appendChild(doc.createTextNode(clean(part)));
    }
  }

  const sheets = new Set();
  let person = new AbortController();

  // One sheet's work. `retired` closes the sheet when the person changes.
  function run(retired = () => {}) {
    let current = null;
    const sheet = {
      retired,
      get busy() { return current !== null; },
      begin() {
        sheet.end();
        const mine = current = new AbortController();
        return {
          signal: mine.signal,
          live: () => current === mine,
          done() { if (current === mine) current = null; },
        };
      },
      end() {
        const ended = current;
        current = null;
        ended?.abort();
      },
    };
    sheets.add(sheet);
    return sheet;
  }

  // The person changed or Home locked: end all work and close every sheet.
  // One sheet that fails to close must not keep another open.
  function retireAll() {
    person.abort();
    person = new AbortController();
    for (const sheet of sheets) {
      try {
        sheet.end();
        sheet.retired();
      } catch (error) {
        console.error("home could not close a question", error);
      }
    }
  }

  globalThis.elastosSheet = Object.freeze({
    clean, nameNode, nameHtml, fill, run, retireAll,
    // Aborts when the person who is signed in now is no longer the one asked.
    personSignal: () => person.signal,
  });
})();
