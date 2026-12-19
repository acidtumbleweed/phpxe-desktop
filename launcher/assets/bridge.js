// window.phpxe: the app's way to its window and the OS, in every page of the app's own address (never another site's).
// Each call is a promise: phpxe.dialog.open({filters: [{name: 'Text', extensions: ['txt']}]}).then(paths => ...).
(() => {
  if (window.top !== window || window.phpxe || location.origin !== __ORIGIN__) return;
  // key: this window's secret. Every message carries it, so frames from other sites (which can reach the same
  // message handler but never this script) can't send commands.
  const key = __KEY__, label = __LABEL__, dev = __DEV__, contextMenu = __CONTEXT_MENU__;
  let next = 1;
  const waiting = new Map();
  Object.defineProperty(window, '__phpxe_reply', {
    value: (id, ok, value) => {
      const w = waiting.get(id);
      if (!w) return;
      waiting.delete(id);
      ok ? w.resolve(value) : w.reject(new Error(value));
    },
  });
  Object.defineProperty(window, '__phpxe_event', {
    value: (name, detail) => window.dispatchEvent(new CustomEvent('phpxe:' + name, { detail })),
  });
  const call = (cmd, args = {}) => new Promise((resolve, reject) => {
    const id = next++;
    waiting.set(id, { resolve, reject });
    window.ipc.postMessage(JSON.stringify({ id, cmd, args, key }));
  });
  const win = (cmd) => (args = {}) => call('window.' + cmd, args);
  window.phpxe = Object.freeze({
    call,
    dev,
    label,
    app: {
        info: () => call('app.info'), quit: () => call('app.quit'),
        autostart: (on) => call('app.autostart', on === undefined ? {} : { on: !!on }),
        keepRunning: (on) => call('app.keepRunning', on === undefined ? {} : { on: on === null ? null : !!on }),
    },
    tray: { set: (opts) => call('tray.set', opts || {}) },
    window: {
      open: (url, opts = {}) => call('window.open', { ...opts, url }),
      close: win('close'),
      setTitle: (title, opts = {}) => call('window.setTitle', { ...opts, title }),
      setSize: (width, height, opts = {}) => call('window.setSize', { ...opts, width, height }),
      minimize: win('minimize'),
      maximize: (on = true, opts = {}) => call('window.maximize', { ...opts, on }),
      fullscreen: (on = true, opts = {}) => call('window.fullscreen', { ...opts, on }),
      alwaysOnTop: (on = true, opts = {}) => call('window.alwaysOnTop', { ...opts, on }),
      move: (x, y, opts = {}) => call('window.move', { ...opts, x, y }),
      bounds: win('bounds'),
      drag: win('drag'),
      setLayer: (layer, opts = {}) => call('window.setLayer', { ...opts, layer }),
      focus: win('focus'),
      list: () => call('window.list'),
      devtools: win('devtools'),
      setBar: (height, opts = {}) => call('window.setBar', { ...opts, height }),
      setShortcuts: (shortcuts, opts = {}) => call('window.setShortcuts', { ...opts, shortcuts }),
    },
    // Views: web pages of any site under a window's bar (a window opened with {bar: <height>}), as a browser's tabs.
    view: {
      open: (url, opts = {}) => call('view.open', { ...opts, url }),
      show: (view) => call('view.show', { view }),
      close: (view) => call('view.close', { view }),
      load: (view, url) => call('view.load', { view, url }),
      back: (view) => call('view.back', { view }),
      forward: (view) => call('view.forward', { view }),
      reload: (view) => call('view.reload', { view }),
      stop: (view) => call('view.stop', { view }),
      zoom: (view, zoom) => call('view.zoom', { view, zoom }),
      move: (view, label, opts = {}) => call('view.move', { ...opts, view, label }),
      list: (opts = {}) => call('view.list', opts),
      devtools: (view) => call('view.devtools', { view }),
    },
    dialog: {
      open: (opts = {}) => call('dialog.open', opts),
      save: (opts = {}) => call('dialog.save', opts),
      message: (message, opts = {}) => call('dialog.message', { ...opts, message }),
    },
    notify: (title, body = '', opts = {}) => call('notify', { ...opts, title, body }),
    clipboard: { read: () => call('clipboard.read'), write: (text) => call('clipboard.write', { text }) },
    shell: { open: (target) => call('shell.open', { target }) },
    emit: (name, data = null, opts = {}) => call('events.emit', { ...opts, name, data }),
    on: (name, fn) => {
      const h = (e) => fn(e.detail);
      window.addEventListener('phpxe:' + name, h);
      return () => window.removeEventListener('phpxe:' + name, h);
    },
  });

  // A desktop app has no Back/Reload/Inspect menu (text fields keep theirs).
  if (!contextMenu && !dev) {
    window.addEventListener('contextmenu', (e) => {
      if (window.contextMenu === true || e.defaultPrevented) return;
      const t = e.target;
      const editable = t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName) || (t.closest && t.closest('[contenteditable=""],[contenteditable="true"]')));
      if (!editable && !String(window.getSelection() || '')) e.preventDefault();
    });
  }
  // Links to other sites open in the browser (the app's own pages stay in the window).
  window.addEventListener('click', (e) => {
    const a = e.target && e.target.closest && e.target.closest('a[href]');
    if (!a || e.defaultPrevented || e.button !== 0) return;
    let u;
    try { u = new URL(a.href, location.href); } catch { return; }
    if (u.origin !== location.origin && /^(https?|mailto):$/.test(u.protocol)) {
      e.preventDefault();
      call('shell.open', { target: u.href });
    }
  });
  // F5 / Ctrl+R reloads, F12 / Ctrl+Shift+I opens the inspector while developing.
  window.addEventListener('keydown', (e) => {
    if (!dev) return;
    if (e.key === 'F12' || (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'i')) { call('window.devtools'); e.preventDefault(); }
    else if (e.key === 'F5' || (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === 'r')) { location.reload(); e.preventDefault(); }
  });
  window.addEventListener('DOMContentLoaded', () => document.documentElement.classList.add('phpxe-desktop'));
})();
