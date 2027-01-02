// The addresses that two owners swap, for a connection module that needs them. One owner makes an address and gives it
// to one other person; that person puts it in. Home answers each change with the whole list.
import "./words.js";
const PATH = "/api/apps/system/connection/addresses";
const AGAIN = 4000;
export function bindConnectionAddresses(root, fetchJson, shellHeaders, copyText, { signal, words = elastosWords } = {}) {
  const document = root.ownerDocument || root;
  const OLD = words.say("system.home_could_not_look_just_now_so_this_list_may");
  const SAYS = {
    waiting: words.say("system.nobody_has_used_this_address_yet"),
    searching: words.say("system.not_reached_yet_home_goes_on_trying"),
    connected: words.say("system.connected"),
    away: words.say("system.not_reached_now_home_goes_on_trying"),
    taken: words.say("system.another_home_uses_this_address_already_ask"),
    ended: words.say("system.the_other_person_ended_this_line_ask_for_a"),
  };
  const box = root.querySelector("#connection-addresses");
  const part = (name) => box.querySelector(`[data-addresses=${name}]`);
  const [list, old, port, status, made, madeFor, madeText] =
    ["list", "old", "port", "status", "made", "made-for", "made-text"].map(part);
  const name = box.querySelector("#connection-address-name");
  const text = box.querySelector("#connection-address-text");
  const outside = box.querySelector("#connection-address-outside");
  const buttons = ["make", "add", "copy"].map(part);
  // Only the newest answer is shown: a list that was asked for before a change does not have it.
  let newest = 0;
  let changing = false;
  let shown = "";
  let madeId = "";
  let sure = "";
  let typedOutside = false;
  let timer = 0;
  let aboutMade = false;
  let copy = 0;
  const actions = [];
  function clearActions() {
    for (const button of actions) button.onclick = null;
    actions.length = 0;
  }

  function line(words, className) {
    const node = document.createElement("div");
    node.className = className;
    node.textContent = words;
    return node;
  }

  function button(entry, words, act, label) {
    const node = document.createElement("button");
    actions.push(node);
    node.type = "button";
    node.className = "pc2-btn pc2-btn-secondary";
    node.dataset.line = `${act}:${entry.id}`;
    node.textContent = words;
    node.setAttribute("aria-label", `${label}: ${entry.name}`);
    return node;
  }

  function row(entry) {
    const node = document.createElement("div");
    node.className = "pc2-card-row";
    const labels = document.createElement("div");
    labels.append(line(entry.name, "pc2-card-label"), line(SAYS[entry.state], "pc2-card-sublabel"));
    const acts = document.createElement("div");
    acts.className = "system-inline-row";
    if (entry.state === "waiting") {
      const show = button(entry, words.say("system.show_address"), "show", words.say("system.show_address"));
      show.onclick = () => change({ show: { id: entry.id } }, "");
      acts.append(show);
    }
    // The first press asks. Nothing brings a removed line back but a new address.
    const really = sure === entry.id;
    const remove = button(entry, really ? words.say("system.yes_remove") : words.say("system.remove"), "remove", really ? words.say("system.yes_remove") : words.say("system.remove"));
    remove.onclick = () => {
      if (changing) return;
      if (sure === entry.id) return change({ remove: { id: entry.id } }, words.say("system.name_is_removed", { name: entry.name }));
      sure = entry.id;
      tell(words.say("system.remove_name_this_ends_the_line_for_both_of", { name: entry.name }));
      draw(JSON.parse(shown));
    };
    acts.append(remove);
    node.append(labels, acts);
    return node;
  }

  function tell(words, ofMade = false) {
    copy += 1;
    status.textContent = words;
    aboutMade = ofMade;
  }

  // The owner does something else, so nothing stays one press away from a removal.
  function notSure() {
    if (!sure) return;
    sure = "";
    tell("");
    draw(JSON.parse(shown));
  }

  function draw(lines) {
    const held = actions.includes(root.activeElement) && root.activeElement.dataset.line;
    clearActions();
    list.replaceChildren(...(lines.length ? lines.map(row) : [line(words.say("system.nobody_yet"), "pc2-card-sublabel")]));
    const same = held && [...list.querySelectorAll("button")].find((node) => node.dataset.line === held);
    if (held) (same || status).focus();
  }

  function show(answer) {
    old.hidden = true;
    port.textContent = String(answer.port);
    if (!typedOutside && root.activeElement !== outside) outside.value = answer.outside;
    const lines = JSON.stringify(answer.lines);
    if (sure && !answer.lines.some((entry) => entry.id === sure)) {
      sure = "";
      tell("");
    }
    if (lines !== shown) {
      shown = lines;
      draw(answer.lines);
    }
    // An address that somebody used opens nothing any more, so it leaves the screen.
    if (madeId && !answer.lines.some((entry) => entry.id === madeId && entry.state === "waiting")) hideMade();
  }

  function hideMade() {
    madeId = "";
    copy += 1;
    made.hidden = true;
    madeFor.textContent = "";
    madeText.value = "";
    if (aboutMade) tell("");
  }

  function showMade(entry, address) {
    madeId = entry.id;
    madeFor.textContent = entry.name;
    madeText.value = address;
    made.hidden = false;
  }

  async function change(question, done, { clear = [] } = {}) {
    if (signal?.aborted || changing) return;
    changing = true;
    const own = ++newest;
    notSure();
    for (const node of buttons) node.disabled = true;
    tell("");
    const typed = clear.map((field) => field.value);
    try {
      const answer = await fetchJson(PATH, {
        method: "POST", headers: shellHeaders({ "content-type": "application/json" }), body: JSON.stringify(question),
      });
      if (own !== newest) return;
      if (question.make?.outside === outside.value.trim()) typedOutside = false;
      show(answer);
      if (question.make || question.show) {
        const id = question.show?.id ?? answer.line_id;
        const entry = answer.lines.find((line) => line.id === id && line.state === "waiting");
        if (!entry || !answer.text) {
          hideMade();
          tell(words.say("system.home_did_not_answer_look_at_the_list_before"));
          return;
        }
        showMade(entry, answer.text);
      }
      // What was typed meanwhile belongs to the next one.
      clear.forEach((field, index) => { if (field.value === typed[index]) field.value = ""; });
      tell(done, Boolean(question.make));
    } catch (error) {
      if (own !== newest) return;
      let why = "";
      try { why = words.say.again(JSON.parse(error.detail).error || ""); } catch { /* no words of Home */ }
      tell(why || words.say("system.home_did_not_answer_look_at_the_list_before"));
      if (shown) draw(JSON.parse(shown));
    } finally {
      if (own === newest) {
        changing = false;
        for (const node of buttons) node.disabled = false;
      }
    }
  }

  part("make").onclick = () => {
    const who = name.value.trim();
    return change({ make: { name: who, outside: outside.value.trim() } }, words.say("system.give_this_address_to_who_alone", { who: who || words.say("system.one_person") }),
      { clear: [name] });
  };
  part("add").onclick = () => change({ add: { name: name.value.trim(), text: text.value } },
    words.say("system.the_address_is_saved_home_looks_for_the_other"), { clear: [name, text] });
  part("copy").onclick = async () => {
    const address = madeText.value;
    notSure();
    const own = ++copy;
    try {
      await copyText(address);
      if (own === copy && madeText.value === address) tell(words.say("system.the_address_is_copied"), true);
    } catch {
      if (own !== copy || madeText.value !== address) return;
      madeText.focus();
      madeText.select();
      tell(words.say("system.home_could_not_copy_it_the_address_is"), true);
    }
  };
  outside.oninput = () => { typedOutside = true; };
  const section = root.querySelector("#connection");
  section.addEventListener("input", notSure, { signal });
  section.addEventListener("change", notSure, { signal });

  async function look() {
    if (signal?.aborted || changing) return;
    const own = ++newest;
    try {
      const answer = await fetchJson(PATH, { headers: shellHeaders() });
      if (own === newest) show(answer);
    } catch {
      if (own !== newest) return;
      old.hidden = false;
      old.textContent = OLD;
    }
  }

  // Whether the module in use has addresses at all. While they are on the screen, the list follows what happens.
  function stop() {
    clearTimeout(timer);
    timer = 0;
    newest += 1;
    changing = false;
    sure = shown = "";
    clearActions();
    list.replaceChildren();
    old.hidden = true;
    old.textContent = "";
    hideMade();
    tell("");
    box.hidden = true;
    for (const node of buttons) node.disabled = false;
  }
  signal?.addEventListener("abort", () => {
    stop();
    for (const node of buttons) node.onclick = null;
    outside.oninput = null;
    name.value = text.value = outside.value = "";
  }, { once: true });

  function display(has) {
    if (signal?.aborted) return;
    if (!has) return stop();
    clearTimeout(timer);
    box.hidden = false;
    const follow = () => {
      const own = timer = setTimeout(async () => {
        if (!document.hidden && box.isConnected && box.offsetParent !== null) await look();
        // Whoever asked for the list anew meanwhile has a timer already.
        if (!signal?.aborted && own === timer) follow();
      }, AGAIN);
    };
    follow();
    return look();
  }
  display.cancel = notSure;
  return display;
}
