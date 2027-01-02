import "./words.js";
import { commitHistoryState } from "./browser-history.js?v=browser-20260520e";
import { isBrowserErrorUrl } from "./browser-runtime-api.js?v=browser-20261110b";

const ADDRESS_EDIT_STALE_MS = 15000;

export function createBrowserLocationController({
  addressInput,
  updateNavState,
  titleSuffix = say("browser.elastos_browser"),
}) {
  let currentUrl = addressInput?.value || "";
  let historyEntries = [];
  let historyIndex = -1;
  let addressDraftDirty = false;
  let keepForPage = false;
  let addressDraftEditedAt = 0;

  function commitHistory(url, mode) {
    const next = commitHistoryState(
      { entries: historyEntries, index: historyIndex },
      url,
      mode,
    );
    historyEntries = next.entries;
    historyIndex = next.index;
    updateNavState();
  }

  function isAddressEditing() {
    if (document.activeElement === addressInput) {
      return true;
    }
    return (
      addressDraftDirty &&
      performance.now() - addressDraftEditedAt < ADDRESS_EDIT_STALE_MS
    );
  }

  // Polling can resume after editing. Even a forced status refresh for the
  // same page leaves the refused address or its unsent correction in place.
  function keepAddressDraft(value) {
    keepForPage = true;
    addressInput.value = value;
  }

  function markAddressDraftEdited() {
    keepForPage = Boolean(addressInput.value.trim());
    addressDraftDirty = true;
    addressDraftEditedAt = performance.now();
  }

  function clearAddressDraft() {
    keepForPage = false;
    addressDraftDirty = false;
    addressDraftEditedAt = 0;
  }

  function shouldUpdateAddressBar(force = false) {
    return force || !isAddressEditing();
  }

  function setCurrentUrl(url, { updateAddress = true, blur = false } = {}) {
    currentUrl = url;
    if (updateAddress) {
      addressInput.value = url;
    }
    if (blur) {
      addressInput.blur();
    }
  }

  function resetAddressToCurrent() {
    clearAddressDraft();
    addressInput.value = currentUrl;
    addressInput.blur();
  }

  function getCurrentUrl() {
    return currentUrl;
  }

  function syncBrowserLocation(
    url,
    title = "",
    mode = "push",
    { forceAddress = false } = {},
  ) {
    // The bar names the page that is shown, also one that is not from the web.
    if (!url || typeof url !== "string" || isBrowserErrorUrl(url)) {
      return;
    }
    if (url === currentUrl) {
      if (!keepForPage && shouldUpdateAddressBar(forceAddress)) {
        addressInput.value = url;
      }
      if (title) {
        document.title = `${title} - ${titleSuffix}`;
      }
      if (historyIndex < 0 || historyEntries[historyIndex] !== url) {
        commitHistory(url, mode);
      }
      updateNavState();
      return;
    }
    keepForPage = false;
    currentUrl = url;
    if (shouldUpdateAddressBar(forceAddress)) {
      addressInput.value = url;
    }
    if (title) {
      document.title = `${title} - ${titleSuffix}`;
    }
    commitHistory(url, mode);
  }

  return {
    clearAddressDraft,
    getCurrentUrl,
    isAddressEditing,
    keepAddressDraft,
    markAddressDraftEdited,
    resetAddressToCurrent,
    setCurrentUrl,
    syncBrowserLocation,
  };
}
