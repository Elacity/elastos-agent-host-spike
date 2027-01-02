// The screen of an app, drawn by Home. Every element has a name for a person
// who hears the page, a role, a state and keys (docs/UI_V03.md). Text goes in
// as text; nothing of an app becomes markup, a style or a program.
import "../words.js";
import "../../yes-no-sheet.js?v=yes-no-sheet-1";
import { lateFile } from "../../home-later-part.js";
import { classifyFormFactor, isCoarsePointer } from "../shell-form-factor.js?v=home-20261101d";
import { createEditor } from "./editor.js";
import { icon } from "./icons.js";
import { dictation, inputTurns, libraryDivider, pastedFiles } from "./inputs.js";
import { createHand, createRows, createWait } from "./rows.js";
import { askToPaste } from "./sheet.js";
import { createSurface } from "./surface.js";
import {
  alongKey, bodyOf, bytesIn, command, cutToBytes, focusedBy, keeps, kindOf, make, numberWord, plainText, toneWord, writeSpans,
} from "./words.js";

// The form of a chat. Its number is the one of the conversation.
const WRITES = /^write(-\d+)?$/;

let serial = 0;

const inviteFile = lateFile((again) => import(`/apps/home/home-invite.js?v=home-invite-3${again}`));
const displayFile = lateFile((_, alone) => import(`./service-display.js${alone}`));
const serviceDisplay = () => displayFile().catch(async (cause) => {
  // Home may have come back between the import and the probe. Try a fresh
  // address before asking for a reload to clear a failed dependency.
  const available = await fetch(new URL("./service-display.js", import.meta.url), { signal: AbortSignal.timeout(5_000) })
    .then(({ ok }) => ok, () => false);
  if (!available) throw cause;
  return displayFile().catch((error) => {
    throw Object.assign(new Error("service-display", { cause: error }), { reload: true });
  });
});

