(function () {
  const shell = document.querySelector(".settings");
  if (!shell) {
    return;
  }
  function open(tab) {
    if (!tab) {
      return;
    }
    for (const node of document.querySelectorAll(".settings-sidebar-item")) {
      node.classList.toggle("active", node.getAttribute("data-settings") === tab);
    }
    for (const node of document.querySelectorAll(".settings-content")) {
      node.classList.toggle("active", node.getAttribute("data-settings") === tab);
    }
    const container = document.querySelector(".settings-content-container");
    if (container) {
      container.scrollTop = 0;
    }
  }
  // Pressed before this file was there (early-press.js).
  open(document.documentElement.dataset.pressed);
  shell.addEventListener("click", (event) => {
    const item = event.target.closest(".settings-sidebar-item");
    if (item && shell.contains(item)) {
      open((item.getAttribute("data-settings") || "").trim());
    }
  });
})();
