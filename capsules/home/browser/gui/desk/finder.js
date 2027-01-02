// Files for the search of the desktop: Home's own list, names and texts. The
// view asks with a wish, and hears the answer with the words it is for.
import { foundOf } from "./facts.js";

const LIMIT_MS = 30_000;
// Letters that follow each other quickly become one question.
const TYPING_MS = 90;

export function createFinder({ ask, tell, summary, named, timers = window }) {
  let asking = null;
  let typing = 0;
  let fresh = true;

  function stop() {
    timers.clearTimeout(typing);
    asking?.abort();
    asking = null;
  }

  async function look(text, wait) {
    const question = new AbortController();
    asking = question;
    const limit = timers.setTimeout(() => question.abort(), LIMIT_MS);
    const first = fresh;
    let found = null;
    try {
      const answer = await ask({ text, max: text ? 20 : 0, fresh: first, wait }, question.signal);
      if (first) fresh = false;
      found = foundOf(answer, text, summary(), named);
    } catch (error) {
      if (asking !== question) return;
      console.warn("home could not look for files", error);
      // That is not the same as nothing found.
      found = { text, files: [], total: 0, reading: false, failed: true };
    } finally {
      timers.clearTimeout(limit);
    }
    if (asking !== question) return;
    asking = null;
    if (!text) return;
    tell([{ found }]);
    // Texts that Home still reads may have the words too.
    if (found.reading) void look(text, true);
  }

  return {
    find(text) {
      stop();
      if (!text) {
        // Somebody is about to look for something: the folders are read now.
        fresh = true;
        void look("", false);
        return;
      }
      typing = timers.setTimeout(() => void look(text, false), TYPING_MS);
    },
    // The search is closed. Nobody waits for the answer any more.
    stop,
  };
}
