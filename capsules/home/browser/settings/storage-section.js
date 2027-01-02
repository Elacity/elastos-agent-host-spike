import "./words.js";
import { formatBytes } from "./byte-format.js";

export function bindStorage(doc, request, open) {
  const node = name => doc.querySelector(`#storage-${name}`);
  const click = (name, run) => node(name).addEventListener("click", run);
  const bytes = value => Number.isSafeInteger(value) && value >= 0;
  let generation = 0;
  let clearing = false;
  const reset = () => {
    node("cache").hidden = node("confirm").hidden = true;
    node("copies").textContent = "";
    node("check").disabled = false;
  };
  async function load() {
    if (clearing) return;
    const mine = ++generation;
    reset();
    node("state").textContent = say("system.loading");
    for (const name of ["free", "total", "usable", "trash", "models"]) node(name).textContent = "";
    node("model-row").hidden = true;
    const view = await request("read").catch(() => null);
    if (mine !== generation) return;
    if (!view || ![view.available, view.total, view.usable].every(bytes) ||
        !view.total || view.available > view.total || view.usable > view.available) {
      node("state").textContent = say("system.storage_failed");
      return;
    }
    node("state").textContent = view.level === "full" ? say("system.storage_full")
      : view.level === "low" ? say("system.storage_low") : say("system.storage_reserve");
    node("free").textContent = formatBytes(view.available, Math.floor);
    for (const name of ["total", "usable", "trash", "models"]) {
      node(name).textContent = formatBytes(view[name], Math.floor);
    }
    node("model-row").hidden = !bytes(view.models);
    node("cache").hidden = view.cache_available !== true;
  }
  click("refresh", load);
  click("library", () => open("library"));
  click("manage", () => open("models"));
  click("check", async () => {
    const mine = generation;
    node("check").disabled = true;
    node("copies").textContent = say("system.loading");
    const count = await request("cache").catch(() => null);
    if (mine !== generation) return;
    node("copies").textContent = bytes(count?.bytes)
      ? say("system.storage_cached", { size: formatBytes(count.bytes) }) : say("system.storage_failed");
    node("confirm").hidden = !bytes(count?.bytes) || !count.bytes;
    node("check").disabled = !node("confirm").hidden;
    if (!node("confirm").hidden) node("keep").focus?.();
  });
  click("keep", () => {
    node("confirm").hidden = true;
    node("check").disabled = false;
    node("check").focus?.();
  });
  click("clear", async () => {
    if (clearing || node("confirm").hidden) return;
    clearing = true;
    node("confirm").hidden = true;
    node("copies").textContent = say("system.loading");
    const result = await request("clear").catch(() => null);
    clearing = false;
    const mine = generation + 1;
    await load();
    if (mine !== generation) return;
    node("copies").textContent = bytes(result?.bytes)
      ? say("system.storage_freed", { size: formatBytes(result.bytes) }) : say("system.storage_clear_failed");
  });
  return load;
}
