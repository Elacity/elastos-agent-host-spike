// The empty desktop. The sealed view says what is shown, and mount.js draws it
// here (docs/HOME_DESK.md). here.js gives each part its name.
export const MARKUP = `
<div class="home-gui-shell">
  <div class="desktop-backdrop" data-overlay="false" aria-hidden="true"></div>

  <header class="toolbar" hidden data-say-aria-label="home-gui.system_bar">
    <button class="toolbar-btn toolbar-brand" type="button" aria-haspopup="menu" aria-expanded="false" data-say-aria-label="home-gui.elastos_menu">
      <img src="/apps/home/elastos-logo.svg" alt="" draggable="false" />
    </button>
    <span class="toolbar-active-title"></span>
    <nav class="toolbar-menubar" data-say-aria-label="home-gui.app_menus"></nav>
    <div class="toolbar-spacer"></div>
    <!-- Home's own reminder has a place in the bar, and on a phone a line
         below it, so that it lies over no icon and over no button of an app. -->
    <div class="home-reminder" role="status" hidden>
      <strong class="home-reminder-title"></strong>
      <span class="home-reminder-body"></span>
      <button class="home-notification-action" type="button"><span></span><span class="home-reminder-whole"></span></button>
      <button class="home-notification-dismiss" type="button" data-say-aria-label="home-gui.dismiss_notification"></button>
    </div>
    <span id="toolbar-link-status" class="toolbar-link-status" role="status">
      <span class="toolbar-link-status-dot" aria-hidden="true"></span>
      <span id="toolbar-link-status-text" class="toolbar-link-status-text"></span>
    </span>
    <div class="desk-bar-items"></div>
  </header>

  <main class="desktop-workspace">
    <section id="desktop" class="desktop" data-say-aria-label="home-gui.desktop">
      <div class="window-snap-preview" aria-hidden="true" hidden></div>
      <div class="desktop-shortcuts" role="listbox" aria-multiselectable="true" tabindex="0" data-say-aria-label="home-gui.home_items"></div>
      <p class="desktop-being-read" role="status" hidden></p>
      <nav class="desk-home" hidden data-say-aria-label="home-gui.home_screen"></nav>
    </section>
  </main>

  <div class="desk-rails"></div>

  <footer class="taskbar" hidden data-say-aria-label="home-gui.dock">
    <div class="desk-dock-row" role="toolbar" data-say-aria-label="home-gui.dock"></div>
  </footer>
  <button class="phone-dock-handle" type="button" data-id="dock.handle" hidden data-say-aria-label="home-gui.show_dock">
    <span class="phone-dock-handle-bar" aria-hidden="true"></span>
  </button>

  <div class="desk-panels"></div>
  <section class="home-notification-toast desk-toast" role="status" aria-live="assertive" hidden></section>
  <p class="arrange-line" hidden></p>
  <p class="desk-live visually-hidden" role="status" aria-live="polite"></p>
</div>
`;
