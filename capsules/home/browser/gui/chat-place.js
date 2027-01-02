// Runtime takes a start value before named fields. Only the conversation and
// the run belong to a restored window. Search words belong to this opening.
export function chatPlace(query) {
  const place = query.run ? { run: query.run } : {};
  let start = query;
  if (query.start !== undefined) {
    try { start = JSON.parse(query.start); }
    catch { return place; }
  }
  const id = start?.conversation_id;
  if (typeof id === "string" && /^[A-Za-z0-9:._-]{1,512}$/.test(id.trim())) place.conversation_id = id.trim();
  return place;
}

// A screen update can contain just the focus, without the unchanged rows.
export function chatTalks() {
  const talks = new Map();
  return windows => {
    for (const id of talks.keys()) if (!windows.some(item => item.id === id)) talks.delete(id);
    for (const { id, order, elements } of windows) {
      if (order && !order.includes("chats")) talks.delete(id);
      const list = elements?.find(element => element.id === "chats")?.body.rows;
      if (list) talks.set(id, list.chosen?.[0]);
    }
    return talks;
  };
}

export function clearChatHandoff(first) {
  first?.chatWindow?.cancel();
}

/** The button in an older window of Chat that leads to the newest one with the
    same conversation. */
export const GO_TO_NEWER = "newer-go";

/** The person pressed that button in `from`, which shows `talk`. No launch
    follows: Chat names the window, and the first answer about this conversation
    is the one. It may show no conversation while a search hides the list. */
export function chatGoes(first, from, talk, raise) {
  clearChatHandoff(first);
  const choose = (number, shows) => {
    if (!Number.isSafeInteger(number) || number < 0 || (talk && shows !== talk)) return;
    choose.cancel();
    raise(number);
  };
  choose.cancel = () => { if (first.chatWindow === choose) first.chatWindow = null; };
  choose.from = from;
  first.chatWindow = choose;
}

// A launch returns null when the running app received the start. Chat alone
// names the window. A later request cancels focus, but a successful launch
// still supplies the restore point if the next launch fails.
export async function chatHandoff(first, query, { before, launch, save, multiple, raise, fallback, timers = globalThis }) {
  clearChatHandoff(first);
  const place = chatPlace(query);
  const talk = place.conversation_id;
  let listening = false, accepted = false, chosen, timer;
  const choose = (number, shows) => {
    if (!listening || shows !== talk || !Number.isSafeInteger(number) || number < 0) return;
    chosen = number;
    if (accepted && first.chatWindow === choose) chooseNow();
  };
  choose.cancel = () => {
    if (timer != null) timers.clearTimeout(timer);
    if (first.chatWindow === choose) first.chatWindow = null;
  };
  first.chatWindow = choose;
  try {
    if (before) await before;
    listening = talk && multiple();
    const fresh = await launch();
    if (fresh !== null) return fresh;
    if (talk) save(place);
    if (first.chatWindow !== choose) return null;
    accepted = true;
    if (!listening || chosen !== undefined) chooseNow();
    else {
      // One background poll and a reply. The timer can show the app but
      // cannot pick a conversation or discard a late answer.
      timer = timers.setTimeout(() => {
        if (first.chatWindow === choose) fallback?.();
      }, 2_000);
      timer?.unref?.();
    }
    return null;
  } finally {
    if (!accepted) choose.cancel();
  }

  function chooseNow() {
    choose.cancel();
    raise(chosen ?? 0, talk);
  }
}
