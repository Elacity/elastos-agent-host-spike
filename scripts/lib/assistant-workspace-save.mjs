/** The document that Home keeps after a save of Assistant's workspace, as `whole` in
 * gateway_assistant_workspace_v2.rs makes it: `kept` names the fields that stay as `saved` has them, and
 * [first, last] stands for the saved chats from one id to the other. */
export function savedDocument({ kept, document }, saved) {
  if (!kept) return document;
  const refuse = () => { throw new Error("this save names something that Home does not have"); };
  const whole = { ...document };
  for (const name of kept) {
    if (name in whole || !(name in saved)) refuse();
    whole[name] = saved[name];
  }
  const place = id => { const at = saved.sessions.findIndex(chat => chat.id === id); return at < 0 ? refuse() : at; };
  whole.sessions = document.sessions.flatMap(chat => {
    if (!Array.isArray(chat)) return [chat];
    const [first, last] = chat.map(place);
    return chat.length === 2 && first <= last ? saved.sessions.slice(first, last + 1) : refuse();
  });
  return new Set(whole.sessions.map(chat => chat.id)).size === whole.sessions.length ? whole : refuse();
}
