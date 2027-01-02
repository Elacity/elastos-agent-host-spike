// The owner's side of an agent's folder: the task that they write for it, and
// the documents that it wrote. The box stands beside the list of agents and is
// not drawn anew with it, so a half written task keeps its place.

import "./words.js";
import { agentReply, agentReplyStatus, LOOK_AGAIN_MS } from "./agent-screen.js";

const ROUTE = "/api/apps/system/agents/document";
// The name of the folder on the disk, in every language of the page.
export const FOLDER = say.english("system.documents");
const TASK = "task.txt";

const words = (value) => (typeof value === "string" ? value : "");
// Home lists no more names than this, so a longer list can leave out the task.
export const NAMES_AT_MOST = 100;
// Home's own word that there is no such file (gateway_agents.rs).
const NO_FILE = "agent_document_missing";

// Home refuses with a sentence, or with a code beside it.
function refused(error) {
  const reason = agentReply(error);
  try {
    const kept = JSON.parse(reason);
    return { code: words(kept?.code), reason: words(kept?.reason) };
  } catch {
    return { code: "", reason };
  }
}

export function bindAgentFiles(doc, box, request, repaint, say = globalThis.say) {
  const NO_ANSWER = say("system.the_home_did_not_answer");
  const why = (error) => say.again(refused(error).reason) || NO_ANSWER;
  const view = doc.defaultView;
  let timer, editor, ready;
  let disposed = false, paused = false;
  // The draft and the saved text it started from, by agent.
  const unsaved = new Map();
  // Closing the editor leaves its write in flight. Keep writes in order per agent.
  const saving = new Map();
  // What Home held before each write, and what that write sends.
  const written = new WeakMap();
  let selected = null;
  let open = "", list = () => {}, store = async () => true;

  function made(tag, className, text) {
    const node = doc.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  }

  function button(text, press, signal) {
    const node = made("button", "pc2-btn pc2-btn-secondary", text);
    node.type = "button";
    node.addEventListener("click", press, { signal });
    return node;
  }

  async function ask(id, path, { content, signal }) {
    const answer = await request(ROUTE, { signal, method: "POST", body: JSON.stringify({ agent_id: id, path, content }) });
    if (path === FOLDER ? !Array.isArray(answer?.files) : typeof answer?.content !== "string") throw new Error(NO_ANSWER);
    if (content !== undefined && answer.content !== content) throw new Error(NO_ANSWER);
    return answer;
  }

  function close() {
    view?.clearTimeout?.(timer);
    editor?.abort();
    ready = null;
    open = "";
    selected = null;
    list = () => {};
    store = async () => true;
    box.hidden = true;
    box.replaceChildren();
  }

  // The result in the row and the document beside the task can be the same file.
  async function read(id, name, reader, updateRow) {
    const mine = { id, name, reader };
    if (reader) selected = mine;
    let shown;
    try {
      const { content } = await ask(id, `${FOLDER}/${name}`, { signal: updateRow ? undefined : editor.signal });
      shown = made("pre", "agent-screen-text", content || say("system.this_document_is_empty"));
    } catch (error) {
      shown = made("p", "pc2-card-sublabel", say("system.it_could_not_be_opened_why", { why: why(error) }));
    }
    if (disposed) return;
    if (selected === mine) reader.replaceChildren(made("p", "pc2-card-label", name), shown);
    updateRow?.(shown.textContent);
  }

  async function show(agent) {
    editor = new AbortController();
    const { signal } = editor;
    const id = agent.agent_id;
    const earlierSave = saving.get(id);
    const savedMessage = () => say("system.saved_start_the_agent_or_press_the_button_on");
    const label = made("label", "pc2-card-label", say("system.task_for_words", { words: words(agent.display_name).trim() || say("system.this_agent") }));
    const task = made("textarea", "pc2-input");
    task.id = "agent-task";
    task.rows = 4;
    task.disabled = true;
    label.htmlFor = task.id;
    const status = made("p", "pc2-card-sublabel", say("system.looking"));
    status.role = "status";
    const save = button(say("system.save_task"), () => store(), signal);
    const previous = made("div");
    let confirmed, savedHere = false;
    function showConfirmed() {
      if (confirmed !== undefined) previous.replaceChildren(
        made("p", "pc2-card-sublabel", say("system.saved")),
        made("pre", "agent-file-text", confirmed || say("system.this_document_is_empty")),
      );
    }
    save.disabled = true;
    const documents = made("div", "agent-screen");
    const reader = made("div", "agent-screen");
    open = id;
    box.replaceChildren(label, task, save, status, previous, made("p", "pc2-card-label", say("system.documents")), documents, reader);
    box.hidden = false;
    box.scrollIntoView?.({ block: "nearest" });

    const changedElsewhere = () => {
      const draft = unsaved.get(id);
      return draft && draft.base !== confirmed && draft.text !== confirmed;
    };
    store = async (automatic = false) => {
      if (save.disabled) return false;
      // Another window can have saved since this one was opened.
      if (automatic) {
        let now;
        try {
          now = (await ask(id, `${FOLDER}/${TASK}`, { signal })).content;
        } catch (error) {
          if (refused(error).code !== NO_FILE) {
            if (!signal.aborted) status.textContent = say("system.not_saved_yet");
            return false;
          }
        }
        if (signal.aborted || save.disabled) return false;
        confirmed = now;
      }
      // Only Save task can replace a different version seen on reopening.
      if (automatic && changedElsewhere()) {
        showConfirmed();
        return false;
      }
      const text = task.value;
      let kept = false;
      // An agent that starts without a task has nothing to do.
      if (!text.trim()) {
        showConfirmed();
        status.textContent = say("system.write_what_this_agent_should_do");
        return kept;
      }
      save.disabled = true;
      status.textContent = say("system.saving");
      const write = () => ask(id, `${FOLDER}/${TASK}`, { content: text });
      const before = saving.get(id);
      const pending = before ? before.then(write, write) : write();
      saving.set(id, pending);
      const texts = { before: before ? written.get(before).text : confirmed, text };
      written.set(pending, texts);
      // When the save before this one failed, nobody knows what Home held.
      before?.catch(() => { texts.before = undefined; });
      try {
        await pending;
        const draft = unsaved.get(id);
        if (saving.get(id) === pending && draft?.text === text) unsaved.delete(id);
        else if (draft) draft.base = text;
        kept = !unsaved.has(id);
        if (signal.aborted) return !disposed && kept;
        confirmed = text;
        savedHere = true;
        previous.replaceChildren();
        status.textContent = kept ? savedMessage() : say("system.not_saved_yet");
      } catch (error) {
        if (signal.aborted) return false;
        showConfirmed();
        // Without a refusal nobody knows whether Home stored it.
        const code = agentReplyStatus(error);
        status.textContent = code >= 400 && code < 500
          ? say("system.not_saved_why", { why: why(error) }) : say("system.home_did_not_confirm_that_this_is_saved");
      } finally {
        if (saving.get(id) === pending) saving.delete(id);
      }
      save.disabled = false;
      if (kept) repaint();
      return kept;
    };

    // The newest answer counts. Gives the names, or null when Home gave none.
    // Home writes a document after a yes that is given elsewhere, so an open
    // box asks for the names again and again. The same names stay as they are,
    // and the keyboard keeps its place on them.
    let turn = 0, drawn = "";
    async function names() {
      view?.clearTimeout?.(timer);
      const mine = ++turn;
      let files = null, none = say("system.this_agent_has_written_no_document_yet");
      try {
        files = (await ask(id, FOLDER, { signal })).files;
      } catch (error) {
        none = why(error);
      }
      if (paused || mine !== turn || list !== names) return files;
      const written = (files || []).map(words).filter((name) => name && name !== TASK);
      const found = JSON.stringify([none, written]);
      if (found !== drawn) {
        documents.replaceChildren(...(written.length
          ? written.map((name) => button(say("system.open_name", { name }), () => read(id, name, reader), signal))
          : [made("p", "pc2-card-sublabel", none)]));
      }
      drawn = found;
      timer = view?.setTimeout?.(() => { if (mine === turn && list === names) names(); }, LOOK_AGAIN_MS);
      return files;
    }

    list = names;
    const files = await names();
    if (signal.aborted) return;
    status.textContent = files ? "" : say("system.the_task_could_not_be_read_close_this_and");
    if (!files) return;
    if (files.includes(TASK) || files.length >= NAMES_AT_MOST) {
      try {
        confirmed = (await ask(id, `${FOLDER}/${TASK}`, { signal })).content;
        task.value = confirmed;
      } catch (error) {
        const { code, reason } = refused(error);
        if (code !== NO_FILE && !reason && !unsaved.has(id)) {
          status.textContent = say("system.the_task_could_not_be_read_close_this_and");
          return;
        }
        if (code !== NO_FILE && reason) status.textContent = say("system.the_task_that_is_there_could_not_be_opened", { why: why(error) });
      }
    }
    if (signal.aborted) return;
    if (unsaved.has(id)) {
      task.value = unsaved.get(id).text;
      if (changedElsewhere()) showConfirmed();
      status.textContent = say("system.not_saved_yet");
    }
    // The read can still have the old text when a save from the last editor
    // finishes. Keep any newer edits in the field. When the read shows a text
    // that neither side of that save knows, another window wrote, and only a
    // read after the save tells which text Home holds now.
    if (earlierSave) earlierSave.then(async ({ content }) => {
      if (signal.aborted) return;
      let now = content;
      if (confirmed !== content && confirmed !== written.get(earlierSave).before) {
        const free = !save.disabled;
        if (free) save.disabled = true;
        try {
          now = (await ask(id, `${FOLDER}/${TASK}`, { signal })).content;
        } catch {
          if (signal.aborted || !free) return;
          task.disabled = true;
          status.textContent = say("system.the_task_could_not_be_read_close_this_and");
          return;
        }
        // A save of this editor is newer than that read, also with the same text.
        if (signal.aborted || savedHere) return;
        if (free) save.disabled = false;
      }
      confirmed = now;
      if (unsaved.has(id) || saving.has(id)) {
        if (previous.children.length || changedElsewhere()) showConfirmed();
        return;
      }
      // Without a draft there is nothing to compare.
      previous.replaceChildren();
      task.value = now;
      status.textContent = now === content ? savedMessage() : "";
    }, () => {});
    task.addEventListener("input", () => {
      const draft = unsaved.get(id);
      unsaved.set(id, { text: task.value, base: draft ? draft.base : confirmed });
      status.textContent = say("system.not_saved_yet");
    }, { signal });
    task.disabled = false;
    save.disabled = false;
    return task;
  }

  const saved = (id) => !unsaved.has(id);
  return {
    saved,
    close,
    dirty: () => unsaved.size > 0,
    dispose() {
      disposed = true;
      close();
      unsaved.clear();
    },
    closedDraft: (id) => open !== id && !saved(id),
    reload(id, name, updateRow) {
      const reader = selected?.id === id && selected.name === name ? selected.reader : null;
      if (reader || updateRow) read(id, name, reader, updateRow);
    },
    async openTask(agent) {
      if (open !== agent.agent_id) {
        close();
        ready = show(agent);
        repaint();
      }
      return ready;
    },
    button(agent, busy, signal) {
      const shown = open === agent.agent_id;
      const node = button(shown ? say("system.close_task_and_documents") : say("system.task_and_documents"), () => {
        close();
        if (!shown) ready = show(agent);
        repaint(shown ? agent.agent_id : "");
      }, signal);
      node.disabled = busy;
      return node;
    },
    // Only the editor of this agent can save its draft.
    async settle(id) {
      return saved(id) || (open === id && await store(true));
    },
    // The documents at once, when the box is open.
    look() {
      paused = false;
      return list();
    },
    pause() {
      paused = true;
      view?.clearTimeout?.(timer);
    },
    // Only a confirmed list or removal can retire a draft.
    keep(agents) {
      const ids = new Set(agents.map((agent) => agent.agent_id));
      if (open && !ids.has(open)) close();
      for (const id of unsaved.keys()) if (!ids.has(id)) unsaved.delete(id);
    },
  };
}
