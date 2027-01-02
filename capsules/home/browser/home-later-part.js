// A sheet of Home that most days nobody asks for. Its file comes with the first
// question, and until then this stands in its place. `make` gives the sheet.
//
// A question belongs to an app. When the app closes, or Home locks or changes the
// person while the file is on the way, the question ends with it.
export function createLaterPart(make) {
  let part = null;
  let coming = null;
  let waits = null;
  return {
    get shown() { return Boolean(part?.shown); },
    ask(owner, run) {
      if (part) return void run(part, owner);
      const mine = waits = { owner };
      coming ??= make();
      coming.then((made) => {
        part = made;
        if (waits !== mine) return;
        waits = null;
        run(part, mine.owner);
      }).catch((error) => {
        coming = null;
        if (waits === mine) waits = null;
        console.error("home could not open its sheet", error);
      });
    },
    retire(owner) {
      if (waits?.owner === owner) waits = null;
      part?.retire(owner);
    },
    transfer(before, after) {
      if (waits?.owner === before) waits.owner = after;
      part?.transfer(before, after);
    },
    close() {
      waits = null;
      part?.close();
    },
  };
}

/** A style sheet beside a part that comes later. Without it the part is still there. */
export function styleSheet(address) {
  return new Promise((done) => {
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = new URL(address, import.meta.url).href;
    link.onload = link.onerror = () => done();
    document.head.append(link);
  });
}

// A browser keeps a failed look at a file until the page loads again: the next
// press would ask nobody, and what it needs would never come. So each next look
// has an address of its own. `look` gets what stands behind `?v=...`, or behind
// a name alone.
export function lateFile(look) {
  let tries = 0;
  return async () => {
    const now = tries;
    try { return await look(now ? `&try=${now}` : "", now ? `?try=${now}` : ""); }
    catch (error) {
      tries = Math.max(tries, now + 1);
      throw error;
    }
  };
}