/** `tools.over`, `tools.layers` and `tools.menus` belong to the window of `root`. */
export function createPainter(root, tools) {
  const { layers, menus } = tools;
  // What draws the moving picture of a service is large. It comes with Browser's
  // window, while the Engine starts, and not with everybody's desktop.
  const { bringDisplay = serviceDisplay } = tools;
  if (tools.app === "browser") void bringDisplay().catch(() => {});
  const nodes = new Map();
  const turns = inputTurns(nodes, formOf);
  let order = [];
  let taking = false;
  const hand = createHand();
  const wait = createWait(tools.tooLate);
  const divider = tools.app === "library" ? libraryDivider() : null;
  const isChat = tools.app === "chat-room";
  // On a phone Home reads and sends an invite of People. Without that the button copies.
  const phoneInvites = tools.app === "people" && isCoarsePointer();
  let invites;
  const bringInvites = () => invites ??= inviteFile().catch((error) => {
    invites = null;
    console.warn("People cannot scan here", error);
  });
  // Only unanswered words, local to this window. Chat reuses "text" across talks.
  const drafts = new Map();

  // -- what every element uses ---------------------------------------------

  const did = (what, seen, repeat) => {
    // A switch can reuse the very same field. End capture at the press,
    // before the next conversation or its draft arrives.
    if (what.pressed || what.row_opened || what.row_pressed || what.left || what.rows_chosen) {
      nodes.get("question")?.endDictation?.();
    }
    const at = seen ?? tools.drawn();
    const says = () => turns.sent(what, tools.did(what, at, repeat));
    // A button is about the row pressed before it, also while that one waits for its list.
    return what.pressed && wait.follow(says) ? Promise.resolve({}) : says();
  };

  function badge({ label, tone }) {
    const node = make("span", `s-badge s-tone-${tone}`);
    node.textContent = label;
    if (tone !== "neutral" && tone !== "accent") {
      const said = make("span", "s-said");
      said.textContent = toneWord(tone);
      node.append(said);
    }
    return node;
  }

  const element = (id) => nodes.get(id)?.element;

  function menuItems(id) {
    const menu = element(id);
    if (!menu || kindOf(menu) !== "menu") return [];
    return bodyOf(menu).items.map((item) => ({
      ...item, below: item.menu ? menuItems(item.menu) : undefined,
    }));
  }

  function pressItem(item, press) {
    if (typeof item.copies === "string") tools.copy(item.copies);
    press();
  }

  // Chat gives each conversation its own file button. Keep that target while
  // the menu is open and check it again before handing a file to Home.
  function attachment() {
    const message = element("text");
    const page = element("pages")?.body.tabs?.chosen;
    if (!isChat || (page && page !== "talk") || !WRITES.test(message?.parent) || !message.body.field?.enabled) return;
    return order.find((id) => /^attach-\d+$/.test(id) && element(id)?.body.file_button?.enabled);
  }

  function paste(event, target) {
    const files = pastedFiles(event);
    if (!files.length) return say("home-gui.paste_needs_file");
    event.preventDefault();
    if (attachment() !== target) return say("home-gui.paste_again");
    if (files.length > 1 && bodyOf(element(target)).pick === "one_file") return say("home-gui.paste_one");
    tools.bring(target, null, files);
  }

  /** What an element stands in, up to the window, and which rows are chosen. */
  function standing(id) {
    const parts = [...nodes.values()].flatMap((node) => node.picks?.() || []);
    for (let at = element(id); at; at = element(at.parent)) parts.push(at.id);
    return parts.join("\n");
  }

  // The open menu of a button, and what that button stood in.
  let opened = null;
  function showMenu(id, opener) {
    const menu = element(id);
    if (!menu) return;
    // The person reads the menu as it is now. What they choose belongs to that.
    const seen = tools.drawn();
    const button = opener.dataset.id;
    const own = { button, stood: standing(button) };
    const items = menuItems(id);
    const target = id === "more-menu" && attachment();
    const pasteItem = target && { id: "paste-file", label: say("home-gui.paste_file"), icon: "paste", enabled: true };
    if (target) items.push(pasteItem);
    menus.open({
      label: bodyOf(menu).label, items, opener, phone: tools.width() === "compact",
      chosen: (item) => {
        if (item === pasteItem) askToPaste(layers, (event) => paste(event, target));
        else pressItem(item, () => did({ pressed: item.id }, seen));
      },
      closed: () => { if (opened === own) opened = null; },
    });
    opened = own;
  }

  const accepts = (drops, bit) => (drops & bit) !== 0;

  /** Makes a place for drops of rows and files, with a mouse and with keys. */
  function dropZone(node, drops, id, rowOf = () => null) {
    let over = 0;
    const kind = (event) => [...(event.dataTransfer?.types || [])].includes("Files") ? 2 : hand.list ? 1 : 0;
    const fits = (event) => accepts(drops(), kind(event));
    node.addEventListener("dragenter", (event) => {
      if (!fits(event)) return;
      event.preventDefault();
      over += 1;
      node.classList.add("s-over");
    });
    node.addEventListener("dragover", (event) => {
      if (!fits(event)) return;
      event.preventDefault();
      event.stopPropagation();
      event.dataTransfer.dropEffect = kind(event) === 2 ? "copy" : "move";
    });
    node.addEventListener("dragleave", () => {
      over = Math.max(0, over - 1);
      if (over === 0) node.classList.remove("s-over");
    });
    node.addEventListener("drop", (event) => {
      over = 0;
      node.classList.remove("s-over");
      if (!fits(event)) return;
      event.preventDefault();
      event.stopPropagation();
      if (kind(event) === 2) tools.bring(id(), rowOf(event), [...event.dataTransfer.files]);
      else drop(id(), rowOf(event));
    });
  }

  /** Puts down what the person holds. */
  function drop(id, row) {
    const { list, keys } = hand;
    if (!list) return;
    hand.letGo();
    takes(false);
    did({ dropped_on: [id, row, { rows: [list, keys] }] });
  }

  /** While something is held, places that take it can be reached and say so. */
  function takes(on) {
    taking = on;
    root.classList.toggle("s-taking", on);
    for (const [id, node] of nodes) {
      const kind = kindOf(node.element);
      const target = kind === "group" && accepts(bodyOf(node.element).accepts, 1);
      if (!target) continue;
      if (on) node.root.tabIndex = 0;
      else node.root.removeAttribute("tabindex");
      node.root.dataset.drop = on ? id : "";
    }
  }

  // A drag that ended somewhere else, or whose row is gone, holds nothing more.
  root.addEventListener("pointerdown", () => { if (hand.list && !taking) hand.letGo(); }, true);
  root.addEventListener("dragend", () => {
    for (const node of root.querySelectorAll(".s-over")) node.classList.remove("s-over");
  });
  // A link of an app has one way out, and that is Home's own question. The
  // middle button and a drag would go round it.
  for (const kind of ["auxclick", "dragstart"]) {
    root.addEventListener(kind, (event) => { if (event.target.closest?.("a[href]")) event.preventDefault(); });
  }

  root.addEventListener("keydown", (event) => {
    if (taking && event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      hand.letGo();
      takes(false);
      tools.tell(say("home-gui.nothing_was_moved"));
    } else if (taking && (event.key === "Enter" || (command(event) && event.key.toLowerCase() === "v"))) {
      const place = focusedBy(root)?.dataset?.drop;
      if (place) {
        event.preventDefault();
        drop(place, null);
      }
    }
  }, true);
  root.addEventListener("click", (event) => {
    if (!taking) return;
    const place = event.target.closest?.("[data-drop]:not([data-drop=''])");
    if (place) {
      event.preventDefault();
      event.stopPropagation();
      drop(place.dataset.drop, null);
    }
  }, true);

  // What each place shows, or waits for. A picture that comes late for an older
  // wish changes nothing, also when both have the same name.
  const wishes = new WeakMap();
  function picture(node, source, alt, again = false) {
    const [kind, name] = Object.entries(source)[0];
    const before = wishes.get(node);
    if (before?.name === `${kind}:${name}` && !again) {
      if (before.alt !== alt) {
        before.alt = alt;
        before.image.alt = alt;
        before.words.setAttribute("aria-label", alt);
      }
      return;
    }
    const image = make("img", "", { alt, draggable: "false" });
    const words = make("span", "s-no-picture", { role: "img", "aria-label": alt });
    words.append(icon("picture"));
    const wish = { name: `${kind}:${name}`, source, alt, image, words, missing: false };
    wishes.set(node, wish);
    node.dataset.picture = "yes";
    node.classList.remove("s-whole");
    node.replaceChildren(words);
    if (!name) return;
    const here = () => wishes.get(node) === wish;
    tools.picture(kind, name).then((address) => {
      if (!here()) return undefined;
      image.src = address;
      return image.decode().then(() => {
        if (!here()) return;
        // A small square is an app's icon. A tile shows it whole.
        const { naturalWidth: wide, naturalHeight: high } = image;
        node.classList.toggle("s-whole", wide === high && wide <= 512);
        node.replaceChildren(image);
      });
    }).catch(() => { wish.missing = true; });
  }
  /** Draws the pictures once more that `which` names. */
  function picturesAgain(which) {
    for (const node of [root, tools.over].flatMap((part) => [...part.querySelectorAll("[data-picture]")])) {
      const wish = wishes.get(node);
      if (wish && which(wish)) picture(node, wish.source, wish.alt, true);
    }
  }

  const rowTools = {
    did, badge, menuItems, pressItem, accepts, dropZone, drop, takes, picture, hand, wait,
    openLink: tools.openLink, tell: tools.tell, width: tools.width,
    openMenu: (menu) => menus.open({ ...menu, phone: tools.width() === "compact" }),
    closeMenu: (focus) => menus.close(focus),
  };

  // -- labels, hints and problems ------------------------------------------

  function labelled(tag, attributes) {
    const node = make("div", "s-field");
    const input = make(tag, "s-input", { ...attributes, id: `s-in-${serial += 1}` });
    const label = make("label", "s-label", { for: input.id });
    const hint = make("p", "s-hint", { id: `${input.id}-hint` });
    const problem = make("p", "s-problem", { id: `${input.id}-problem`, role: "alert" });
    node.append(label, input, hint, problem);
    return {
      node, input, label,
      say(next) {
        label.textContent = next.label;
        hint.textContent = next.hint || "";
        hint.hidden = !next.hint;
        problem.textContent = next.problem || "";
        problem.hidden = !next.problem;
        const by = [next.hint && hint.id, next.problem && problem.id].filter(Boolean).join(" ");
        if (by) input.setAttribute("aria-describedby", by);
        else input.removeAttribute("aria-describedby");
        if (next.problem) input.setAttribute("aria-invalid", "true");
        else input.removeAttribute("aria-invalid");
        input.disabled = !next.enabled;
        input.required = Boolean(next.required);
      },
    };
  }

  /** The form an element stands in, if any. */
  function formOf(id) {
    let at = element(id)?.parent;
    while (at) {
      if (kindOf(element(at)) === "form") return at;
      at = element(at)?.parent;
    }
    return null;
  }

  function below(id) {
    const found = [];
    for (const other of order) {
      let at = element(other)?.parent;
      while (at && at !== id) at = element(at)?.parent;
      if (at === id) found.push(nodes.get(other));
    }
    return found;
  }

  function sendForm(id) {
    const form = element(id);
    if (!form || !bodyOf(form).enabled) return;
    const inside = below(id).filter((node) => node.value);
    for (const node of inside) node.settle?.();
    const missing = inside.find((node) => {
      const body = bodyOf(node.element);
      return body.required && String(node.value().text ?? "").trim() === "";
    });
    if (missing) {
      tools.tell(say("home-gui.label_is_empty", { label: bodyOf(missing.element).label }), "bad");
      missing.focus();
      return;
    }
    const values = inside.filter((node) => bodyOf(node.element).enabled)
      .map((node) => ({ id: node.element.id, value: node.value() }));
    // What the person wrote stays in the fields. They hear why it did not go.
    did({ form_sent: [id, values] }).catch((error) => {
      if (error.why === "conflict") tools.tell(error.message, "bad");
    });
  }

  // -- each kind of element -------------------------------------------------

  const KINDS = {
    group() {
      const node = make("div");
      const name = make("h2", "s-section-name");
      const box = make("div", "s-box");
      node.append(name, box);
      dropZone(node, () => bodyOf(element(node.dataset.id)).accepts, () => node.dataset.id);
      node.addEventListener("keydown", (event) => {
        if (node.getAttribute("role") !== "toolbar") return;
        const move = { ArrowRight: 1, ArrowLeft: -1, Home: "first", End: "last" }[alongKey(event.key)];
        if (!move || /^(input|textarea|select)$/i.test(event.target.tagName)) return;
        const usable = [...box.querySelectorAll("button:not(:disabled), input:not(:disabled)")];
        const at = usable.indexOf(focusedBy(node));
        const next = move === "first" ? 0 : move === "last" ? usable.length - 1 : at + move;
        usable.at(next % usable.length)?.focus();
        event.preventDefault();
      });
      return {
        root: node, holder: box,
        set(next, own) {
          const { arrangement, label } = next;
          node.dataset.id = own.id;
          node.className = `s-group s-${arrangement}`;
          node.classList.toggle("s-scrolls", next.scrolls);
          name.textContent = label;
          name.hidden = arrangement !== "section";
          const role = { section: "region", toolbar: "toolbar", bullets: "list", numbers: "list" }[arrangement]
            || (label ? "group" : null);
          const target = arrangement === "bullets" || arrangement === "numbers" ? box : node;
          for (const each of [node, box]) for (const what of ["role", "aria-label"]) each.removeAttribute(what);
          if (role) target.setAttribute("role", role);
          if (label) target.setAttribute("aria-label", label);
          if (next.scrolls) box.tabIndex = 0;
          else box.removeAttribute("tabindex");
        },
        child: (child) => {
          const list = ["bullets", "numbers"].includes(bodyOf(element(node.dataset.id)).arrangement);
          if (list && !child.getAttribute("role")) {
            child.setAttribute("role", "listitem");
            child.dataset.item = "yes";
          } else if (!list && child.dataset.item) {
            child.removeAttribute("role");
            delete child.dataset.item;
          }
        },
      };
    },

    split(_, own) {
      const node = make("div", "s-split");
      const back = make("button", "s-button s-back", { type: "button" });
      const box = make("div", "s-split-box");
      node.append(back, box);
      if (own.id === "split") divider?.(node);
      let given = false;
      let showing;
      function turn(main) {
        // On a phone the panes share a scroll position, even when their titles stay the same.
        if (showing !== undefined && showing !== main && tools.width() === "compact") root.scrollTop = 0;
        showing = main;
        node.classList.toggle("s-main-shown", main);
        back.hidden = !main;
      }
      // Show the first half at once. A step that Home refuses is none.
      const leave = () => {
        turn(false);
        box.firstElementChild?.querySelector("[tabindex='0'], button:enabled")?.focus({ preventScroll: true });
        did({ left: node.dataset.id }).catch(() => turn(given));
      };
      back.addEventListener("click", leave);
      node.addEventListener("keydown", (event) => {
        if (event.key === "Escape" && !event.defaultPrevented && !back.hidden && tools.width() === "compact") {
          event.preventDefault();
          leave();
        }
      });
      return {
        root: node, holder: box,
        set(next, own, wordsOnly) {
          node.dataset.id = own.id;
          if (!wordsOnly) {
            given = next.main_shown;
            turn(given);
          }
          back.replaceChildren(icon("back"), next.side_label);
          // Another thing in the main half begins at its top.
          if (!wordsOnly && this.names && this.names[1] !== next.main_label) root.scrollTo(0, 0);
          this.names = [next.side_label, next.main_label];
          this.placed?.();
        },
        placed() {
          [...box.children].forEach((pane, at) => {
            pane.setAttribute("role", "region");
            pane.setAttribute("aria-label", this.names[at] || "");
          });
        },
      };
    },

    form() {
      const node = make("form", "s-form", { novalidate: "" });
      const box = make("div", "s-box");
      const send = make("button", "s-button s-primary", { type: "submit" });
      node.append(box, send);
      // In a bar the button stands there while the person writes, so a press
      // may not take the field away from them first.
      send.addEventListener("mousedown", (event) => { if (node.closest(".s-toolbar")) event.preventDefault(); });
      node.addEventListener("submit", (event) => {
        event.preventDefault();
        sendForm(node.dataset.id);
      });
      node.addEventListener("keydown", (event) => {
        // The field can have sent the form with this same press.
        if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
        if (event.key === "Enter" && command(event)) {
          event.preventDefault();
          sendForm(node.dataset.id);
        }
      });
      return {
        root: node, holder: box,
        set(next, own) {
          node.dataset.id = own.id;
          node.setAttribute("aria-label", next.label);
          send.textContent = next.send_label;
          send.disabled = !next.enabled;
        },
        placed() {
          // A form with one field of many lines is what people know from chats.
          const fields = below(node.dataset.id).filter((it) => it.value);
          const only = fields.length === 1 && kindOf(fields[0].element) === "field"
            && bodyOf(fields[0].element).kind === "lines";
          node.classList.toggle("s-chat-form", only);
          if (fields.length === 1) fields[0].lines?.(only ? 1 : 3);
        },
      };
    },

    text(body) {
      const { role } = body;
      const level = role.heading;
      const tag = level ? `h${Math.min(6, level)}` : { paragraph: "p", code: "pre", quote: "blockquote", caption: "p" }[role];
      const node = make(tag, `s-text s-${level ? "heading" : role}`);
      if (role === "code") node.tabIndex = 0;
      return { root: node, set: (next) => writeSpans(node, next.spans, tools.openLink) };
    },

    image() {
      const node = make("div");
      return {
        root: node,
        set(next) {
          node.className = `s-image s-size-${next.size}`;
          picture(node, next.source, next.alt);
        },
      };
    },

    badge() {
      const node = make("span", "s-badge-box");
      return { root: node, set: (next) => node.replaceChildren(badge(next)) };
    },

    rule: () => ({ root: make("hr", "s-rule"), set() {} }),

    button() {
      const node = make("button", "s-button", { type: "button" });
      let now = null, invite = null;
      const press = () => {
        if (now.menu) showMenu(now.menu, node);
        else if (invite) {
          const sending = invite;
          void sending.send().then((gone) => {
            if (gone !== false || invite !== sending) return;
            invite = null;
            node.querySelector(".s-word").textContent = node.title = now.label;
          });
        }
        else pressItem(now, () => did({ pressed: node.dataset.id }));
      };
      node.addEventListener("click", press);
      node.addEventListener("keydown", (event) => {
        if (event.key === "ArrowDown" && now.menu) {
          event.preventDefault();
          press();
        }
      });
      return {
        root: node, focus: () => node.focus(),
        set(next, own) {
          now = next;
          node.dataset.id = own.id;
          node.className = `s-button s-${next.look}`;
          node.disabled = !next.enabled;
          // In a bar the icon of a quiet button says enough; its label is spoken.
          const label = make("span", "s-word");
          label.textContent = next.label;
          invite = null;
          if (phoneInvites && next.copies) void bringInvites().then((home) => {
            if (now !== next) return;
            invite = home?.sender(node, next.copies) ?? null;
            if (invite) label.textContent = node.title = invite.label;
          });
          node.classList.toggle("s-has-icon", Boolean(next.icon));
          if (next.icon) node.title = next.label;
          else node.removeAttribute("title");
          node.replaceChildren(...[
            next.icon && icon(next.icon), label, next.badge && badge(next.badge),
            next.menu && icon("down"),
          ].filter(Boolean));
          if (next.menu) {
            node.setAttribute("aria-haspopup", "menu");
            node.setAttribute("aria-expanded", "false");
          } else for (const what of ["aria-haspopup", "aria-expanded"]) node.removeAttribute(what);
        },
      };
    },

    toggle() {
      const chosen = keeps(did, (now) => {
        on = now;
        show();
      });
      const node = make("button", "s-toggle", { type: "button", role: "switch" });
      const words = make("span", "s-label");
      const knob = make("span", "s-knob", { "aria-hidden": "true" });
      node.append(words, knob);
      let on = false;
      const show = () => node.setAttribute("aria-checked", String(on));
      node.addEventListener("click", () => {
        on = !on;
        show();
        chosen.did({ toggled: [node.dataset.id, on] }, on);
      });
      return {
        root: node, focus: () => node.focus(), value: () => ({ on }),
        set(next, own, wordsOnly) {
          node.dataset.id = own.id;
          words.textContent = next.label;
          node.disabled = !next.enabled;
          if (!wordsOnly) chosen.has(next.on);
        },
      };
    },

    choice(body) {
      return body.look === "menu" ? choiceMenu() : choiceButtons();
    },

    field(body, spec) {
      const many = body.kind === "lines";
      const type = {
        line: "text", search: "search", number: "text", date: "date", email: "email", web_address: "url",
      }[body.kind];
      const own = labelled(many ? "textarea" : "input", many ? { rows: "3" } : {
        type, inputmode: body.kind === "number" ? "decimal" : undefined, autocomplete: "off",
      });
      const { node, input } = own;
      node.classList.add(`s-kind-${body.kind}`);
      let now = body;
      let app = null;
      let told = "";
      let heard = Promise.resolve(true);
      // An older report may come back while a later one is on its way.
      const earlier = [];
      // Told, and Home's answer did not come: nobody knows whether the app has it.
      let unsure = null;
      let retry = null;
      let conflict = false;
      let sent = 0;
      let timer = 0;
      // When a letter came last. Zero as soon as they are done: Enter, or the form is sent.
      let wroteAt = 0;
      // The screen on which the person began to write what Home has not heard.
      let begun = null;
      let inBar = false;
      let inChat = false;
      let talk = null;
      let pendingDraft = null;
      let messages = null;
      const id = () => node.dataset.id;
      // In a toolbar and in a chat the label stands in the field.
      const hintAt = () => { input.placeholder = inBar || inChat ? now.label : ""; };
      const report = () => {
        clearTimeout(timer);
        timer = 0;
        if (input.value === told || (conflict && input.value === unsure)) {
          begun = null;
          return;
        }
        const text = input.value;
        const repeat = retry !== null && text === unsure && begun === null;
        const seen = repeat ? retry : begun ?? tools.drawn();
        retry = null;
        begun = null;
        const previous = told ?? unsure;
        mic?.reported(previous);
        if (previous !== null && previous !== app) {
          earlier.push(previous);
          if (earlier.length > 64) earlier.shift();
        }
        told = text;
        const n = ++sent;
        const target = talk;
        const draft = drafts.get(target);
        pendingDraft = draft;
        heard = did({ typed: [id(), text] }, seen, repeat).then(() => {
          if (n === sent) pendingDraft = null;
          if (draft && drafts.get(target) === draft) drafts.delete(target);
          return true;
        }, (error) => {
          if (n === sent) {
            pendingDraft = null;
            told = null;
            unsure = text;
            // A conflicting draft stays local through blur, reconnect and
            // close. Only a new edit or an explicit submission replaces it.
            conflict = repeat && error?.why === "conflict" && input.value === text;
            // What Home took from this very page before is not somebody else's.
            retry = conflict ? null : Math.max(seen, nodes.get(id())?.accepted ?? 0);
          }
          // Home said no before the app heard it, so the words are here only.
          return false;
        });
      };
      const message = isChat && many && spec.id === "text" && WRITES.test(spec.parent);
      if (message) {
        input.addEventListener("paste", (event) => {
          const target = attachment();
          if (!target || event.defaultPrevented) return;
          const problem = paste(event, target);
          if (event.defaultPrevented && problem) tools.tell(problem, "bad");
        });
      }
      const mic = tools.app === "assistant" && many && spec.id === "question" && spec.parent === "composer"
        ? dictation(node, input, tools, report) : null;
      if (phoneInvites && spec.id === "add.id") void bringInvites().then((home) => home?.scansInto(node, input));
      const grow = () => {
        if (!many) return;
        input.style.height = "auto";
        input.style.height = `${Math.min(input.scrollHeight + 2, 240)}px`;
      };
      input.addEventListener("input", () => {
        wroteAt = Date.now();
        const fits = cutToBytes(input.value, now.max_bytes);
        if (fits !== input.value) {
          input.value = fits;
          tools.tell(say("home-gui.this_is_as_long_as_it_can_be"));
        }
        grow();
        if (talk) {
          if (input.value !== told) drafts.set(talk, { text: input.value, label: now.label });
          // Undoing a typo restores the same draft that the reply will settle.
          else if (pendingDraft) drafts.set(talk, pendingDraft);
          else if (drafts.get(talk)?.text !== told) drafts.delete(talk);
        }
        conflict = false;
        begun ??= tools.drawn();
        clearTimeout(timer);
        if (input.value === told) {
          timer = 0;
          begun = null;
          turns.resume();
          return;
        }
        if (now.tells === "while_typing") timer = setTimeout(report, 250);
      });
      input.addEventListener("change", report);
      input.addEventListener("blur", () => { report(); turns.resume(); });
      if (type === "url") {
        // The first press takes the whole address. A part that is marked stays marked.
        let first = false;
        input.addEventListener("pointerdown", () => { first = !input.matches(":focus"); });
        input.addEventListener("click", () => {
          if (first && input.selectionStart === input.selectionEnd) input.select();
          first = false;
        });
      }
      input.addEventListener("keydown", (event) => {
        // Some phone keyboards report 229 while confirming a composed character.
        if (event.isComposing || event.keyCode === 229) return;
        if (event.key === "Enter" && message) {
          // Return adds a line on a phone, even before Home sends the layout.
          if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return;
          const device = document.documentElement.dataset.elFormFactor
            || classifyFormFactor(window.screen.width, window.screen.height, isCoarsePointer());
          if (device === "phone") return;
          event.preventDefault();
          const form = node.closest("form");
          const send = form?.querySelector('button[type="submit"]');
          if (send && !send.disabled) form.requestSubmit(send);
          return;
        }
        if (event.key === "Enter") {
          const form = formOf(id());
          const chat = node.closest(".s-chat-form");
          if (many && (!chat || event.shiftKey)) return;
          event.preventDefault();
          conflict = false;
          report();
          wroteAt = 0;
          if (form) sendForm(form);
        } else if (event.key === "Escape" && now.kind === "search" && input.value) {
          event.preventDefault();
          event.stopPropagation();
          input.value = "";
          report();
        }
      });
      return {
        root: node, focus: () => input.focus(), value: () => ({ text: input.value }),
        dirty: () => told !== null && input.value !== told,
        writes: () => input.value !== told || Date.now() - wroteAt < 1000,
        endDictation: mic?.stop,
        conversation: message && ((field) => {
          const selected = element("chats")?.body.rows?.chosen?.[0];
          const list = order.find(id => /^messages-\d+$/.test(id)) || order.find(id => /^attach-\d+$/.test(id));
          // A phone can hide the selection without changing the message list.
          const key = selected ? `chat:${selected}` : list === messages ? talk : list;
          messages = list;
          if (key === talk) return;
          talk = key;
          pendingDraft = null;
          clearTimeout(timer);
          timer = 0;
          begun = unsure = retry = null;
          conflict = false;
          earlier.length = 0;
          sent += 1;
          heard = Promise.resolve(true);
          app = told = field.value;
          input.value = drafts.get(key)?.text ?? app;
          if (input.value === app) drafts.delete(key);
          grow();
        }),
        gone() { clearTimeout(timer); mic?.stop(); },
        seen() {
          mic?.check();
          if (timer && tools.seen().visible === false) report();
        },
        settle() { mic?.stop(); conflict = false; report(); wroteAt = 0; earlier.length = 0; },
        /** Whether Home has what stands here, also when more was said meanwhile. */
        async settled() {
          report();
          for (let last = null; last !== heard;) {
            last = heard;
            if (!await last && last === heard) return false;
          }
          return input.value === told;
        },
        lines(count) {
          if (!many) return;
          inChat = count === 1;
          hintAt();
          if (input.rows === count) return;
          input.rows = count;
          grow();
        },
        set(next, element, wordsOnly, revision) {
          node.dataset.id = element.id;
          now = next;
          own.say(next);
          if (wordsOnly) return hintAt();
          mic?.check();
          const bar = element.parent && nodes.get(element.parent)?.element;
          inBar = Boolean(bar) && kindOf(bar) === "group" && bodyOf(bar).arrangement === "toolbar";
          hintAt();
          // Without a receipt (for example, after a lost reply), the draft
          // history still protects later words from delayed echoes.
          const ordered = this.accepted != null && revision >= this.accepted;
          if (!ordered && mic?.earlier(next.value, app)) {
            app = next.value;
            return;
          }
          // Chat joins drafts with a single newline (drafts::both). Assistant
          // uses a blank line and trims the first part. A lost tell of an empty
          // field still takes returned words, unless the old text, without
          // trailing space, is still in what the app shows.
          const arrived = (shown, text) => {
            if (text.trim() === "") {
              if (shown === "") return true;
              const prior = (app || "").trimEnd();
              if (prior === "") return shown !== app;
              return !shown.includes(prior);
            }
            if (message) return `\n${shown}\n`.includes(`\n${text}\n`);
            const trimmed = text.trimEnd();
            return shown === text
              || shown.startsWith(`${trimmed}\n\n`)
              || shown.endsWith(`\n\n${text}`)
              || shown.includes(`\n\n${trimmed}\n\n`);
          };
          if (told === null && next.value !== app && arrived(next.value, unsure)) {
            told = unsure;
            retry = null;
            conflict = false;
            heard = Promise.resolve(true);
          }
          if (next.value !== app || next.value !== told) {
            // What a person writes just now is theirs until they are done.
            const editing = input.value !== told || (!ordered && next.value !== told && earlier.includes(next.value));
            const theirs = editing && app !== null;
            app = next.value;
            if (!theirs) {
              if (talk) drafts.delete(talk);
              pendingDraft = null;
              sent += 1;
              earlier.length = 0;
              told = next.value;
              heard = Promise.resolve(true);
              if (input.value !== next.value) {
                mic?.stop();
                input.value = next.value;
              }
              grow();
            }
          }
        },
      };
    },

    editor() {
      const editor = createEditor({
        did, tell: tools.tell, wrote: tools.wrote,
      });
      return { ...editor, set: (next, own) => editor.set(own, next) };
    },

    slider() {
      const own = labelled("input", { type: "range" });
      const { node, input } = own;
      const shown = make("output", "s-slider-value", { for: input.id });
      node.classList.add("s-kind-slider");
      own.label.after(shown);
      let timer = 0;
      const report = () => {
        clearTimeout(timer);
        timer = 0;
        const value = Number(input.value);
        slid.did({ slid: [node.dataset.id, value] }, value);
      };
      const slid = keeps(did, (value) => {
        if (!timer) input.value = String(value);
        shown.textContent = numberWord(input.value);
      });
      input.addEventListener("input", () => {
        shown.textContent = numberWord(input.value);
        timer ||= setTimeout(report, 100);
      });
      input.addEventListener("change", report);
      return {
        root: node, focus: () => input.focus(), value: () => ({ number: Number(input.value) }),
        dirty: () => Boolean(timer),
        set(next, element, wordsOnly) {
          node.dataset.id = element.id;
          own.say(next);
          for (const [name, value] of [["min", next.least], ["max", next.most], ["step", next.step]]) input.setAttribute(name, value);
          if (wordsOnly) shown.textContent = numberWord(input.value);
          else slid.has(next.value);
        },
      };
    },

    tabs() {
      const node = make("div", "s-tabs");
      const bar = make("div", "s-tab-bar", { role: "tablist" });
      const box = make("div", "s-pages");
      node.append(bar, box);
      let chosen = "";
      const pages = () => order.filter((id) => element(id)?.parent === node.dataset.id);
      const given = keeps(did, (page) => {
        chosen = page;
        show(page);
      });
      function show(next, focus = false) {
        chosen = next;
        for (const tab of bar.children) {
          const on = tab.dataset.page === next;
          tab.setAttribute("aria-selected", String(on));
          tab.tabIndex = on ? 0 : -1;
          if (on && focus) tab.focus();
        }
        for (const id of pages()) nodes.get(id).root.hidden = id !== next;
      }
      const go = (next) => {
        if (next === chosen) return;
        show(next, true);
        given.did({ page_shown: [node.dataset.id, next] }, next);
      };
      bar.addEventListener("keydown", (event) => {
        const all = pages();
        const at = all.indexOf(chosen);
        const next = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: all.length - 1 }[alongKey(event.key)];
        if (next === undefined) return;
        event.preventDefault();
        go(all.at(next % all.length));
      });
      return {
        root: node, holder: box,
        set(next, own, wordsOnly) {
          node.dataset.id = own.id;
          bar.setAttribute("aria-label", next.label);
          if (!wordsOnly) given.has(next.chosen);
          this.placed();
        },
        placed() {
          const known = new Map([...bar.children].map((tab) => [tab.dataset.page, tab]));
          stand(bar, pages().map((id) => {
            const page = bodyOf(element(id));
            const tab = known.get(id) || make("button", "s-tab", { type: "button", role: "tab", "data-page": id, id: `s-tab-${serial += 1}` });
            tab.onclick = () => go(id);
            tab.replaceChildren(...[page.icon && icon(page.icon), page.label, page.badge && badge(page.badge)].filter(Boolean));
            const panel = nodes.get(id).root;
            panel.id ||= `s-page-${serial += 1}`;
            tab.setAttribute("aria-controls", panel.id);
            panel.setAttribute("aria-labelledby", tab.id);
            return tab;
          }));
          show(chosen);
        },
      };
    },

    page() {
      const node = make("div", "s-page", { role: "tabpanel" });
      return {
        root: node, holder: node,
        set(_next, own) {
          nodes.get(own.parent)?.placed?.();
        },
      };
    },

    // Shown only when a button or a row asks for it.
    menu: () => ({ root: make("template"), set() {} }),

    dialog() {
      const node = make("dialog", "s-dialog");
      const title = make("h2", "", { id: `s-title-${serial += 1}`, tabindex: "-1" });
      const box = make("div", "s-box");
      const note = make("p", "s-problem", { role: "alert" });
      const row = make("div", "s-home-actions");
      const [out, yes] = [0, 1].map(() => make("button", "s-button", { type: "button" }));
      row.append(out, yes);
      node.append(title, box, note, row);
      node.setAttribute("aria-labelledby", title.id);
      let presses = 0;
      let limit = null, turn;
      // Whoever writes on stays: what they read was about the words before.
      node.addEventListener("input", () => {
        note.textContent = "";
        if (limit) turn = limit = null;
      });
      // Home has all of an editor before the app hears this and reads it there.
      // Whoever leaves twice knows what is lost.
      const end = async (what, leaves) => {
        const texts = below(node.dataset.id).filter((it) => kindOf(it.element) === "editor");
        const press = presses += 1, own = turn = {};
        if (!texts.length) {
          if (leaves && press > 1) tools.letGo();
          return did(what);
        }
        const seen = tools.drawn();
        const knows = leaves && note.textContent;
        // One more press does not begin the wait anew.
        if (!leaves) limit = null;
        else limit ??= new Promise((done) => setTimeout(done, knows ? 1_000 : 8_000, [false]));
        const all = Promise.all(texts.map((it) => it.settled()));
        const there = await (limit ? Promise.race([limit, all]) : all);
        if (own !== turn || !node.isConnected) return;
        limit = null;
        if (knows || !there.includes(false)) {
          if (leaves && press > 1) tools.letGo();
          did(what, seen);
        } else if (leaves) note.textContent = say("home-gui.what_you_wrote_here_is_not_saved");
      };
      const leave = () => end({ left: node.dataset.id }, true);
      out.addEventListener("click", leave);
      yes.addEventListener("click", () => {
        for (const it of below(node.dataset.id)) it.settle?.();
        end({ confirmed: node.dataset.id });
      });
      node.addEventListener("cancel", (event) => {
        // The app takes it away; until then it stays, so nothing is lost.
        event.preventDefault();
        leave();
      });
      return {
        root: node, holder: box, over: true,
        set(next, own) {
          node.dataset.id = own.id;
          note.textContent = "";
          elastosSheet.fill(title, [{ name: next.title }]);
          out.textContent = elastosSheet.clean(next.cancel);
          yes.textContent = elastosSheet.clean(next.confirm);
          yes.hidden = !next.confirm;
          yes.className = `s-button ${next.danger ? "s-danger" : "s-primary"}`;
          yes.disabled = !next.enabled;
        },
        shown() {
          if (node.open) return;
          layers.open(node, {
            first: () => box.querySelector("input:not(:disabled), textarea:not(:disabled), button:not(:disabled, .s-danger), [tabindex='0']")
              || (yes.className.includes("s-danger") || yes.hidden ? out : yes),
            // A long sheet begins at its top, with its name.
            arrived(to) {
              const hidden = to.getBoundingClientRect().bottom > node.getBoundingClientRect().bottom;
              if (hidden) title.focus({ preventScroll: true });
            },
          });
        },
        // The keyboard goes back to where it was.
        gone: () => layers.close(node),
      };
    },

    rows() {
      const rows = createRows(rowTools);
      return {
        ...rows,
        set(next, own, wordsOnly) {
          rows.set(own, next, this.waiting, wordsOnly);
          this.waiting = null;
        },
      };
    },

    progress() {
      const node = make("div", "s-progress");
      const label = make("span", "s-label", { id: `s-bar-${serial += 1}` });
      const bar = make("progress", "s-bar", { "aria-labelledby": label.id });
      const stop = make("button", "s-button", { type: "button" });
      stop.textContent = say("home-gui.stop");
      stop.addEventListener("click", () => did({ left: node.dataset.id }));
      node.append(label, bar, stop);
      return {
        root: node,
        set(next, own) {
          node.dataset.id = own.id;
          label.textContent = next.label;
          stop.hidden = !next.cancel;
          stop.setAttribute("aria-label", say("home-gui.stop_label", { label: next.label }));
          if (next.of > 0) {
            bar.max = next.of;
            bar.value = Math.min(next.done, next.of);
          } else bar.removeAttribute("value");
        },
      };
    },

    status() {
      const node = make("p", "s-status");
      return {
        root: node,
        set(next) {
          node.className = `s-status s-tone-${next.tone}`;
          node.setAttribute("role", next.tone === "bad" ? "alert" : "status");
          if (node.textContent !== next.text) node.textContent = next.text;
          node.hidden = !next.text;
        },
      };
    },

    file_button() {
      const node = make("button", "s-button", { type: "button", "aria-description": say("home-gui.chooses_a_file") });
      let now = null;
      node.addEventListener("click", () => tools.choose(node.dataset.id, now));
      return {
        root: node, focus: () => node.focus(),
        set(next, own) {
          now = next;
          node.dataset.id = own.id;
          node.disabled = !next.enabled;
          const label = make("span", "s-word");
          label.textContent = next.label;
          node.classList.add("s-has-icon");
          node.title = next.label;
          node.replaceChildren(icon(next.icon || "upload"), label);
        },
      };
    },

    surface() {
      const place = make("div", "s-surface-place");
      let kind;
      let made = null;
      const app = () => {
        const surface = createSurface({ did, media: tools.media, leave: tools.leave, moving: tools.moving, seen: tools.seen });
        place.append(surface.root);
        return { ...surface, set: (next, own) => surface.set(own, next) };
      };
      // A picture that one of Home's services makes: the app only named it.
      const service = (shows, next, id) => {
        let { label } = next;
        let display = null;
        let over = false;
        let stage = null, note, again, reload = false;
        const sayState = () => {
          note.textContent = again ? say("home-gui.the_picture_did_not_come_back") : say("home-gui.connecting");
          if (again && reload) note.textContent += ` ${say("home-gui.reload_home_and_try_again")}`;
          if (again) again.textContent = say("home-gui.try_again");
        };
        const bring = () => {
          const held = stage?.contains(focusedBy(root));
          again = null;
          note = make("div", "service-display-note", { role: "status" });
          sayState();
          stage = make("div", "service-display", { tabindex: "-1" });
          stage.append(note);
          place.replaceChildren(stage);
          if (held) stage.focus();
          bringDisplay().then(({ attachServiceDisplay }) => {
            if (over) return;
            const waited = stage.contains(focusedBy(root));
            place.replaceChildren();
            display = attachServiceDisplay({
              host: place, label, ask: (message) => tools.service(shows, message),
              writeText: tools.write, onActive: (on) => did({ surface_active: [id, on] }).catch(() => {}),
            });
            if (waited) display.focus();
          }, (error) => {
            if (over) return;
            reload = error?.reload === true;
            again = make("button", "service-display-again", { type: "button" });
            sayState();
            again.addEventListener("click", bring);
            stage.append(again);
          });
        };
        bring();
        return {
          focus: () => (display || stage).focus(),
          set(now) {
            ({ label } = now);
            if (display) display.name(label);
            else sayState();
          },
          gone() {
            over = true;
            display?.detach();
          },
        };
      };
      place.addEventListener("keydown", (event) => {
        if (event.key !== "F6" || !kind) return;
        event.preventDefault();
        tools.leave(place, event.shiftKey);
      });
      return {
        root: place, focus: () => made?.focus(),
        set(next, own) {
          const shows = next.shows || "";
          if (!made || kind !== shows) {
            made?.gone();
            place.replaceChildren();
            kind = shows;
            place.classList.toggle("s-service", Boolean(shows));
            made = shows ? service(shows, next, own.id) : app();
          }
          made.set(next, own);
        },
        seen: () => made?.seen?.(),
        gone: () => made?.gone(),
      };
    },
  };

  function choiceMenu() {
    const own = labelled("button", { type: "button", role: "combobox", "aria-haspopup": "listbox", "aria-expanded": "false" });
    const { node, input } = own;
    input.classList.add("s-select");
    let now = null;
    let chosen = [];
    const label = () => now.options.filter((option) => chosen.includes(option.key)).map((option) => option.label).join(", ");
    const paint = () => {
      input.setAttribute("aria-label", `${now.label}: ${label() || say("home-gui.nothing_chosen")}`);
      input.replaceChildren(label() || say("home-gui.choose"), icon("down"));
    };
    const given = keeps(did, (keys) => {
      chosen = [...keys];
      paint();
    });
    function open() {
      const box = make("dialog", "s-options", { "aria-label": now.label });
      const search = make("input", "s-input", { type: "search", "aria-label": say("home-gui.search_in_label", { label: now.label }), placeholder: say("home-gui.search") });
      search.hidden = now.options.length < 12;
      const list = make("div", "s-options-list", { role: "listbox", tabindex: "0", "aria-label": now.label });
      if (now.many) list.setAttribute("aria-multiselectable", "true");
      box.append(search, list);
      if (now.many) {
        const done = make("button", "s-button s-primary", { type: "button" });
        done.textContent = say("home-gui.done");
        done.addEventListener("click", () => finish());
        box.append(done);
      }
      let active = Math.max(0, now.options.findIndex((option) => chosen.includes(option.key)));
      let shown = [];
      const show = () => {
        const wanted = search.value.trim().toLowerCase();
        shown = now.options.filter((option) => `${option.label} ${option.detail}`.toLowerCase().includes(wanted));
        active = Math.min(active, Math.max(0, shown.length - 1));
        list.replaceChildren(...shown.map((option, at) => {
          const row = make("div", "s-option", {
            role: "option", id: `s-option-${at}`, "aria-selected": String(chosen.includes(option.key)),
          });
          row.classList.toggle("s-active", at === active);
          const words = make("span", "s-row-words");
          const title = make("span", "s-title");
          title.textContent = option.label;
          words.append(title);
          if (option.detail) {
            const detail = make("span", "s-second");
            detail.textContent = option.detail;
            words.append(detail);
          }
          row.append(...[option.icon && icon(option.icon), words, chosen.includes(option.key) && icon("check")].filter(Boolean));
          row.addEventListener("click", () => pick(at));
          return row;
        }));
        list.setAttribute("aria-activedescendant", `s-option-${active}`);
        list.children[active]?.scrollIntoView({ block: "nearest" });
      };
      let picked = false;
      const pick = (at) => {
        const option = shown[at];
        if (!option) return;
        picked = true;
        active = at;
        if (!now.many) {
          chosen = [option.key];
          finish();
          return;
        }
        chosen = chosen.includes(option.key) ? chosen.filter((key) => key !== option.key) : [...chosen, option.key];
        show();
      };
      const before = chosen;
      const finish = (keep = true) => {
        if (!keep) chosen = before;
        layers.close(box);
        box.remove();
        input.setAttribute("aria-expanded", "false");
        paint();
        input.focus();
        const inOrder = now.options.map((option) => option.key).filter((key) => chosen.includes(key));
        const differs = keys => keys.length !== inOrder.length || keys.some((key, i) => key !== inOrder[i]);
        if (keep && picked && (differs(before) || differs(now.chosen))) {
          given.did({ chosen: [node.dataset.id, inOrder] }, inOrder);
        }
        turns.resume();
      };
      box.addEventListener("cancel", (event) => {
        event.preventDefault();
        finish(false);
      });
      search.addEventListener("input", () => {
        active = 0;
        show();
      });
      box.addEventListener("keydown", (event) => {
        const step = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 }[event.key];
        const letter = event.key.length === 1 && event.target === list && event.key !== " " && !command(event);
        if (step) active = Math.max(0, Math.min(shown.length - 1, active + step));
        else if (event.key === "Home" && event.target === list) active = 0;
        else if (event.key === "End" && event.target === list) active = shown.length - 1;
        else if (event.key === "Enter" || (event.key === " " && event.target === list)) {
          event.preventDefault();
          pick(active);
          return;
        } else if (letter) {
          const at = shown.findIndex((option) => option.label.toLowerCase().startsWith(event.key.toLowerCase()));
          if (at >= 0) active = at;
        } else return;
        event.preventDefault();
        show();
      });
      input.setAttribute("aria-expanded", "true");
      show();
      layers.open(box, { first: () => (search.hidden ? list : search), outside: () => finish(now.many) });
      list.children[active]?.scrollIntoView({ block: "nearest" });
    }
    input.addEventListener("click", open);
    input.addEventListener("keydown", (event) => {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        open();
      }
    });
    return {
      root: node, focus: () => input.focus(), value: () => ({ chosen }),
      dirty: () => input.getAttribute("aria-expanded") === "true",
      set(next, element, wordsOnly) {
        node.dataset.id = element.id;
        now = next;
        own.say(next);
        if (wordsOnly) paint();
        else given.has(next.chosen);
      },
    };
  }

  function choiceButtons() {
    const node = make("fieldset", "s-choice");
    const legend = make("legend", "s-label");
    const box = make("div", "s-choices");
    node.append(legend, box);
    const name = `s-choice-${serial += 1}`;
    const chosen = () => [...box.querySelectorAll("input")].filter((input) => input.checked).map((input) => input.value);
    const given = keeps(did, (keys) => {
      for (const input of box.querySelectorAll("input")) input.checked = keys.includes(input.value);
    });
    return {
      root: node, value: () => ({ chosen: chosen() }),
      focus: () => (box.querySelector("input:checked") || box.querySelector("input"))?.focus(),
      set(next, own, wordsOnly) {
        node.dataset.id = own.id;
        node.disabled = !next.enabled;
        legend.textContent = next.label;
        box.className = `s-choices s-look-${next.look}`;
        const has = focusedBy(box);
        const focused = box.contains(has) ? has.value : null;
        const selected = wordsOnly && chosen();
        box.replaceChildren(...next.options.map((option) => {
          const label = make("label", "s-check");
          const input = make("input", "", { type: next.many ? "checkbox" : "radio", name, value: option.key });
          if (wordsOnly) input.checked = selected.includes(option.key);
          input.addEventListener("change", () => given.did({ chosen: [node.dataset.id, chosen()] }, chosen()));
          const words = make("span", "s-row-words");
          words.append(...[option.icon && icon(option.icon), option.label].filter(Boolean));
          if (option.detail) {
            const detail = make("span", "s-second");
            detail.textContent = option.detail;
            words.append(detail);
          }
          label.append(input, words);
          return label;
        }));
        if (!wordsOnly) given.has(next.chosen);
        if (focused !== null) [...box.querySelectorAll("input")].find((input) => input.value === focused)?.focus();
      },
    };
  }

  // -- the tree ---------------------------------------------------------------

  const same = (old, next) => {
    if (kindOf(old) !== kindOf(next)) return false;
    const [a, b] = [bodyOf(old), bodyOf(next)];
    // Some details decide what the element is made of.
    return JSON.stringify(a.role) === JSON.stringify(b.role)
      && (kindOf(old) !== "field" || a.kind === b.kind)
      && (kindOf(old) !== "choice" || (a.look === "menu") === (b.look === "menu"));
  };

  function put(next) {
    let node = nodes.get(next.id);
    if (node && !same(node.element, next)) {
      forget(next.id);
      node = null;
    }
    if (!node) {
      node = KINDS[kindOf(next)](bodyOf(next), next);
      nodes.set(next.id, node);
      node.fresh = true;
    }
    node.element = next;
    node.root.dataset.id = next.id;
    node.root.dataset.shown_on = next.shown_on;
    return node;
  }

  function forget(id) {
    const node = nodes.get(id);
    if (!node) return;
    turns.forget(node);
    nodes.delete(id);
    node.gone?.();
    node.root.remove();
  }

  /** Puts these into `holder`, and moves only what moved: a field that moves
      would lose the person's place in it. */
  function stand(holder, children) {
    children.forEach((child, at) => {
      if (holder.children[at] !== child) holder.insertBefore(child, holder.children[at] || null);
    });
    while (holder.children.length > children.length) holder.lastElementChild.remove();
  }

  /** Puts each element where it belongs. */
  function place() {
    const wanted = new Map([[root, []]]);
    for (const id of order) {
      const node = nodes.get(id);
      if (!node) continue;
      if (node.over) continue;
      const parent = node.element.parent ? nodes.get(node.element.parent) : null;
      const holder = parent ? parent.holder : root;
      if (!wanted.has(holder)) wanted.set(holder, []);
      wanted.get(holder).push(node.root);
      if (parent?.child) parent.child(node.root);
    }
    for (const [holder, children] of wanted) stand(holder, children);
    for (const node of nodes.values()) if (node.holder && !wanted.has(node.holder)) node.holder.replaceChildren();
    for (const id of order) {
      const node = nodes.get(id);
      if (node?.over && !node.root.isConnected) tools.over.append(node.root);
    }
  }

  return {
    /** What Home said of this window since the page last asked. */
    apply(view, wordsOnly = false) {
      const focused = focusedBy(root);
      const mine = root.contains(focused) || tools.over.contains(focused);
      const changed = view.elements || [];
      // An editor can have the name of one that closed while nobody looked
      // here. Its whole dialog begins anew.
      for (const { id, begins = 0 } of view.texts || []) {
        const node = nodes.get(id);
        if (!node || (node.begins || 0) === begins) continue;
        const over = node.root.closest("dialog")?.dataset.id;
        const old = over ? [over, ...below(over).map((it) => it.element.id)] : [id];
        for (const next of changed) if (old.includes(next.id)) forget(next.id);
      }
      if (view.order) {
        const now = new Set(view.order);
        // Another folder, conversation or person takes the place of the one before. What
        // stands in both stays where it is: taken out for a moment, a button would lose
        // the keyboard, and nobody would hear a line that changes.
        for (const next of changed) {
          const holder = nodes.get(next.parent);
          if (nodes.has(next.id) || !holder || kindOf(holder.element) !== "split" || kindOf(next) !== "group") continue;
          const [before, pane] = [...nodes].find(([id, node]) =>
            !now.has(id) && node.element.parent === next.parent && same(node.element, next)) || [];
          if (!pane) continue;
          nodes.delete(before);
          nodes.set(next.id, pane);
          root.scrollTo(0, 0);
        }
        for (const id of [...nodes.keys()]) if (!now.has(id)) forget(id);
        order = view.order;
      }
      const made = changed.map((next) => [next, put(next)]);
      const needsPlacement = view.order || made.some(([, node]) => node.fresh);
      if (needsPlacement) {
        place();
        // What stands in another group now was taken out for a moment, and the browser
        // took the keyboard away from it.
        const lost = [document.body, null].includes(document.activeElement);
        if (lost && mine && focused?.isConnected) focused.focus({ preventScroll: true });
      }
      // A change of conversation can omit an unchanged field.
      const message = isChat && nodes.get("text");
      if (message?.conversation) message.conversation(bodyOf(message.element));
      const hold = turns.drawing(view.revision);
      for (const [next, node] of made) {
        const rows = view.rows?.[next.id];
        if (rows) node.waiting = rows.rows;
        node.set(bodyOf(next), next, wordsOnly || hold(node), view.revision);
        if (rows) delete view.rows[next.id];
        node.fresh = false;
      }
      if (needsPlacement) turns.resume();
      if (view.order || made.length > 0) {
        for (const id of order) nodes.get(id)?.placed?.();
        for (const id of order) nodes.get(id)?.shown?.();
      }
      for (const [id, came] of Object.entries(view.rows || {})) nodes.get(id)?.bring?.(came.version, came.rows);
      // An open menu is about what its button stands in and what is chosen. Another
      // folder or choice takes it away, also one from another device.
      if (opened && standing(opened.button) !== opened.stood) menus.close();
      for (const text of view.texts || []) {
        const node = nodes.get(text.id);
        if (node) node.begins = text.begins;
        node?.bring?.(text);
      }
      if (taking) takes(true);
      const next = view.focus && nodes.get(view.focus);
      // The app gives the keyboard away when a deed of before is done. Whoever writes
      // again by then keeps it: the rest of their words would go to a website.
      const writes = focused && [...nodes.values()].some((node) => node !== next && node.writes?.() && node.root.contains(focused));
      if (next?.focus && !writes) layers.give(next.root, () => next.focus());
      else if (focused && !focused.isConnected && mine && [document.body, null].includes(document.activeElement)) {
        // The element with the keyboard is gone: go on nearby, not at the top.
        layers.focus();
      }
    },
    /** The app changed these pictures of its own. */
    picturesChanged: (names) => picturesAgain((wish) => names.includes(wish.name.replace(/^own:/, "")) && wish.name.startsWith("own:")),
    /** Home is there again: what did not come is asked for once more. */
    picturesMissing: () => picturesAgain((wish) => wish.missing),
    retryRows() {
      for (const node of nodes.values()) node.retryRows?.();
    },
    /** The width of the window has another class now. */
    widthChanged() {
      menus.close(false);
      for (const id of order) nodes.get(id)?.placed?.();
    },
    /** The window came in front or went behind, was put away or is back. */
    seen() {
      for (const node of nodes.values()) node.seen?.();
    },
    /** Home has stopped the window or let it continue. */
    hold(on) {
      layers.hold(on);
      for (const node of nodes.values()) node.hold?.(on);
    },
    /** The window stands somewhere else now. */
    arrives() {
      for (const node of nodes.values()) node.arrives?.();
    },
    /** Sends what the person wrote and Home does not have. The answer: the names
        of the fields and texts that did not arrive. */
    async settled() {
      const all = [...nodes.values()].filter((node) => node.settled);
      const there = await Promise.all(all.map((node) => node.settled()));
      const left = all.filter((_, at) => !there[at]).map((node) => bodyOf(node.element).label);
      if (drafts.size && !left.length) left.push(drafts.values().next().value.label);
      return left;
    },
    element,
    clear() {
      for (const id of [...nodes.keys()]) forget(id);
      drafts.clear();
      order = [];
    },
    words: (id) => plainText(bodyOf(element(id)).spans || []),
    fits: (text, most) => bytesIn(text) <= most,
  };
}
