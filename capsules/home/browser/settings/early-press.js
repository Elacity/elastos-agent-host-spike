// The files that listen on this page come one after the other. Whoever presses a
// section before that means it all the same: system-tabs.js opens it when it is there.
document.addEventListener("click", function (event) {
  const item = event.target.closest && event.target.closest(".settings-sidebar-item");
  if (item) document.documentElement.dataset.pressed = item.dataset.settings;
});
