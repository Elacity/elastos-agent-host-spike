import "./words.js";
export function bindWebAccess(document, fetchJson, shellHeaders, requestPasskeyStepUp) {
  const section = document.querySelector("#www");
  const enabled = section.querySelector("#www-enabled");
  const mode = section.querySelector("select");
  const hosts = section.querySelector("textarea");
  const save = section.querySelector("button");
  const status = section.querySelector("[role=status]");
  const path = "/api/apps/system/www-policy";
  let dirty = false;
  let conflict = false; // A change event can replace the read that follows a 409.
  let loading;
  let shown; // what Home answered last: a save changes only this
  section.oninput = () => { dirty = true; conflict = false; status.textContent = say("system.unsaved_changes"); };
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
      status.textContent = say("system.use_up_to_64_hosts_with_up_to_253_characters"); return;
    }
    loading = null;
    conflict = false;
    enabled.disabled = mode.disabled = save.disabled = hosts.disabled = true;
    status.textContent = say("system.confirm_the_change_with_your_passkey");
    try {
      const stepUpToken = await requestPasskeyStepUp("system.www.set", intent);
      show(shown = await fetchJson(path, {
        method: "POST", headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ ...intent, shown: shown && { enabled: shown.enabled, allowed_hosts: shown.allowed_hosts }, step_up_token: stepUpToken }),
      }));
      status.textContent = shown.publisher_list_skipped
        ? say("system.web_access_saved_publisher_list_skipped")
        : say("system.web_access_saved");
      section.dispatchEvent(new Event("web-access-saved"));
    } catch (error) {
      if (error.status === 409) {
        conflict = true;
        status.textContent = say("system.loading_2");
      } else if (error.status === 503) {
        status.textContent = say("system.home_could_not_save_the_www_policy_check_home");
      } else {
        status.textContent = error.status === 422
          ? say("system.home_can_use_16_publisher_addresses_remove")
          : error.status === 400 || error.status === 413
          ? say("system.use_up_to_64_exact_host_names_without_paths")
          : say("system.could_not_confirm_the_change_check_your_admin");
      }
    } finally {
      enabled.disabled = mode.disabled = save.disabled = false;
      mode.onchange();
    }
    if (!conflict) return;
    dirty = false;
    if (section.hidden) { conflict = false; status.textContent = ""; return; }
    await load(false);
  };
  async function load(focus) {
    if (section.hidden) conflict = false;
    // Focusing an open panel during recovery must not look like closing it.
    const refresh = !section.hidden && (!focus || conflict);
    let read;
    const stale = () => read !== loading || (refresh && (section.hidden || dirty || save.disabled));
    if (!dirty && !save.disabled) try {
      if (!refresh) section.hidden = true;
      loading = fetchJson(path, { headers: shellHeaders() });
      read = loading;
      const policy = await read;
      if (stale()) return;
      // Home also reports this form's own save. Keep its confirmation.
      if (refresh && !conflict && shown?.enabled === policy.enabled
          && JSON.stringify(shown.allowed_hosts) === JSON.stringify(policy.allowed_hosts)) return;
      show(shown = policy);
      status.textContent = conflict ? say("system.the_list_changed_in_the_meantime_this_is_the") : "";
      conflict = false;
    } catch (error) {
      if (stale()) return;
      conflict = false;
      shown = undefined;
      if (error.status !== 503) { section.hidden = true; return; }
      show({ enabled: false, allowed_hosts: [] });
      status.textContent = say("system.home_cannot_read_the_www_policy_save_new");
    } finally { if (loading === read) loading = null; }
    section.hidden = false;
    if (focus) { section.scrollIntoView({ block: "start" }); enabled.focus(); }
  }
  load.dirty = () => dirty && !save.disabled;
  return load;
}
