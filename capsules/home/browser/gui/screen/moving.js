// How many pictures move at the same time. Each one keeps a line to Home, and a
// browser has only about six of them for everything in Home's page. With three
// for the pictures there is always one for what the person does next.
export const MOST_MOVING = 3;

/** One for all windows of a page. `turn(on)` says to a picture that it may move
    now, or has to stand still. */
export function createMoving(most = MOST_MOVING) {
  const all = new Set();
  let clock = 0;
  function deal() {
    const first = [...all].filter((one) => one.rank > 0)
      .sort((a, b) => b.rank - a.rank || b.since - a.since).slice(0, most);
    // A line has to be free before the next one takes it.
    for (const one of all) {
      if (!one.on || first.includes(one)) continue;
      one.on = false;
      one.turn(false);
    }
    for (const one of first) {
      if (one.on) continue;
      one.on = true;
      one.turn(true);
    }
  }
  return {
    join(turn) {
      const own = { rank: 0, since: 0, on: false, turn };
      all.add(own);
      return {
        /** 0 wants none. Of the same rank, the one that came to it last. */
        rank(rank) {
          if (own.rank === rank || !all.has(own)) return;
          Object.assign(own, { rank, since: clock += 1 });
          deal();
        },
        on: () => own.on,
        leave() {
          if (!all.delete(own)) return;
          own.on = false;
          deal();
        },
      };
    },
  };
}
