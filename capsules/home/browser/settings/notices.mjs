import "./words.js";

const LIST = new URL("./assets/notices.json", import.meta.url).href;

/** "Licences and sources" of the page for System. `document` and `fetch` are the
    ones of the part of Home's page that it is drawn in, or of a page of its own. */
export function bindNotices(document, fetch) {
  const panel = document.querySelector("#notices");
  const status = panel.querySelector("[role=status]");
  const retry = panel.querySelector("[data-retry]");
  const list = panel.querySelector("select");
  const body = panel.querySelector("pre");
  let parts;
  let loading = false;

  function showPart() {
    const part = parts[list.selectedIndex];
    body.textContent = [part.licence, part.source, part.open, ...part.terms]
      .filter(Boolean).join("\n\n");
    body.scrollTop = 0;
  }

  async function load() {
    if (parts || loading) return;
    loading = true;
    retry.hidden = true;
    status.textContent = say("system.loading_2");
    try {
      const response = await fetch(LIST);
      if (!response.ok) throw Error(response.status);
      const records = await response.json();
      list.replaceChildren(...records.map((part) => {
        const option = document.createElement("option");
        option.textContent = `${part.name} · ${part.version}`;
        return option;
      }));
      parts = records;
      showPart();
      list.hidden = body.hidden = false;
      status.hidden = true;
    } catch {
      parts = null;
      status.textContent = say("system.licences_failed");
      retry.hidden = false;
    } finally {
      loading = false;
    }
  }

  document.querySelector("#open-notices").addEventListener("click", () => {
    panel.showModal();
    return load();
  });
  list.addEventListener("change", showPart);
  retry.addEventListener("click", load);
  panel.querySelector("[data-close]").addEventListener("click", () => panel.close());
}
