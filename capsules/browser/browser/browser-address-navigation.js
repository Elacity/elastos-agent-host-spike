import "./words.js";
import { websiteDidNotOpen } from "./browser-status.js?v=browser-20261222a";

export async function navigateBrowserAddress(state, value) {
  if (!state.browserInternetAllowed) return state.requestInternetNavigation(value);
  let nextUrl;
  try {
    nextUrl = state.normalizeUrl(value);
  } catch (error) {
    state.keepAddressDraft(value);
    state.showStatus(say("browser.this_website_did_not_open_check_the_address_or"));
    throw error;
  }
  const currentUrl = state.currentBrowserUrl();
  const crossStreamTarget = !state.sameBrowserStreamTarget(currentUrl, nextUrl);
  state.clearAddressDraft();
  if (!state.currentPage?.page_id) {
    return state.requestRuntimeOpen(nextUrl);
  }
  if (state.browserInternetInterrupted) return state.requestRuntimeOpen(nextUrl);
  if (state.selectedBrowserEngineId !== state.currentBrowserEngineId) {
    return state.requestRuntimeOpen(nextUrl);
  }
  if (state.selectedRemoteExitId !== state.currentRemoteExitId) {
    return state.requestRuntimeOpen(nextUrl);
  }
  if (state.isBrowserErrorUrl(currentUrl)) {
    state.showStatus(say("browser.recovering_visible_address_for_url_in_a_fresh", { visibleAddressForUrl: state.visibleAddressForUrl(nextUrl) }), {
      sticky: true,
    });
    return state.requestRuntimeOpen(nextUrl);
  }
  state.addressInput.value = nextUrl;
  state.addressInput.blur();
  state.setLoading(true);
  state.showStatus(say("browser.opening_visible_address_for_url", { visibleAddressForUrl: state.visibleAddressForUrl(nextUrl) }), { sticky: true });
  const openingStatus = state.statusNode.firstChild;
  try {
    const response = await state.sendBrowserInput(
      { type: "browser_command", command: "navigate", url: nextUrl },
      { history: "push" },
    );
    if (response?.accepted === true && state.statusNode.firstChild === openingStatus) {
      state.window.clearTimeout(state.statusTimer);
      state.statusNode.dataset.visible = "false";
    }
    state.startPageStatusPolling();
  } catch (error) {
    // Chromium shows why. A new start would close the pages of this window and find the website no better.
    if (websiteDidNotOpen(error)) {
      if (state.statusNode.firstChild === openingStatus) {
        state.keepAddressDraft(value);
        state.showStatus(state.friendlyOpenError(error));
      }
      state.startPageStatusPolling();
      throw error;
    }
    if (crossStreamTarget) {
      state.showStatus(say("browser.reopening_visible_address_for_url_in_a_fresh", { visibleAddressForUrl: state.visibleAddressForUrl(nextUrl) }), {
        sticky: true,
      });
      return state.requestRuntimeOpen(nextUrl);
    }
    if (state.statusNode.firstChild === openingStatus) {
      state.keepAddressDraft(value);
      state.showStatus(state.friendlyOpenError(error), { sticky: true });
    }
    throw error;
  } finally {
    state.setLoading(false);
  }
}
