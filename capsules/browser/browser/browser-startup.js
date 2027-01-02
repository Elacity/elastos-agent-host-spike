// Startup reads live window state across asynchronous permission and ownership checks.
import "./words.js";
export function startBrowser(state) {
  const requestedStartupUrl = state.params.get("url");
  const initialUrl = requestedStartupUrl || state.DEFAULT_URL;
  state.addressInput.value = initialUrl;
  state.setLoading(true);
  state.showStatus(say("browser.browser_is_checking_its_engine_wait_or_reopen"), { sticky: true });
  return state.checkBrowserInternet(initialUrl)
    .finally(() => {
      if (state.browserInternetPollingActive) state.watchInternetPermission();
    })
    .then(granted => granted ? state.fetchBrowserSummary({ remoteServices: false }) : null)
    .then(async (summary) => {
      if (!summary || !state.browserInternetPollingActive || state.homeWindowCloseInFlight || state.homeWindowTerminalCloseConfirmed) return;
      if (await state.restoreRuntimePageViewer(summary)) {
        return state.continueRestoredInternetNavigation();
      }
      if (!state.browserInternetPollingActive || state.homeWindowCloseInFlight || state.homeWindowTerminalCloseConfirmed) return;
      if (!state.internetContinuationUrl && !state.explicitBrowserOpen) {
        state.setLoading(false);
        state.showStatus(say("browser.type_a_website_address_to_open_it"));
        return;
      }
      const url = state.internetContinuationUrl || initialUrl;
      state.internetContinuationUrl = null;
      return state.requestRuntimeOpen(url, { history: "replace" });
    })
    .catch((error) => {
      if (state.unloadCleanupStarted || state.homeWindowCloseInFlight || state.homeWindowTerminalCloseConfirmed) return;
      if (state.isAuthoritySessionError(error) && state.requestHomeRelaunch(state.friendlyOpenError(error))) {
        return;
      }
      state.setLoading(false);
      state.showStatus(state.friendlyOpenError(error), { sticky: true });
    });
}
