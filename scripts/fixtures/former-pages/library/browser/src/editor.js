import "../words.js";
import {
  childUri,
  isDirectory,
  movedText,
  nameEnding,
  nextObjectName,
} from "./model.js?v=home-sixth-1";

export function createLibraryEditor({
  content,
  loadCurrentFolder,
  providerApi,
  renderContent,
  revealObject = () => {},
  setObjects,
  setStatus,
  showError,
  state,
}) {
  // Reading the folder again writes its own status, so a result shows after it.
  async function showAfterReload(status) {
    try {
      await loadCurrentFolder();
    } finally {
      setStatus(status);
    }
  }

  function startCreateObject(kind) {
    const isFolder = kind === "directory";
    const name = isFolder
      ? nextObjectName(state.objects, say("library.new_folder_2"))
      : nextObjectName(state.objects, say("library.new_file"), ".txt");
    const now = Math.floor(Date.now() / 1000);
    const draft = {
      schema: "elastos.library.object/v1",
      uri: `draft:${++state.draftCounter}:${Date.now()}`,
      name,
      kind: isFolder ? "directory" : "file",
      mime: isFolder ? "inode/directory" : "text/plain",
      size: 0,
      created_at: now,
      modified_at: now,
      revision: "draft",
      viewer: null,
      viewers: [],
      thumbnail_uri: null,
      availability: "draft",
      blocked_reason: null,
      content_cid: null,
      published_cid: null,
      published: false,
      shared: false,
      capabilities: ["rename"],
    };
    setObjects([...state.objects, draft]);
    state.selectedUris = new Set([draft.uri]);
    renderContent();
    setStatus(isFolder ? say("library.name_the_new_folder") : say("library.name_the_new_text_document"));
    window.requestAnimationFrame(() => {
      startNameEdit(draft, {
        editingStatusText: isFolder ? say("library.name_the_new_folder") : say("library.name_the_new_text_document"),
        async commit(finalName) {
          if (isFolder) {
            await providerApi("mkdir", { parent_uri: state.currentUri, name: finalName });
          } else {
            await providerApi("write", {
              uri: childUri(state.currentUri, finalName),
              mime: "text/plain",
              create_only: true,
              data: "",
            });
          }
          await showAfterReload(isFolder ? say("library.created_final_name", { finalName })
            : say("library.created_final_name_home_cannot_write_in_it", { finalName }));
        },
        cancel() {
          setObjects(state.objects.filter((object) => object.uri !== draft.uri));
          state.selectedUris.delete(draft.uri);
          renderContent();
          setStatus(say("library.ready"));
        },
      });
    });
  }

  function startRename(object) {
    startNameEdit(object, {
      async commit(name) {
        if (name && name !== object.name) {
          const result = await providerApi("rename", { uri: object.uri, name, if_revision: object.revision });
          await showAfterReload(movedText(say("library.renamed_name_to_name2", { name: object.name, name2: name }), [result], say("library.renamed")));
        } else {
          renderContent();
        }
      },
      cancel() {
        renderContent();
      },
    });
  }

  function startNameEdit(object, handlers) {
    revealObject(object.uri);
    const label = content.querySelector(`[data-name-uri="${CSS.escape(object.uri)}"]`);
    if (!label) return;
    const input = document.createElement("input");
    input.className = "rename-input";
    input.value = object.name || "";
    // Screen readers do not enter a list entry, so the item is none while its name is a field.
    label.closest?.(".item")?.removeAttribute("role");
    label.replaceWith(input);
    input.focus();
    // The person renames the file, not its type: a name without an ending keeps
    // the one that was there.
    const ending = isDirectory(object) ? "" : nameEnding(input.value);
    if (ending) input.setSelectionRange(0, input.value.length - ending.length);
    else input.select();
    let committed = false;
    let failed = false;
    async function commit() {
      if (committed) return;
      committed = true;
      const name = input.value.trim();
      if (!name) {
        handlers.cancel();
        return;
      }
      try {
        await handlers.commit(nameEnding(name) ? name : name + ending);
      } catch (error) {
        committed = false;
        failed = true;
        throw error;
      }
    }
    input.addEventListener("keydown", (event) => {
      // A key that only chooses a word. 229: Safari reports it without isComposing.
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Enter") {
        event.preventDefault();
        commit().catch(showError);
      }
      if (event.key === "Escape") {
        committed = true;
        handlers.cancel();
      }
    });
    input.addEventListener("input", () => {
      if (failed && handlers.editingStatusText) {
        failed = false;
        setStatus(handlers.editingStatusText);
      }
    });
    input.addEventListener("blur", () => commit().catch(showError));
  }

  return {
    startCreateObject,
    startRename,
  };
}
