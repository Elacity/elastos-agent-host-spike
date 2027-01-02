import { $, ask, onSubmit } from "/shared.js";

// Only this page has the open notebook. Reload it, and it is closed.
let passphrase = null;

function show(text) {
  $("closed").hidden = text != null;
  $("open").hidden = text == null;
  $("text").value = text ?? "";
}

onSubmit("open-form", async (typed) => {
  const { text } = await ask("/api/open", { text: typed.passphrase });
  passphrase = typed.passphrase;
  show(text);
});

onSubmit("save-form", (typed) => ask("/api/save", { passphrase, text: typed.text }));

$("close").addEventListener("click", () => {
  passphrase = null;
  show(null);
});

show(null);
