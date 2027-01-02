import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import {
  METHOD_MONOGRAMS,
  shortAddress,
  namesForMethod,
  isPasskeyManagedAccount,
  walletDisplay,
  accountDisplayName,
  chainLabel,
  methodForAccount,
  readText,
} from "./wallet-format.js?v=wallet-20261225a";
import {
  actionButton,
  methodMark,
  showChildren,
  walletDisplayMark,
  textNode,
} from "./wallet-render.js?v=wallet-20261225a";
import { inventoryEntryUses } from "/apps/home/wallet-signin-methods.mjs?v=wallet-signin-4";
import { walletConnectorKind } from "/apps/home/wallet-signin-options.mjs?v=wallet-signin-4";

export function createWalletPreferences({
  closeModal,
  fetchJson,
  getHomeToken,
  modalButton,
  notifyHomeSummaryChanged,
  openFlowModal,
  renderAll,
  requestPasskeyStepUp,
  refreshWalletState,
  shellHeaders,
  showStatus,
}) {
  const homeParentOrigin = new URLSearchParams(window.location.search).get("home_origin") || "";
  const privacyButton = document.querySelector("#wallet-privacy");
  const settingsDrawerNode = document.querySelector("#wallet-settings-drawer");
  const activityDrawerNode = document.querySelector("#wallet-activity-drawer");
  const drawerBackdropNode = document.querySelector("#wallet-drawer-backdrop");
  const settingsOpenButton = document.querySelector("#wallet-settings-open");
  const methodsNode = document.querySelector("#wallet-methods");

  let methodsKey;
  const CURRENCIES = ["usd", "btc", "ela"];
  // Home keeps these two for the person. What is pressed here is newer than any
  // answer that was asked for before Home kept the press.
  let privacyMode = false;
  let displayCurrency = CURRENCIES[0];
  let viewRead = false;
  let pressed = {};
  let kept = {};
  let saves = 0;
  let keeping = Promise.resolve();
  let activeDrawer = "";
  let drawerCloseTimer = 0;
  const DRAWER_MS = 320;

  function bindPreferenceEvents() {
    privacyButton?.addEventListener("click", onTogglePrivacy);
    settingsOpenButton?.addEventListener("click", () => openDrawer("settings"));
    drawerBackdropNode?.addEventListener("click", closeDrawers);
    document.querySelectorAll("[data-wallet-currency]").forEach((button) => {
      button.addEventListener("click", () => setDisplayCurrency(button.dataset.walletCurrency));
    });
    document.querySelectorAll("[data-wallet-close-drawer]").forEach((button) => {
      button.addEventListener("click", closeDrawers);
    });
    methodsNode?.addEventListener("click", onMethodClick);
    document.querySelector("#wallet-signin-system")?.addEventListener("click", event => {
      event.preventDefault();
      const homeToken = getHomeToken();
      if (homeToken && homeParentOrigin && window.top !== window) {
        window.top.postMessage({type:"home:open-target", target:"system", homeToken,
          query:{settings:"account"}}, homeParentOrigin);
      }
    });
  }

  function prefersReducedMotion() {
    return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  }

  function drawerFor(name) {
    if (name === "settings") {
      return settingsDrawerNode;
    }
    if (name === "activity") {
      return activityDrawerNode;
    }
    return null;
  }

  function renderMethods(accounts, approvalMethods = {}, inventory = { entries: [], unavailable: true }) {
    if (!methodsNode) {
      return;
    }
    const { useInventory, entries } = inventoryRows(accounts, inventory);
    if (!useInventory) {
      // Remove acts on one chain record. Include each record in the render key too.
      accounts = accounts.flatMap(account => accountRecords(account).map(record => ({
        ...record, method: account.method, name: account.name, network: chainLabel(record.chain_namespace),
      })));
    }
    const key = JSON.stringify([accounts.map(account => ({
      account_id: account.account_id, method: account.method, name: account.name,
      network: account.network, address: account.address,
      wallet_display_name: account.wallet_display_name, wallet_mark: account.wallet_mark,
    })), entries.map(entry => ({
      inventory_id: entry.inventory_id,
      address: entry.address,
      sign_in: Boolean(entry.sign_in),
      account_ids: (entry.accounts || []).map(account => account.account_id),
      wallet_display_name: entry.wallet_display_name,
    })), approvalMethods, useInventory]);
    // Balance refreshes keep the same connector buttons through click dispatch.
    if (methodsKey === key) return;
    methodsKey = key;
    const connectedNames = (methodId) => useInventory
      ? entries.filter(entry => methodIdForInventoryEntry(entry) === methodId)
        .map(entry => inventoryRowName(entry))
      : namesForMethod(accounts, methodId);
    const walletConnectConnected = connectedNames("wc");
    const walletConnectAvailable = approvalMethods.walletconnect?.available === true;
    const methods = [
      { id: "passkey", label: say("wallet.built_in_addresses"), hint: approvalMethods.left_out?.includes("browser") ? say("wallet.passkey_controlled_wallet_send_needs_one") : say("wallet.passkey_controlled_wallet_send_and_sites_in"), connected: connectedNames("passkey") },
      { id: "metamask", label: "MetaMask", hint: say("wallet.metamask_or_another_wallet_in_this_browser"), connected: connectedNames("metamask"), target: "wallet-metamask", addLabel: say("wallet.connect"), openLabel: say("wallet.add_address") },
      { id: "btc", label: "UniSat", hint: say("wallet.connect_with_unisat"), connected: connectedNames("btc"), target: "wallet-unisat", addLabel: say("wallet.connect"), openLabel: say("wallet.add_address") },
      {
        id: "wc",
        label: "WalletConnect",
        hint: walletConnectAvailable ? say("wallet.connect_with_your_wallet") : say("wallet.walletconnect_connection_is_unavailable"),
        connected: walletConnectConnected,
        target: walletConnectAvailable ? "wallet-walletconnect" : "",
        addLabel: say("wallet.connect"),
        openLabel: say("wallet.add_address"),
      },
    ].filter((method) => method.id !== "wc" || walletConnectAvailable || method.connected.length > 0);

    const existing = new Map();
    for (const group of methodsNode.querySelectorAll(":scope > .wallet-method-group")) {
      existing.set(group.dataset.walletMethodId, group);
    }
    const nextGroups = methods.map((method) => {
      const items = useInventory
        ? entries.filter(entry => methodIdForInventoryEntry(entry) === method.id)
        : accounts.filter(account => account.method === method.id);
      // One address stands here once for each chain, and is still one address.
      method.addresses = new Set(items.map(({ address }) => readText(address).toLowerCase())).size;
      const group = existing.get(method.id);
      if (group) {
        existing.delete(method.id);
        updateMethodGroup(group, method, items, accounts, useInventory);
        return group;
      }
      return methodGroup(method, items, accounts, useInventory);
    });
    for (const leftover of existing.values()) leftover.remove();
    showChildren(methodsNode, nextGroups);
  }

  function inventoryAddressEquals(namespace, left, right) {
    const a = readText(left), b = readText(right);
    if (!a || !b) return false;
    if (String(namespace).startsWith("eip155:")) return a.toLowerCase() === b.toLowerCase();
    return a === b;
  }

  function entryCoversRecord(entry, record) {
    return entry.chain_namespace === record.chain_namespace
      && inventoryAddressEquals(entry.chain_namespace, entry.address, record.address);
  }

  function accountRecords(account) {
    return Array.isArray(account.account_records) && account.account_records.length
      ? account.account_records
      : [account];
  }

  function inventoryRows(accounts, inventory) {
    if (!inventory || inventory.unavailable || !Array.isArray(inventory.entries)) {
      return { useInventory: false, entries: [] };
    }
    const entries = inventory.entries.map(entry => ({
      ...entry,
      accounts: Array.isArray(entry.accounts) ? entry.accounts : [],
    }));
    for (const account of accounts) {
      for (const record of accountRecords(account)) {
        if (entries.some(entry => entryCoversRecord(entry, record))) continue;
        entries.push({
          inventory_id: `${record.chain_namespace}:${readText(record.address)}`,
          address: record.address,
          chain_namespace: record.chain_namespace,
          accounts: [record],
          wallet_display_name: record.wallet_display_name || account.wallet_display_name,
          sign_in: null,
        });
      }
    }
    return { useInventory: true, entries };
  }

  function paymentRecordForEntry(entry, accounts = []) {
    const records = Array.isArray(entry?.accounts) ? entry.accounts : [];
    const withId = records.find(record => record && record.account_id);
    if (withId) return withId;
    if (records.length === 0) return null;
    for (const account of accounts) {
      const match = accountRecords(account).find(record =>
        record.account_id
        && record.chain_namespace === entry.chain_namespace
        && inventoryAddressEquals(entry.chain_namespace, record.address, entry.address)
      );
      if (match) return match;
    }
    return null;
  }

  function methodIdForInventoryEntry(entry) {
    const uses = inventoryEntryUses(entry);
    if (uses.builtIn) return "passkey";
    const connector = walletConnectorKind(entry.sign_in?.connector || entry.accounts[0]?.connector_id || "");
    if (connector === "metamask") return "metamask";
    if (connector === "unisat") return "btc";
    if (connector === "walletconnect") return "wc";
    if (entry.accounts[0]) return methodForAccount(entry.accounts[0]);
    return "unknown";
  }

  function inventoryRowName(entry) {
    const reported = entry.wallet_display_name || entry.accounts[0]?.wallet_display_name;
    if (typeof reported === "string" && reported.trim()) return reported;
    const uses = inventoryEntryUses(entry);
    if (uses.builtIn) return say("wallet.built_in_address");
    const connector = walletConnectorKind(entry.sign_in?.connector || entry.accounts[0]?.connector_id || "");
    return ({ metamask: "MetaMask", unisat: "UniSat", walletconnect: "WalletConnect" })[connector] || say("wallet.your_wallet");
  }

  function walletUseLine(entry, payment) {
    const uses = inventoryEntryUses(entry);
    const payments = uses.payments || Boolean(payment?.account_id);
    if (uses.builtIn) return "";
    if (payments && uses.signIn) return say("wallet.payments_in_wallet_sign_in_managed_in_system");
    if (uses.signIn) return say("wallet.sign_in_managed_in_system_accounts");
    if (payments) return say("wallet.payments_in_wallet_sign_in_available_in");
    return "";
  }

  function methodGroup(method, methodItems, accounts, useInventory) {
    const group = document.createElement("section");
    group.className = "wallet-method-group";
    group.dataset.walletMethodId = method.id;
    group.setAttribute("aria-label", method.label);
    group.append(methodRow(method));
    syncMethodAccountRows(group, methodItems, accounts, useInventory);
    return group;
  }

  function updateMethodGroup(group, method, methodItems, accounts, useInventory) {
    group.dataset.walletMethodId = method.id;
    group.setAttribute("aria-label", method.label);
    let head = group.querySelector(":scope > .wallet-method-head");
    if (head) updateMethodHead(head, method);
    else group.prepend(methodRow(method));
    syncMethodAccountRows(group, methodItems, accounts, useInventory);
  }

  function methodHeadSubtitle(method) {
    return method.connected.length > 0
      ? (method.id === "passkey" ? say("wallet.passkey_addresses_addresses", { addresses: method.addresses }) : say("wallet.connected_addresses_addresses", { addresses: method.addresses }))
      : method.hint;
  }

  function updateMethodHead(head, method) {
    const body = head.querySelector(":scope > div");
    const title = body?.querySelector(":scope > strong");
    const subtitle = body?.querySelector(":scope > span");
    if (title) title.textContent = method.label;
    if (subtitle) subtitle.textContent = methodHeadSubtitle(method);
    const existing = head.querySelector("[data-wallet-open-method]");
    const chip = head.querySelector(".wallet-method-chip");
    if (method.target) {
      const label = method.connected.length > 0
        ? method.openLabel || say("wallet.open")
        : method.addLabel || say("wallet.add");
      chip?.remove();
      if (existing && existing.dataset.walletOpenMethod === method.target) {
        if (existing.textContent !== label) existing.textContent = label;
      } else {
        existing?.remove();
        head.append(actionButton(label, "walletOpenMethod", method.target, true));
      }
    } else if (method.connected.length > 0 || method.id === "passkey") {
      existing?.remove();
      if (!chip) head.append(textNode("span", say("wallet.connected"), "wallet-method-chip"));
    } else {
      existing?.remove();
      chip?.remove();
    }
  }

  function syncMethodAccountRows(group, methodItems, accounts, useInventory) {
    const head = group.querySelector(":scope > .wallet-method-head");
    const existingRows = [...group.querySelectorAll(":scope > .wallet-method-account")];
    const unused = new Set(existingRows);
    const nextRows = [];
    if (useInventory) {
      for (const entry of methodItems) {
        const payment = paymentRecordForEntry(entry, accounts);
        const signature = inventoryRowSignature(entry, payment);
        const row = existingRows.find(node => node.dataset.walletInventoryId === entry.inventory_id);
        if (row && row.dataset.walletInventoryKey === signature) {
          unused.delete(row);
          nextRows.push(row);
        } else {
          nextRows.push(methodInventoryRow(entry, payment));
        }
      }
    } else {
      for (const account of methodItems) {
        const signature = JSON.stringify([account.account_id, account.name, account.network]);
        const row = existingRows.find(node => node.dataset.walletAccountKey === signature);
        if (row) {
          unused.delete(row);
          nextRows.push(row);
        } else {
          nextRows.push(methodAccountRow(account, signature));
        }
      }
    }
    for (const row of unused) row.remove();
    showChildren(group, head ? [head, ...nextRows] : nextRows);
  }

  function inventoryRowSignature(entry, payment) {
    return JSON.stringify({
      inventory_id: entry.inventory_id,
      address: entry.address,
      namespace: entry.chain_namespace,
      sign_in: Boolean(entry.sign_in),
      account_id: payment?.account_id || "",
      name: inventoryRowName(entry),
      use: walletUseLine(entry, payment),
    });
  }

  function methodRow(method) {
    const row = document.createElement("article");
    row.className = "wallet-method wallet-method-head";
    row.append(methodMark(method.id, METHOD_MONOGRAMS[method.id], true, ""));
    const body = document.createElement("div");
    body.append(
      textNode("strong", method.label),
      textNode("span", methodHeadSubtitle(method)),
    );
    row.append(body);
    if (method.target) {
      const label = method.connected.length > 0
        ? method.openLabel || say("wallet.open")
        : method.addLabel || say("wallet.add");
      row.append(actionButton(label, "walletOpenMethod", method.target, true));
    } else if (method.connected.length > 0 || method.id === "passkey") {
      row.append(textNode("span", say("wallet.connected"), "wallet-method-chip"));
    }
    return row;
  }

  function isolatedName(tag, value, className) {
    const node = textNode(tag, value, className);
    node.dir = "auto";
    node.style.unicodeBidi = "isolate";
    return node;
  }

  function methodInventoryRow(entry, payment) {
    const row = document.createElement("article");
    row.className = "wallet-method wallet-method-account";
    if (entry.inventory_id) row.dataset.walletInventoryId = entry.inventory_id;
    const uses = inventoryEntryUses(entry);
    const name = inventoryRowName(entry);
    const network = `${chainLabel(entry.chain_namespace)} · ${shortAddress(entry.address)}`;
    const displayAccount = {
      address: entry.address,
      chain_namespace: entry.chain_namespace,
      method: methodIdForInventoryEntry(entry),
      name,
      network: chainLabel(entry.chain_namespace),
      wallet_display_name: entry.wallet_display_name || payment?.wallet_display_name
        || entry.accounts[0]?.wallet_display_name,
      wallet_mark: payment?.wallet_mark || entry.accounts[0]?.wallet_mark,
      proof_type: uses.builtIn ? "managed_evm" : payment?.proof_type || entry.accounts[0]?.proof_type,
      account_id: payment?.account_id,
    };
    row.dataset.walletInventoryKey = inventoryRowSignature(entry, payment);
    const monogram = accountMonogram(displayAccount);
    const body = document.createElement("div");
    const title = isolatedName("strong", name, "wallet-card-name");
    body.append(title, textNode("span", network));
    const display = walletDisplay(displayAccount);
    if (!uses.builtIn && display.name !== say("wallet.your_wallet") && display.name !== title.textContent) {
      body.append(isolatedName("span", display.name, "wallet-display-name"));
    }
    const useLine = walletUseLine(entry, payment);
    if (useLine) body.append(textNode("span", useLine));
    row.append(
      uses.builtIn
        ? methodMark(displayAccount.method || "passkey", monogram, true, displayAccount.chain_namespace)
        : walletDisplayMark(display.mark),
      body,
    );
    if (payment && payment.account_id) {
      const remove = actionButton(say("wallet.remove"), "walletRemoveAccount", payment.account_id, true);
      remove.dataset.walletAccountName = name;
      remove.dataset.walletDisplayName = name;
      remove.dataset.walletAccountManaged = String(uses.builtIn);
      remove.dataset.walletAccountDescription = network;
      row.append(remove);
    }
    return row;
  }

  function methodAccountRow(account, signature) {
    const row = document.createElement("article");
    row.className = "wallet-method wallet-method-account";
    row.dataset.walletAccountKey = signature;
    const monogram = accountMonogram(account);
    const body = document.createElement("div");
    const name = isolatedName("strong", accountDisplayName(account), "wallet-card-name");
    body.append(name, textNode("span", `${account.network} · ${shortAddress(account.address)}`));
    const display = walletDisplay(account);
    if (!isPasskeyManagedAccount(account) && display.name !== accountDisplayName(account)) {
      body.append(isolatedName("span", display.name, "wallet-display-name"));
    }
    row.append(
      isPasskeyManagedAccount(account)
        ? methodMark(account.method || "unknown", monogram, true, account.chain_namespace)
        : walletDisplayMark(display.mark),
      body,
    );
    const remove = actionButton(say("wallet.remove"), "walletRemoveAccount", account.account_id, true);
    remove.dataset.walletAccountName = `${account.name} (${account.network})`;
    remove.dataset.walletDisplayName = accountDisplayName(account);
    remove.dataset.walletAccountManaged = String(isPasskeyManagedAccount(account));
    remove.dataset.walletAccountDescription = `${account.network} · ${shortAddress(account.address)}`;
    row.append(remove);
    return row;
  }

  function accountMonogram(account) {
    const fromName = String(account?.name || "")
      .trim()
      .charAt(0)
      .toUpperCase();
    if (fromName) {
      return fromName;
    }
    return METHOD_MONOGRAMS[account?.method] || "?";
  }

  function onMethodClick(event) {
    const remove = event.target && event.target.closest("[data-wallet-remove-account]");
    if (!remove) {
      return;
    }
    const accountId = readText(remove.dataset.walletRemoveAccount);
    if (!accountId) {
      return;
    }
    const name = readText(remove.dataset.walletAccountName) || "address";
    const displayName = readText(remove.dataset.walletDisplayName) || name;
    // Keep peer identity separate from the trusted confirmation sentence.
    const heading = textNode("h2", "");
    heading.append(...say.parts("wallet.remove_name", { name: elastosSheet.nameNode(displayName) }));
    // In-window confirm sheet (same modal the flows use); the passkey prompt
    // that follows remains the real authority gate.
    openFlowModal(
      say("wallet.remove_display_name", { displayName }),
      remove.dataset.walletAccountManaged === "true"
        ? say("wallet.built_in_addresses_require_their_wallet")
        : say("wallet.remove_this_address_from_wallet_your_funds_2"),
      [textNode("p", remove.dataset.walletAccountDescription || "", "wallet-state")],
      [
        modalButton(say("wallet.cancel"), closeModal, true),
        modalButton(say("wallet.remove"), () => removeAccount(remove, accountId, name), false, true),
      ],
      { surface: "modal", headingNode: heading },
    );
  }

  async function removeAccount(remove, accountId, name) {
    closeModal();
    remove.disabled = true;
    try {
      const stepUpToken = await requestPasskeyStepUp(
        "wallet.account.delete",
        { account_id: accountId },
      );
      await fetchJson(`/api/apps/wallet/wallet/accounts/${encodeURIComponent(accountId)}`, {
        method: "DELETE",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ step_up_token: stepUpToken }),
      });
      showStatus(say("wallet.name_removed", { name }), "success", { safe: true });
      notifyHomeSummaryChanged();
      await refreshWalletState();
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      remove.disabled = false;
    }
  }

  function openDrawer(name) {
    window.clearTimeout(drawerCloseTimer);
    const next = drawerFor(name);
    if (!next) {
      return;
    }
    // Swap drawers without animating the previous closed mid-flight.
    for (const node of [settingsDrawerNode, activityDrawerNode]) {
      if (node && node !== next) {
        node.classList.remove("is-open");
        node.hidden = true;
      }
    }
    activeDrawer = name;
    next.hidden = false;
    if (drawerBackdropNode) {
      drawerBackdropNode.hidden = false;
    }
    void next.offsetWidth;
    void drawerBackdropNode?.offsetWidth;
    next.classList.add("is-open");
    drawerBackdropNode?.classList.add("is-open");
  }

  function closeDrawers() {
    window.clearTimeout(drawerCloseTimer);
    activeDrawer = "";
    settingsDrawerNode?.classList.remove("is-open");
    activityDrawerNode?.classList.remove("is-open");
    drawerBackdropNode?.classList.remove("is-open");
    const finish = () => {
      if (settingsDrawerNode) {
        settingsDrawerNode.hidden = true;
      }
      if (activityDrawerNode) {
        activityDrawerNode.hidden = true;
      }
      if (drawerBackdropNode) {
        drawerBackdropNode.hidden = true;
      }
    };
    if (prefersReducedMotion()) {
      finish();
      return;
    }
    drawerCloseTimer = window.setTimeout(finish, DRAWER_MS);
  }

  /**
   * What Home kept, also from another window. `asked` is what `viewAsked` said when this
   * was asked for. Null: Home cannot read it. Then amounts are hidden, or stay as they are.
   */
  function applyView(view, otherPerson = false, asked = saves) {
    if (otherPerson) pressed = kept = {};
    else if (viewRead && !view) return;
    viewRead = true;
    const fromHome = (name) => !pressed[name] && asked >= (kept[name] ?? 0);
    if (fromHome("hidden")) privacyMode = view === null || view?.hidden === true;
    if (fromHome("currency")) displayCurrency = CURRENCIES.includes(view?.currency) ? view.currency : CURRENCIES[0];
    applyCurrencySelection();
    applyPrivacyState();
  }

  // One after the other, in the order of the presses, also while the window closes.
  function keep(change) {
    const names = Object.keys(change);
    for (const name of names) pressed = { ...pressed, [name]: change };
    keeping = keeping.then(() => fetchJson("/api/apps/wallet/view", {
      method: "POST",
      keepalive: true,
      headers: shellHeaders({ "content-type": "application/json" }),
      body: JSON.stringify(change),
    })).then(() => {
      saves += 1;
      for (const name of names) if (pressed[name] === change) {
        pressed = { ...pressed, [name]: null };
        kept = { ...kept, [name]: saves };
      }
    }).catch(() => showStatus(say("wallet.home_could_not_keep_this_choice_it_lasts"), "error", { safe: true }));
  }

  function onTogglePrivacy() {
    privacyMode = !privacyMode;
    keep({ hidden: privacyMode });
    applyPrivacyState();
    renderAll();
  }

  function setDisplayCurrency(currency) {
    if (!CURRENCIES.includes(currency)) {
      return;
    }
    displayCurrency = currency;
    keep({ currency });
    applyCurrencySelection();
    renderAll();
  }

  function applyCurrencySelection() {
    document.querySelectorAll("[data-wallet-currency]").forEach((button) => {
      button.classList.toggle("is-active", button.dataset.walletCurrency === displayCurrency);
    });
  }

  function applyPrivacyState() {
    const label = privacyMode ? say("wallet.show_balances") : say("wallet.hide_balances");
    const short = privacyMode ? say("wallet.show") : say("wallet.hide");
    if (privacyButton) {
      privacyButton.querySelector("span").textContent = short;
      privacyButton.setAttribute("aria-label", label);
      privacyButton.setAttribute("aria-pressed", privacyMode ? "true" : "false");
      privacyButton.title = label;
      privacyButton.classList.toggle("is-active", privacyMode);
    }
    if (window.parent !== window) {
      // The parent has no origin of its own, and this is no secret.
      window.parent.postMessage(
        {
          type: "wallet:privacy-state",
          privacyMode,
        },
        "*",
      );
    }
  }

  function togglePrivacy() {
    onTogglePrivacy();
  }

  // `start`: this press was for connecting, and the window begins with it.
  function openApprovalMethod(target, start = false) {
    const activeHomeToken = getHomeToken();
    if (!target || !activeHomeToken || !homeParentOrigin || window.top === window) {
      return;
    }
    // Home opens the connector and says where.
    window.top.postMessage({
      type: "home:open-target",
      target,
      homeToken: activeHomeToken,
      ...(start ? { query: { start: "1" } } : {}),
    }, homeParentOrigin);
  }

  return {
    applyCurrencySelection,
    applyPrivacyState,
    applyView,
    bindPreferenceEvents,
    closeDrawers,
    getDisplayCurrency: () => displayCurrency,
    getPrivacyMode: () => privacyMode,
    openApprovalMethod,
    openDrawer,
    renderMethods,
    togglePrivacy,
    viewAsked: () => saves,
  };
}
