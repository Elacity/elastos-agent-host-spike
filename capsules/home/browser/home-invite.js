// The invite of People as a card: who invites, the ID as a picture that another
// person's People can scan, and one button that sends or copies the message.
import "./words.js";
import { qrPictureUrl, readQrPicture } from "./qr-picture.js?v=home-invite-1";

/** Who invites, and their ID, in a message that People wrote. */
export function readInvite(text) {
  const name = /^(.+) invites you to write to each other on Home\.\n/.exec(text)?.[1].trim();
  // The ID of somebody who exchanged their key has a second part after a "#".
  const ids = new Set(text.match(/\bdid:key:z[A-Za-z0-9]+(?:#z[A-Za-z0-9]+)?/g));
  return name && ids.size === 1 ? { name, id: [...ids][0] } : null;
}

export function drawInvite({ wrap, shown, button, status, text }) {
  const invite = readInvite(text);
  if (!invite) return false;
  const doc = wrap.ownerDocument;
  const make = (tag, set, ...inside) => {
    const node = Object.assign(doc.createElement(tag), set);
    node.append(...inside);
    return node;
  };
  const { navigator } = doc.defaultView;
  const phone = onPhone(doc);
  const sends = hasSheet(doc);
  button.textContent = sends ? say("home.send_invite") : say("home.copy_invite");
  // The message itself is for the person who has to copy it by hand.
  shown.hidden = true;
  const press = sends ? () => send(navigator, text, status) : button.onclick;
  button.onclick = async () => {
    // What did not go out by itself stands there to be copied by hand.
    shown.hidden = await press() !== false;
  };
  const initial = make("span", { className: "home-invite-initial" }, [...invite.name][0].toUpperCase());
  initial.setAttribute("aria-hidden", "true");
  wrap.className = "home-invite";
  wrap.replaceChildren(
    make("div", { className: "home-invite-card" },
      make("p", { className: "home-invite-name" }, initial, make("strong", {}, invite.name)),
      make("img", { src: qrPictureUrl(invite.id), alt: say("home.name_s_invite_to_scan", { name: invite.name }) }),
      button),
    status,
    shown,
    ...(phone ? scanner(make, status, {
      place: () => wrap.parentElement,
      form(parent) {
        const form = parent.querySelector("form");
        return { field: form?.querySelector("textarea:enabled"), send: form?.querySelector("button") };
      },
      done: say("home.scanned_press_send_to_see_who_it_is"),
    }) : []),
  );
  return true;
}

const onPhone = (doc) => doc.defaultView.matchMedia("(pointer: coarse)").matches;
/** A phone has its own sheet for sending something to somebody. */
const hasSheet = (doc) => onPhone(doc) && typeof doc.defaultView.navigator.share === "function";

// `false`: it did not go out.
async function share(navigator, text) {
  try {
    await navigator.share({ text });
  } catch (error) {
    // Whoever closes the sheet has changed their mind.
    if (error?.name !== "AbortError") return false;
  }
}

async function send(navigator, text, status) {
  status.textContent = "";
  if (await share(navigator, text) !== false) return;
  status.textContent = say("home.could_not_be_sent_select_it_and_copy_it");
  return false;
}

/** The same in a window that Home draws for People: its button that copies the
    invite sends it on a phone. Null where it copies. */
export function sender(button, text) {
  const doc = button.ownerDocument;
  if (!hasSheet(doc) || !readInvite(text)) return null;
  return { label: say("home.send_invite"), send: () => share(doc.defaultView.navigator, text) };
}

/** And a phone reads an invite into the field of People that takes one. */
export function scansInto(node, input) {
  const doc = node.ownerDocument;
  if (!onPhone(doc)) return;
  const make = (tag, set, ...inside) => {
    const made = Object.assign(doc.createElement(tag), set);
    made.append(...inside);
    return made;
  };
  const status = make("p", { className: "s-hint" });
  status.setAttribute("role", "status");
  const [button, file] = scanner(make, status, {
    place: () => (input.isConnected ? input.closest("form") : null),
    form: (parent) => ({ field: input.disabled ? null : input, send: parent.querySelector('button[type="submit"]') }),
    done: say("home.scanned"),
  });
  button.className = "s-button";
  node.append(button, file, status);
}

// The camera of a phone takes the picture and this page reads it: it goes
// nowhere. What it says goes into the field of People, and the person sends it.
// `place` holds the field and its button (`form`), and ends the reading when the
// person goes on in it.
function scanner(make, status, { place, form, done }) {
  const file = make("input", { type: "file", accept: "image/*", hidden: true });
  file.setAttribute("capture", "environment");
  const button = make("button", { type: "button", onclick: () => file.click() }, say("home.scan_an_invite"));
  let pending;
  file.onchange = async () => {
    const picture = file.files[0];
    // The same picture can be chosen again.
    file.value = "";
    if (!picture) return;
    pending?.abort();
    const parent = place();
    if (!parent) return;
    const scan = new AbortController();
    pending = scan;
    const cancel = () => {
      scan.abort();
      status.textContent = "";
    };
    parent.addEventListener("input", cancel, { signal: scan.signal });
    parent.addEventListener("submit", cancel, { signal: scan.signal });
    status.textContent = say("home.reading_the_picture");
    const read = await textIn(picture, file.ownerDocument, scan.signal);
    if (scan.signal.aborted) return;
    scan.abort();
    if (place() !== parent) return;
    const { field, send } = form(parent);
    if (read && field) {
      if (field.value || field.readOnly) {
        status.textContent = say("home.clear_the_invite_field_to_scan_again");
        return;
      }
      field.value = read;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      status.textContent = done;
      send.focus();
    } else {
      status.textContent = say("home.nothing_could_be_read_take_the_picture_again");
    }
  };
  return [button, file];
}

async function textIn(picture, doc, signal) {
  const address = URL.createObjectURL(picture);
  try {
    const image = doc.createElement("img");
    image.src = address;
    await image.decode();
    return signal.aborted ? null : readQrPicture(image);
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(address);
  }
}
