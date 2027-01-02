import "../words.js";
import { isShut } from "./photo-store.js";

export function createLibraryRealtime({
  applyFolderChanges,
  loadCurrentFolder,
  onShut,
  parentUri,
  showError,
  state,
}) {
  // A change that came before this connection, or between two, was not told.
  // So the first change that is told after one lists the folder.
  let toldAll = false;

  async function startLibraryEventStream() {
    if (state.eventSource || !state.homeToken) {
      return;
    }
    window.clearTimeout(state.eventReconnectTimer);
    const controller = new AbortController();
    const source = { close: () => controller.abort() };
    state.eventSource = source;
    toldAll = false;
    try {
      const response = await fetch("/api/provider/object/events/stream", {
        headers: { "x-elastos-home-token": state.homeToken },
        signal: controller.signal,
      });
      // Home ends this stream when it locks, and answers the next one so. The
      // page hears it here in every place, and also while nobody sees it.
      if (isShut(response.status)) onShut();
      if (!response.ok || !response.body) {
        throw new Error(say.english("library.library_event_stream_failed_status", { status: response.status }));
      }
      await readLibraryEventStream(response.body);
    } catch (error) {
      if (error?.name !== "AbortError") {
        console.warn("Library event stream interrupted", error);
      }
    } finally {
      if (state.eventSource === source) {
        state.eventSource = null;
        state.eventReconnectTimer = window.setTimeout(startLibraryEventStream, 2_000);
      }
    }
  }

  async function readLibraryEventStream(body) {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    while (true) {
      const { done, value } = await reader.read();
      buffer += decoder.decode(value || new Uint8Array(), { stream: !done }).replace(/\r\n/g, "\n");
      let boundary = buffer.indexOf("\n\n");
      while (boundary >= 0) {
        const block = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        handleLibraryEventBlock(block);
        boundary = buffer.indexOf("\n\n");
      }
      if (done) {
        return;
      }
    }
  }

  function handleLibraryEventBlock(block) {
    const lines = block.split("\n");
    const event = lines.find((line) => line.startsWith("event:"))?.slice(6).trim();
    if (event !== "library-events") {
      return;
    }
    const data = lines
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).trimStart())
      .join("\n");
    try {
      handleLibraryEventsPayload(JSON.parse(data || "{}"));
    } catch (error) {
      console.warn("Library event stream returned invalid payload", error);
    }
  }

  function stopLibraryEventStream() {
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
    window.clearTimeout(state.eventReconnectTimer);
    window.clearTimeout(state.eventRefreshTimer);
    state.eventRefreshTimer = null;
  }

  function handleLibraryEventsPayload(payload) {
    if (payload?.schema !== "elastos.library.events/v1") {
      return;
    }
    const events = Array.isArray(payload.events) ? payload.events : [];
    if (!events.some(eventTouchesCurrentFolder)) return;
    if (toldAll && !state.eventRefreshTimer && applyFolderChanges(events)) return;
    toldAll = true;
    scheduleLibraryEventRefresh();
  }

  // One listing at a time: what changes meanwhile is listed once, afterwards.
  let refreshing = false;
  let refreshAgain = false;

  function scheduleLibraryEventRefresh() {
    window.clearTimeout(state.eventRefreshTimer);
    state.eventRefreshTimer = window.setTimeout(refreshAfterEvent, 180);
  }

  async function refreshAfterEvent() {
    state.eventRefreshTimer = null;
    // The folder that is being opened now is read again after it is open.
    if (state.loading) {
      scheduleLibraryEventRefresh();
      return;
    }
    if (refreshing) {
      refreshAgain = true;
      return;
    }
    refreshing = true;
    try {
      await loadCurrentFolder({ quiet: true });
    } catch (error) {
      showError(error);
    } finally {
      refreshing = false;
      if (refreshAgain) {
        refreshAgain = false;
        scheduleLibraryEventRefresh();
      }
    }
  }

  function eventTouchesCurrentFolder(event) {
    if (!state.currentUri) return false;
    return eventUris(event).some((uri) => uriTouchesFolder(uri, state.currentUri));
  }

  function eventUris(event) {
    const details = event && typeof event.details === "object" ? event.details : {};
    return [
      event?.uri,
      details.old_uri,
      details.original_uri,
      details.source_uri,
      details.trash_uri,
      details.target_uri,
      details.object?.uri,
    ].filter(Boolean).map(String);
  }

  function uriTouchesFolder(uri, folderUri) {
    const folder = String(folderUri || "").replace(/\/+$/, "");
    const value = String(uri || "").replace(/\/+$/, "");
    return value === folder || value.startsWith(folder + "/") || parentUri(value) === folder;
  }

  return {
    scheduleLibraryEventRefresh,
    startLibraryEventStream,
    stopLibraryEventStream,
  };
}
