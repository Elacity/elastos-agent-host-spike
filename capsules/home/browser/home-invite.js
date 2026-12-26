// The invite of People as a card: who invites, the ID as a picture that another
// person's People can scan, and one button that sends or copies the message.
import { qrPictureUrl, readQrPicture } from "./qr-picture.js?v=home-invite-1";

/** Who invites, and their ID, in a message that People wrote. */
export function readInvite(text) {
  const name = /^(.+) invites you to write to each other on Home\.\n/.exec(text)?.[1].trim();
  const ids = new Set(text.match(/\bdid:key:z[A-Za-z0-9]+/g));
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
  const { matchMedia, navigator } = doc.defaultView;
  const phone = matchMedia("(pointer: coarse)").matches;
  // A phone has its own sheet for sending something to somebody.
  const sends = phone && typeof navigator.share === "function";
  button.textContent = sends ? "Send invite" : "Copy invite";
  // The message itself is for the person who has to copy it by hand.
  shown.hidden = true;
  const press = sends ? () => send(navigator, text, status) : button.onclick;
  button.onclick = async () => {
    await press();
    shown.hidden = !/^Could not/.test(status.textContent);
  };
  const initial = make("span", { className: "home-invite-initial" }, [...invite.name][0].toUpperCase());
  initial.setAttribute("aria-hidden", "true");
  wrap.className = "home-invite";
  wrap.replaceChildren(
    make("div", { className: "home-invite-card" },
      make("p", { className: "home-invite-name" }, initial, make("strong", {}, invite.name)),
      make("img", { src: qrPictureUrl(invite.id), alt: `${invite.name}’s invite, to scan` }),
      button),
    status,
    shown,
    ...(phone ? scanner(make, wrap, status) : []),
  );
  return true;
}

async function send(navigator, text, status) {
  status.textContent = "";
  try {
    await navigator.share({ text });
  } catch (error) {
    // Whoever closes the sheet has changed their mind.
    if (error?.name !== "AbortError") status.textContent = "Could not be sent. Select it and copy it yourself.";
  }
}

// The camera of a phone takes the picture and this page reads it: it goes
// nowhere. What it says goes into the field of People, and the person sends it.
function scanner(make, wrap, status) {
  const file = make("input", { type: "file", accept: "image/*", hidden: true });
  file.setAttribute("capture", "environment");
  const button = make("button", { type: "button", onclick: () => file.click() }, "Scan an invite");
  file.onchange = async () => {
    const picture = file.files[0];
    // The same picture can be chosen again.
    file.value = "";
    if (!picture) return;
    status.textContent = "Reading the picture…";
    const read = await textIn(picture, wrap.ownerDocument);
    const form = wrap.parentElement?.querySelector("form");
    const field = form?.querySelector("textarea:enabled");
    if (read && field) {
      field.value = read;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      status.textContent = "Scanned. Press Send to see who it is.";
      form.querySelector("button").focus();
    } else {
      status.textContent = "Nothing could be read. Take the picture again with the whole square in it.";
    }
  };
  return [button, file];
}

async function textIn(picture, doc) {
  const address = URL.createObjectURL(picture);
  try {
    const image = doc.createElement("img");
    image.src = address;
    await image.decode();
    return readQrPicture(image);
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(address);
  }
}
