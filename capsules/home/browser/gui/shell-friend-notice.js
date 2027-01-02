/* A friend's message as a notice on the desktop, and the quiet hours in which
   there is none. Pure: shell-surface.js shows what this finds. */

/* The quiet hours go from one minute of the day to another, in the clock of
   this page. The end can lie on the next day; at the end it is quiet no more. */
export function quietNow(hours, now = new Date()) {
  const inDay = (minute) => Number.isInteger(minute) && minute >= 0 && minute < 1440;
  if (!inDay(hours?.from) || !inDay(hours?.to) || hours.from === hours.to) return false;
  const minute = now.getHours() * 60 + now.getMinutes();
  return hours.from < hours.to
    ? minute >= hours.from && minute < hours.to
    : minute >= hours.from || minute < hours.to;
}

/* The chat that a notice opens, or "". */
export function friendChatOf(entry) {
  const action = entry?.action_ref;
  const prefix = "chat-open-direct:";
  return action?.app === "chat-room" && String(action.action_id || "").startsWith(prefix)
    ? action.action_id.slice(prefix.length) : "";
}
