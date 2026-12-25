export function bindWebAccess(document, fetchJson, shellHeaders, requestPasskeyStepUp) {
  const section = document.querySelector("#www");
  const enabled = section.querySelector("#www-enabled");
  const mode = section.querySelector("select");
  const hosts = section.querySelector("textarea");
  const save = section.querySelector("button");
  const status = section.querySelector("[role=status]");
  const path = "/api/apps/system/www-policy";
  let dirty = false;
  let shown; // what Home answered last: a save changes only this
  section.oninput = () => { dirty = true; status.textContent = "Unsaved changes."; };
  function show(policy) {
    dirty = false;
    enabled.checked = policy.enabled;
    mode.value = policy.allowed_hosts === null ? "all" : "listed";
    hosts.value = (policy.allowed_hosts ?? []).join("\n");
    hosts.disabled = mode.value === "all";
  }
  mode.onchange = () => { hosts.disabled = mode.value === "all"; };
  save.onclick = async () => {
    const allowed_hosts = mode.value === "all" ? null : hosts.value.split(/[,\n]/).map(s => s.trim()).filter(Boolean);
    const intent = { enabled: enabled.checked, allowed_hosts };
    if (allowed_hosts?.length > 64 || allowed_hosts?.some(h => h.length > 253)) {
      status.textContent = "Use up to 64 hosts with up to 253 characters each."; return;
    }
    enabled.disabled = mode.disabled = save.disabled = hosts.disabled = true;
    status.textContent = "Confirm the change with your passkey.";
    let changed = false;
    try {
      const stepUpToken = await requestPasskeyStepUp("system.www.set", intent);
      show(shown = await fetchJson(path, {
        method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ ...intent, shown: shown && { enabled: shown.enabled, allowed_hosts: shown.allowed_hosts }, step_up_token: stepUpToken }),
      }));
      status.textContent = "Web access saved.";
    } catch (error) {
      changed = error.status === 409;
      if (error.status === 503) {
        status.textContent = "Home could not save the www policy. Check Home storage and try again.";
      } else {
        status.textContent = error.status === 422
          ? "Home can use 16 publisher addresses. Remove one first."
          : error.status === 400 || error.status === 413
          ? "Use up to 64 exact host names without paths or ports."
          : "Could not confirm the change. Check your admin passkey and try again.";
      }
    } finally {
      enabled.disabled = mode.disabled = save.disabled = false;
      mode.onchange();
    }
    if (!changed) return;
    dirty = false;
    await load();
    if (shown) status.textContent = "The list changed in the meantime. This is the list now. Make your change again.";
  };
  let loading;
  async function load(focus) {
    if (!dirty && !save.disabled) try {
      section.hidden = true;
      loading ??= fetchJson(path, { headers: shellHeaders() });
      show(shown = await loading);
      status.textContent = "";
    } catch (error) {
      shown = undefined;
      if (error.status !== 503) return;
      show({ enabled: false, allowed_hosts: [] });
      status.textContent = "Home cannot read the www policy. Save new settings to replace it.";
    } finally { loading = null; }
    section.hidden = false;
    if (focus) { section.scrollIntoView({ block: "start" }); enabled.focus(); }
  }
  return load;
}
