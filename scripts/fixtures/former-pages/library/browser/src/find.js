// Library's search field looks in all places. What lies in the open folder
// answers at once; Home's list of files adds the rest, by name and by the words
// of text files. Trash and Spaces are looked through where they are open.

import "../words.js";
const FIND_URL = "/api/apps/library/search";
const TYPING_MS = 120;
const MOST = 50;

/** One thing that Home found, as this page shows an item. What Library knows
 * of it beyond that comes when somebody opens it or asks for its menu. */
export function foundObject(found) {
  return {
    uri: String(found.id || ""),
    name: String(found.name || ""),
    kind: found.kind === "folder" ? "directory" : "file",
    mime: String(found.media_type || ""),
    size: Number(found.size) || 0,
    modified_at: Number(found.modified_at) || 0,
    capabilities: ["open"],
    found: { in: String(found.in?.name || say("library.home")), text: found.found_in === "text" },
  };
}

export function createLibraryFind({ fetch, getHomeToken, providerApi, scheduleContentRender, setTimer, clearTimer, state }) {
  let asking = null;
  let typing = 0;

  function set(found) {
    state.found = { query: "", looking: false, reading: false, failed: false, objects: [], ...found };
    state.foundByUri = new Map(state.found.objects.map((object) => [object.uri, object]));
    state.foundVersion += 1;
    scheduleContentRender();
  }

  function stop() {
    clearTimer(typing);
    asking?.abort();
    asking = null;
  }

  /** The words changed, or the files did. */
  function look({ now = false } = {}) {
    stop();
    const query = state.query.trim();
    if (!query) return set({});
    // What was found keeps the words it was found for. Until the next answer
    // only what fits the new words by its name is shown.
    set({ ...state.found, looking: true, failed: false });
    // Files changed a moment ago: Home looks at the folders again at once.
    if (now) ask(query, { fresh: true });
    else typing = setTimer(() => ask(query), TYPING_MS);
  }

  async function ask(query, { fresh = false, wait = false } = {}) {
    const question = new AbortController();
    asking = question;
    try {
      const response = await fetch(FIND_URL, {
        method: "POST",
        signal: question.signal,
        headers: { "content-type": "application/json", "x-elastos-home-token": getHomeToken() },
        body: JSON.stringify({ text: query, max: MOST, fresh, wait }),
      });
      if (!response.ok) throw new Error(say.english("library.library_search_failed_status", { status: response.status }));
      const answer = await response.json();
      if (asking !== question) return;
      asking = null;
      const objects = (Array.isArray(answer.objects) ? answer.objects : []).map(foundObject)
        .filter((object) => object.uri && object.name);
      const reading = Number(answer.unread) > 0;
      set({ query, objects, reading });
      // Home still reads some texts. They may have the words too.
      if (reading) ask(query, { wait: true });
    } catch (error) {
      if (asking !== question || error?.name === "AbortError") return;
      asking = null;
      set({ query, failed: true });
    }
  }

  /** Everything Library knows about an item that Search found. */
  async function whole(object) {
    if (!object?.found) return object;
    const { object: known } = await providerApi("stat", { uri: object.uri });
    if (!known) throw new Error(say.english("library.this_item_is_not_there_any_more"));
    const { objects } = state.found;
    const at = objects.findIndex((item) => item.uri === object.uri);
    if (at >= 0) objects[at] = known;
    state.foundByUri.set(object.uri, known);
    state.foundVersion += 1;
    return known;
  }

  /** What acts on the chosen items gets them whole: Search's hints name no
   * revision and nothing that a person may do with them. */
  function wholeFirst(chosen, act) {
    return async (...args) => {
      await Promise.all(chosen().map(whole));
      return act(...args);
    };
  }

  return { look, stop, whole, wholeFirst };
}
