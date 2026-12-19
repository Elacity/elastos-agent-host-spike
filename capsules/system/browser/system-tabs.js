    (function () {
      const shell = document.querySelector(".settings");
      if (!shell) {
        return;
      }
      shell.addEventListener("click", (event) => {
        const item = event.target.closest(".settings-sidebar-item");
        if (!item || !shell.contains(item)) {
          return;
        }
        const tab = (item.getAttribute("data-settings") || "").trim();
        if (!tab) {
          return;
        }
        for (const node of document.querySelectorAll(".settings-sidebar-item")) {
          node.classList.toggle("active", node.getAttribute("data-settings") === tab);
        }
        for (const node of document.querySelectorAll(".settings-content")) {
          node.classList.toggle("active", node.getAttribute("data-settings") === tab);
        }
        const container = document.querySelector(".settings-content-container");
        if (container) {
          container.scrollTop = 0;
        }
      });
    })();

    // The update restart can refuse this document's modules once. This classic
    // script starts System even when the inline retry is refused by policy.
    if (!window.__elastosSystemCutover) {
      window.__elastosSystemCutover = true;
      void (async () => {
        const loaderBase = "./system-load.mjs?v=update-hop-1";
        for (let attempt = 0; attempt < 12; attempt += 1) {
          if (attempt > 0) {
            const delay = Math.min(500 * attempt, 5000);
            await new Promise((resolve) => {
              setTimeout(resolve, delay);
            });
          }
          try {
            const loaderUrl = attempt === 0 ? loaderBase : `${loaderBase}&retry=${attempt}`;
            const loader = await import(loaderUrl);
            await loader.startSystemAfterCutover(attempt);
            return;
          } catch (error) {
            console.error("System did not start. Trying again.", error);
          }
        }
        const page = new URL(location.href);
        const reloads = Number(page.searchParams.get("cutover") || "0");
        let replaced = false;
        if (reloads < 2) {
          page.searchParams.set("cutover", String(reloads + 1));
          try {
            history.replaceState(null, "", page.href);
            replaced = true;
          } catch {
            replaced = false;
          }
        }
        if (replaced) {
          location.reload();
          return;
        }
        const node = document.querySelector(".system-error");
        if (node) {
          node.hidden = false;
          node.textContent = "System did not start. Reload Home to try again.";
        }
      })();
    }
