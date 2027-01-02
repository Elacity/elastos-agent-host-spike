// What a running agent shows its owner. The agent writes the words and names
// its buttons; Home checks both and passes them on. This page draws them as
// plain text, so nothing that an agent writes can act on the page.
import "./words.js";
const ROUTE = "/api/apps/system/agents/screen";
export const LOOK_AGAIN_MS = 2000;

const words = (value) => (typeof value === "string" ? value : "");
const spanText = (spans) => (Array.isArray(spans) ? spans.map((span) => words(span?.text)).join("") : "");

// How System writes down an HTTP reply that failed.
const REPLY = /^request failed: (\d{3})(?:\s+([\s\S]+))?$/;

// Only an HTTP reply carries Home's reason. A lost connection has none.
export function agentReply(error) {
  return words(error?.message).trim().match(REPLY)?.[2]?.trim() || "";
}

// The number of that reply, or 0 for a lost connection.
export function agentReplyStatus(error) {
  return Number(words(error?.message).trim().match(REPLY)?.[1] || 0);
}

function node(doc, tag, className, text) {
  const made = doc.createElement(tag);
  if (className) made.className = className;
  if (text) made.textContent = text;
  return made;
}

// One block of the screen, or null for a kind that says nothing in words.
function draw(doc, block, press, signal) {
  switch (block?.kind) {
    case "status_badge":
      return node(doc, "p", "agent-screen-state", [words(block.label), words(block.state)].filter(Boolean).join(": "));
    case "heading":
      return node(doc, "p", "pc2-card-label", spanText(block.spans));
    case "paragraph":
      return node(doc, "p", "agent-screen-text", spanText(block.spans));
    case "code":
      return node(doc, "pre", "agent-screen-text", words(block.text));
    case "button": {
      const button = node(doc, "button", "pc2-btn pc2-btn-secondary", spanText(block.spans));
      button.type = "button";
      button.disabled = block.disabled === true;
      button.addEventListener("click", () => press(words(block.action)), { signal });
      return button;
    }
    default:
      return null;
  }
}

// `repaint` draws the list of agents again, and with it what is open here.
export function bindAgentScreen(doc, request, repaint, { settle, closedDraft }, say = globalThis.say) {
  let open = "", screen = null, trouble = "", turn = 0;
  let blocked = false, timer, session;
  const view = doc.defaultView;

  const ask = (id, press) => request(ROUTE, {
    signal: session.signal,
    method: "POST",
    body: JSON.stringify(press ? { agent_id: id, press } : { agent_id: id }),
  });

  async function look(press) {
    view?.clearTimeout?.(timer);
    const id = open, mine = ++turn;
    let next = null, failed = "";
    try {
      next = await ask(id, press);
      if (typeof next?.running !== "boolean" || !Array.isArray(next.nodes)) throw new Error(say.english("system.the_home_did_not_answer"));
    } catch (error) {
      failed = agentReply(error) || say("system.the_home_did_not_answer");
    }
    // Closed, or asked again, while this answer was on its way.
    if (mine !== turn || id !== open) return;
    const same = !failed && !trouble && JSON.stringify(next) === JSON.stringify(screen);
    if (!failed) screen = next;
    trouble = failed;
    const again = press?.action === "again";
    if (!same || again) repaint({ stopped: !failed && !next.running ? id : "", again });
    timer = view?.setTimeout?.(() => {
      if (mine === turn && id === open) look();
    }, LOOK_AGAIN_MS);
  }

  function pause() {
    view?.clearTimeout?.(timer);
    session?.abort();
    turn += 1;
  }

  function resume() {
    if (!open || (session && !session.signal.aborted)) return;
    session = new AbortController();
    look();
  }

  function close() {
    pause();
    open = "";
    blocked = false;
    screen = null;
    trouble = "";
  }

  function button(id, busy, signal) {
    const shown = open === id;
    const made = node(doc, "button", "pc2-btn pc2-btn-secondary", shown ? say("system.close") : say("system.what_it_says"));
    made.type = "button";
    made.disabled = busy;
    made.addEventListener("click", () => {
      close();
      if (!shown) {
        open = id;
        resume();
      }
      repaint({ closed: shown ? id : "" });
    }, { signal });
    return made;
  }

  function rows(id, signal) {
    if (open !== id) return [];
    const box = node(doc, "div", "agent-screen");
    box.dataset.agentScreen = id;
    if (trouble) box.append(node(doc, "p", "pc2-card-sublabel", trouble));
    if (!closedDraft(id)) blocked = false;
    if (blocked) {
      const notice = node(doc, "p", "pc2-card-sublabel", say("system.open_task_and_documents_and_save_this_task_first"));
      notice.role = "status";
      box.append(notice);
    }
    if (screen) {
      const revision = screen.revision;
      const current = session;
      const press = async (action) => {
        if (action === "again") {
          const kept = await settle(id);
          if (open !== id || current.signal.aborted) return;
          blocked = !kept && closedDraft(id);
          if (!kept) { repaint(); return; }
        }
        if (open === id && screen?.revision === revision) look({ revision, action });
      };
      const drawn = screen.nodes.map((block) => draw(doc, block, press, signal)).filter(Boolean);
      const none = screen.running ? say("system.this_agent_has_not_said_anything_yet") : say("system.this_agent_is_not_running_start_it_and_it");
      box.append(...(drawn.length ? drawn : [node(doc, "p", "pc2-card-sublabel", none)]));
    }
    return [box];
  }

  return {
    button, rows, close, pause, resume,
    keep(agents) {
      if (open && !agents.some((agent) => agent.agent_id === open)) close();
    },
  };
}
