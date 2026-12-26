'use strict';
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const assert = require('assert');

const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'chrome.html'), 'utf8');
const src = html.match(/<script>([\s\S]*?)<\/script>/)[1];

class El {
  constructor(tag, id = '') {
    this.tagName = tag.toUpperCase();
    this.id = id;
    this.children = [];
    this.parentNode = null;
    this.attributes = {};
    this.dataset = {};
    this.listeners = {};
    this.hidden = false;
    this.disabled = false;
    this.checked = false;
    this._text = '';
    this.value = '';
    this.title = '';
    this.tabIndex = 0;
    this.className = '';
  }
  get textContent() { return this._text; }
  set textContent(v) { this._text = String(v); this.children = []; }
  get classList() {
    const set = new Set(this.className.split(/\s+/).filter(Boolean));
    return { contains: c => set.has(c) };
  }
  setAttribute(k, v) { this.attributes[k] = String(v); }
  getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  dispatch(type, props = {}) {
    const event = {
      type,
      target: this,
      defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true; },
      stopPropagation() {},
      ...props
    };
    (this.listeners[type] || []).forEach(fn => fn(event));
    return event;
  }
  append(...nodes) {
    for (const n of nodes) { n.parentNode = this; this.children.push(n); }
  }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
  contains(node) {
    if (node === this) return true;
    return this.children.some(c => c.contains(node));
  }
  focus() { document.activeElement = this; }
  select() {}
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
  querySelectorAll(sel) {
    const out = [];
    const walk = node => {
      for (const child of node.children) {
        if (matches(child, sel)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }
}

function matchSimple(el, part) {
  if (part.startsWith('.')) return el.className.split(/\s+/).includes(part.slice(1));
  const attr = part.match(/^\[([^=\]]+)(?:="([^"]*)")?\]$/);
  if (attr) {
    const rawName = attr[1];
    const key = rawName.startsWith('data-') ? rawName.slice(5) : rawName;
    if (rawName.startsWith('data-')) {
      const camelKey = key.replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
      const hasKebab = Object.prototype.hasOwnProperty.call(el.dataset, key);
      const hasCamel = Object.prototype.hasOwnProperty.call(el.dataset, camelKey);
      if (!hasKebab && !hasCamel) return false;
      const val = hasCamel ? el.dataset[camelKey] : el.dataset[key];
      return attr[2] === undefined ? true : val === attr[2];
    }
    if (!Object.prototype.hasOwnProperty.call(el.attributes, rawName)) return false;
    return attr[2] === undefined ? true : el.attributes[rawName] === attr[2];
  }
  return el.tagName === part.toUpperCase();
}
function matches(el, selector) {
  const parts = selector.trim().split(/\s+/);
  let current = el;
  for (let i = parts.length - 1; i >= 0; i--) {
    if (!current || !matchSimple(current, parts[i])) return false;
    current = current.parentNode;
  }
  return true;
}

const body = new El('body');
const documentElement = new El('html');
documentElement.style = {
  vars: {},
  setProperty(k, v) { this.vars[k] = v; }
};
const all = {};
const ids = [
  'tab-items', 'new-tab', 'address-form', 'address', 'status',
  'bookmarks-button', 'bookmarks-panel', 'bookmarks-close',
  'bookmark-add', 'bookmark-remove', 'bookmarks-list', 'bookmarks-overflow-btn',
  'bookmarks-empty', 'bookmarks-error',
  'bookmark-menu-panel', 'bookmark-menu-card', 'bookmark-menu-header',
  'bookmark-menu-back', 'bookmark-menu-title', 'bookmark-menu-count',
  'bookmark-menu-close', 'bookmark-menu-search', 'bookmark-menu-list',
  'bookmark-menu-empty',
  'history-button', 'history-panel', 'history-close', 'history-clear',
  'history-toggle', 'history-list', 'history-empty', 'history-error',
  'history-safety', 'history-safety-panel',
  'customize-button', 'customize-panel', 'customize-close', 'open-full-settings', 'prefs-error',
  'preset-grid', 'accent-picker', 'accent-reset', 'glow-toggle',
  'density-toggle', 'sidebar-toggle', 'perf-summary', 'sleep-select', 'sleep-now',
  'address-badge', 'command-trigger', 'command-panel', 'command-input',
  'command-close', 'command-list', 'command-empty',
  'load-bar', 'zoom-badge', 'address-bookmark', 'search-engine-select',
  'shield-badge', 'shield-count', 'shield-toggle', 'shield-summary', 'sounds-toggle',
  'new-tab-links-toggle', 'downloads-toggle', 'tracking-select', 'https-first-toggle',
  'clear-exit-toggle', 'password-autosave-toggle', 'clear-site-data', 'clear-autofill-data', 'bookmarks-bar-toggle',
  'drawer-resizer', 'titlebar-page-title', 'bookmark-save-panel', 'bookmark-save-label',
  'bookmark-save-title', 'bookmark-save-folder', 'bookmark-folder-suggestions',
  'bookmark-save-done', 'bookmark-save-remove', 'bookmark-save-close',
  'shortcut-add-panel', 'shortcut-add-form', 'shortcut-add-url', 'shortcut-add-title', 'shortcut-add-confirm', 'shortcut-add-close',
  'permission-prompt-panel', 'perm-prompt-text', 'perm-prompt-allow', 'perm-prompt-allow-reload', 'perm-prompt-block', 'perm-prompt-close',
  'omnibox-panel', 'omnibox-list', 'importer-row', 'import-html',
  'find-panel', 'find-input', 'find-counts', 'find-prev', 'find-next', 'find-close',
  'downloads-button', 'downloads-panel', 'downloads-list', 'downloads-empty', 'downloads-clear', 'downloads-close',
  'shield-update', 'open-downloads', 'open-private',
  'reload-button', 'history-search',
  'bookmarks-manage-btn', 'bookmarks-manager-panel', 'bookmarks-manager-close',
  'bookmarks-manager-search', 'bookmarks-manager-folders', 'bookmarks-manager-list', 'bookmarks-manager-empty',
  'tab-menu-panel', 'tab-menu-title', 'tab-menu-reload', 'tab-menu-duplicate',
  'tab-menu-pin', 'tab-menu-mute', 'tab-menu-sleep', 'tab-menu-close-others',
  'tab-menu-reopen', 'tab-menu-new-window', 'tab-menu-workspace', 'tab-menu-close-tab', 'tab-menu-close',
  'workspace-bar',
  'site-perms-origin', 'perm-microphone', 'perm-camera', 'perm-geolocation', 'perm-notifications',
  'titlebar-drag', 'win-minimize', 'win-maximize', 'win-close'
];
for (const id of ids) {
  const tag = id === 'address' || id === 'command-input' || id === 'find-input' || id === 'history-search' || id === 'bookmarks-manager-search' || id === 'bookmark-menu-search' || id === 'bookmark-save-title' || id === 'bookmark-save-folder' || id === 'shortcut-add-url' || id === 'shortcut-add-title' || id === 'accent-picker' || id === 'glow-toggle' || id === 'density-toggle' || id === 'sidebar-toggle' || id === 'bookmarks-bar-toggle' || id === 'shield-toggle' || id === 'sounds-toggle' || id === 'new-tab-links-toggle' || id === 'downloads-toggle' || id === 'https-first-toggle' || id === 'clear-exit-toggle' || id === 'password-autosave-toggle' || id.startsWith('perm-')
    ? 'input'
    : id === 'address-form' || id === 'shortcut-add-form' ? 'form'
    : id === 'sleep-select' || id === 'search-engine-select' || id === 'tracking-select' ? 'select'
    : id.endsWith('-list') ? 'ul' : 'button';
  all[id] = new El(tag, id);
  body.append(all[id]);
}
for (const id of ['bookmarks-panel', 'bookmark-menu-panel', 'bookmark-save-panel', 'shortcut-add-panel', 'permission-prompt-panel', 'tab-menu-panel', 'bookmarks-manager-panel', 'history-panel', 'customize-panel', 'command-panel', 'find-panel', 'downloads-panel', 'omnibox-panel']) {
  all[id].hidden = true;
  if (id === 'command-panel') all['command-trigger'].setAttribute('aria-expanded', 'false');
  else if (id !== 'find-panel' && id !== 'omnibox-panel' && id !== 'bookmark-menu-panel' && id !== 'bookmark-save-panel' && id !== 'shortcut-add-panel' && id !== 'permission-prompt-panel' && id !== 'tab-menu-panel' && id !== 'bookmarks-manager-panel') {
    all[id.replace('-panel', '-button')].setAttribute('aria-expanded', 'false');
  }
}
all['bookmark-menu-panel'].append(all['bookmark-menu-card']);
all['bookmark-menu-card'].append(all['bookmark-menu-header'], all['bookmark-menu-search'], all['bookmark-menu-list'], all['bookmark-menu-empty']);
all['bookmark-menu-header'].append(all['bookmark-menu-back'], all['bookmark-menu-title'], all['bookmark-menu-count'], all['bookmark-menu-close']);
for (const id of ['bookmark-save-label', 'bookmark-save-title', 'bookmark-save-folder', 'bookmark-folder-suggestions', 'bookmark-save-done', 'bookmark-save-remove', 'bookmark-save-close']) all['bookmark-save-panel'].append(all[id]);
for (const id of ['shortcut-add-form', 'shortcut-add-url', 'shortcut-add-title', 'shortcut-add-confirm', 'shortcut-add-close']) all['shortcut-add-panel'].append(all[id]);
for (const id of ['find-input', 'find-counts', 'find-prev', 'find-next', 'find-close']) all['find-panel'].append(all[id]);
for (const id of ['downloads-list', 'downloads-empty', 'downloads-clear', 'downloads-close']) all['downloads-panel'].append(all[id]);
for (const id of ['bookmarks-close', 'bookmark-add', 'bookmark-remove']) all['bookmarks-panel'].append(all[id]);
for (const id of ['history-close', 'history-clear', 'history-toggle']) all['history-panel'].append(all[id]);
for (const id of ['customize-close', 'prefs-error', 'preset-grid', 'accent-picker', 'accent-reset', 'glow-toggle', 'density-toggle', 'sidebar-toggle', 'bookmarks-bar-toggle', 'tracking-select', 'https-first-toggle', 'clear-exit-toggle', 'clear-site-data', 'perf-summary', 'sleep-select', 'sleep-now']) {
  all['customize-panel'].append(all[id]);
}
for (const id of ['command-input', 'command-close', 'command-list', 'command-empty']) {
  all['command-panel'].append(all[id]);
}
for (const presetId of ['pulse-crimson', 'cyber-cyan', 'neon-violet', 'toxic-emerald', 'solar-amber', 'frost-minimal']) {
  const btn = new El('button');
  btn.className = 'preset-btn';
  btn.dataset.preset = presetId;
  btn.setAttribute('aria-pressed', String(presetId === 'pulse-crimson'));
  all['preset-grid'].append(btn);
}
all['bookmarks-panel'].append(all['bookmarks-list'], all['bookmarks-empty'], all['bookmarks-error']);
all['history-panel'].append(all['history-list'], all['history-empty'], all['history-error']);
for (const action of ['back', 'forward', 'reload']) {
  const btn = new El('button');
  btn.dataset.action = action;
  body.append(btn);
}
all['titlebar-drag'].dataset.winDrag = 'true';
all['win-minimize'].dataset.winAction = 'minimize';
all['win-maximize'].dataset.winAction = 'maximize';
all['win-close'].dataset.winAction = 'close';

const messages = [];
global.window = {
  ipc: { postMessage: raw => messages.push(JSON.parse(raw)) },
  setTimeout,
  clearTimeout
};
global.document = {
  activeElement: body,
  body,
  documentElement,
  getElementById: id => all[id] || null,
  createElement: tag => new El(tag),
  querySelectorAll: sel => body.querySelectorAll(sel),
  addEventListener: (type, fn) => body.addEventListener(type, fn)
};

vm.runInThisContext(src);

const bBtn = all['bookmarks-button'];
const hBtn = all['history-button'];
const bPanel = all['bookmarks-panel'];
const hPanel = all['history-panel'];
const historySafety = all['history-safety'];
const historySafetyPanel = all['history-safety-panel'];
const status = all['status'];
historySafety.setAttribute('role', 'status');
historySafety.setAttribute('aria-live', 'polite');
historySafetyPanel.setAttribute('role', 'status');
historySafetyPanel.setAttribute('aria-live', 'polite');
const state = () => ({
  b: [bPanel.hidden, bBtn.getAttribute('aria-expanded')],
  h: [hPanel.hidden, hBtn.getAttribute('aria-expanded')],
  ipc: messages.filter(m => m.action === 'panel.set').map(m => m.value)
});
const key = (props) => body.dispatch('keydown', { key: '', ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, ...props });

assert.deepStrictEqual(state(), { b: [true, 'false'], h: [true, 'false'], ipc: [] }, 'initial state');

// Switch to Sidebar layout to verify inline panel exclusivity (Top mode uses right drawer).
window.setPreferences({ preset: 'pulse-crimson', layout: 'sidebar', writable: true });

bBtn.dispatch('click');
assert.deepStrictEqual(state(), { b: [false, 'true'], h: [true, 'false'], ipc: ['compact'] }, 'bookmarks bar opens compact');

hBtn.dispatch('click');
assert.deepStrictEqual(state(), { b: [true, 'false'], h: [false, 'true'], ipc: ['compact', 'open'] }, 'switch to history sends no closed');

all['history-close'].dispatch('click');
assert.deepStrictEqual(state(), { b: [true, 'false'], h: [true, 'false'], ipc: ['compact', 'open', 'closed'] }, 'history close');
assert.strictEqual(document.activeElement, hBtn, 'close returns focus to history trigger');

bBtn.dispatch('click');
key({ key: 'Escape' });
assert.deepStrictEqual(state(), { b: [true, 'false'], h: [true, 'false'], ipc: ['compact', 'open', 'closed', 'compact', 'closed'] }, 'Escape closes bookmarks');
assert.strictEqual(document.activeElement, bBtn, 'Escape returns focus to bookmarks trigger');

hBtn.dispatch('click');
key({ key: 'Escape' });
assert.strictEqual(document.activeElement, hBtn, 'Escape returns focus to history trigger');

hBtn.dispatch('click');
key({ key: 'd', ctrlKey: true });
assert.deepStrictEqual(state(), { b: [false, 'true'], h: [true, 'false'], ipc: ['compact', 'open', 'closed', 'compact', 'closed', 'open', 'closed', 'open', 'compact'] }, 'Ctrl+D switches panels without closed');
assert.strictEqual(messages.filter(m => m.action === 'panel.set').at(-1).value, 'compact');

const historyItem = new El('button');
all['history-list'].append(historyItem);
hBtn.dispatch('click');
historyItem.focus();
key({ key: 'd', ctrlKey: true });
assert.strictEqual(all['bookmarks-panel'].hidden, false, 'Ctrl+D reopens bookmarks');
assert.strictEqual(all['history-panel'].hidden, true, 'history hidden after switch');
assert.strictEqual(document.activeElement, hBtn, 'focus leaves hidden history panel');

bBtn.dispatch('click');
assert.deepStrictEqual(state().ipc.slice(-1), ['closed'], 'toggling same panel closes it');

assert.strictEqual(historySafety.hidden, true, 'toolbar history safety warning hidden initially');
assert.strictEqual(historySafety.textContent, '', 'toolbar history safety warning empty initially');
assert.strictEqual(historySafetyPanel.hidden, true, 'panel history safety warning hidden initially');
assert.strictEqual(historySafetyPanel.textContent, '', 'panel history safety warning empty initially');

window.setHistorySafetyWarning(true);
assert.strictEqual(historySafety.hidden, false, 'toolbar history safety warning visible when enabled');
assert.strictEqual(historySafety.textContent, 'History paused', 'toolbar history safety warning is compact');
assert.strictEqual(historySafety.getAttribute('aria-label'), 'History recording paused for this tab. Open a new tab to resume recording.', 'toolbar history safety warning has full accessible text');
assert.strictEqual(historySafetyPanel.hidden, false, 'panel history safety warning visible when enabled');
assert.strictEqual(historySafetyPanel.textContent, 'History recording paused for this tab. Open a new tab to resume recording.', 'panel history safety warning has full actionable text');

window.setStatus('Transient status');
assert.strictEqual(historySafety.hidden, false, 'toolbar history safety warning persists while transient status is set');
assert.strictEqual(historySafety.textContent, 'History paused', 'toolbar history safety warning stays compact');
assert.strictEqual(historySafetyPanel.hidden, false, 'panel history safety warning persists while transient status is set');
assert.strictEqual(historySafetyPanel.textContent, 'History recording paused for this tab. Open a new tab to resume recording.', 'panel history safety warning text persists');
assert.strictEqual(status.textContent, 'Transient status', 'transient status remains separate');

window.setStatus('');
window.setHistorySafetyWarning(false);
assert.strictEqual(historySafety.hidden, true, 'toolbar history safety warning hidden when disabled');
assert.strictEqual(historySafety.textContent, '', 'toolbar history safety warning cleared when disabled');
assert.strictEqual(historySafetyPanel.hidden, true, 'panel history safety warning hidden when disabled');
assert.strictEqual(historySafetyPanel.textContent, '', 'panel history safety warning cleared when disabled');

window.setHistorySafetyWarning(true);
window.setHistorySafetyWarning(false);
window.setHistorySafetyWarning(true);
assert.strictEqual(historySafety.hidden, false, 'toolbar history safety warning switches back to visible');
assert.strictEqual(historySafety.textContent, 'History paused', 'toolbar history safety warning text switches back');
assert.strictEqual(historySafetyPanel.hidden, false, 'panel history safety warning switches back to visible');
assert.strictEqual(historySafetyPanel.textContent, 'History recording paused for this tab. Open a new tab to resume recording.', 'panel history safety warning text switches back');

// 4-way exclusivity with customize and command palette.
const cBtn = all['customize-button'];
const cPanel = all['customize-panel'];
const cmdBtn = all['command-trigger'];
const cmdPanel = all['command-panel'];
const cmdInput = all['command-input'];
const ipcBefore = messages.filter(m => m.action === 'panel.set').map(m => m.value).length;
bBtn.dispatch('click');
cBtn.dispatch('click');
cmdBtn.dispatch('click');
hBtn.dispatch('click');
const ipcSlice = messages.filter(m => m.action === 'panel.set').map(m => m.value).slice(ipcBefore);
assert.deepStrictEqual(ipcSlice, ['compact', 'open'], 'switching bookmarks -> customize -> command -> history sends no closed');
assert.strictEqual(bPanel.hidden, true, 'bookmarks hidden after 4-way switch');
assert.strictEqual(cPanel.hidden, true, 'customize hidden after 4-way switch');
assert.strictEqual(cmdPanel.hidden, true, 'command palette hidden after 4-way switch');
assert.strictEqual(hPanel.hidden, false, 'history open after 4-way switch');
key({ key: 'Escape' });

key({ key: ',', ctrlKey: true });
assert.strictEqual(cPanel.hidden, false, 'Ctrl+, opens customize panel');
assert.strictEqual(cBtn.getAttribute('aria-expanded'), 'true', 'customize aria-expanded true');
key({ key: 'Escape' });
assert.strictEqual(cPanel.hidden, true, 'Escape closes customize panel');
assert.strictEqual(document.activeElement, cBtn, 'Escape returns focus to customize button');

window.setPreferences({
  preset: 'cyber-cyan',
  accent_override: '#22d3ee',
  density: 'compact',
  layout: 'sidebar',
  glow: false,
  sleep_after_secs: 300,
  writable: true,
  error: '',
  palette: {
    bg: '#070b0f',
    accent: '#22d3ee',
    accent_hot: '#67e8f9',
    accent_ink: '#031518',
    focus: '#cffafe'
  }
});
assert.strictEqual(documentElement.style.vars['--pulse-red'], '#22d3ee', 'accent CSS variable updated');
assert.strictEqual(body.dataset.density, 'compact', 'density dataset updated');
assert.strictEqual(body.dataset.glow, 'off', 'glow dataset updated');
assert.strictEqual(all['sleep-select'].value, '300', 'sleep select updated');
const cyanBtn = all['preset-grid'].children.find(b => b.dataset.preset === 'cyber-cyan');
assert.strictEqual(cyanBtn.getAttribute('aria-pressed'), 'true', 'active preset pressed');

window.setPerformance({ total_tabs: 4, loaded_tabs: 2, sleeping_tabs: 2 });
assert.strictEqual(all['perf-summary'].textContent, '2 loaded \u00b7 2 sleeping \u00b7 4 total', 'perf summary rendered');
assert.strictEqual(all['sleep-now'].disabled, false, 'sleep button enabled with background tab');
window.setPerformance({ total_tabs: 2, loaded_tabs: 1, sleeping_tabs: 1 });
assert.strictEqual(all['sleep-now'].disabled, true, 'sleep button disabled with only active tab loaded');

window.setTabs([
  { id: 1, url: 'https://pulse-home.localhost/', active: true, sleeping: false },
  { id: 2, url: 'https://www.rust-lang.org/', active: false, sleeping: true }
]);
const tabNodes = all['tab-items'].children;
assert.strictEqual(tabNodes[0].classList.contains('is-sleeping'), false, 'active tab not marked sleeping');
assert.strictEqual(tabNodes[1].classList.contains('is-sleeping'), true, 'sleeping background tab marked sleeping');
assert.strictEqual(tabNodes[0].querySelector('.tab-label').textContent, 'New Tab', 'start page tab labeled New Tab');
assert.strictEqual(tabNodes[1].querySelector('.tab-label').textContent, 'rust-lang.org', 'www prefix stripped from tab label');

// Origin badge, clean New Tab address bar, clickable padlock, reload/stop, & tab context menu.
window.setAddress('https://pulse-home.localhost/', true);
assert.strictEqual(all['address-badge'].dataset.scheme, 'local', 'start page badge scheme is local');
assert.strictEqual(all['address'].value, '', 'start page keeps address bar clean');
window.setAddress('https://example.com/', true);
assert.strictEqual(all['address-badge'].dataset.scheme, 'https', 'https badge scheme is https');
assert.strictEqual(all['address'].value, 'https://example.com/', 'https page shows URL in address bar');
all['address-badge'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.open_customize_tab', value: 'privacy' }, 'clicking HTTPS padlock opens Privacy & Sites');
window.setAddress('http://localhost:3000/', true);
assert.strictEqual(all['address-badge'].dataset.scheme, 'http', 'http badge scheme is http');

window.setLoading(true);
assert.strictEqual(all['reload-button'].dataset.action, 'stop', 'loading swaps reload button to stop');
window.setLoading(false);
assert.strictEqual(all['reload-button'].dataset.action, 'reload', 'idle restores reload button');

tabNodes[0].dispatch('contextmenu');
assert.strictEqual(all['tab-menu-panel'].hidden, false, 'right-clicking tab opens tab menu panel');
all['tab-menu-close-others'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'close_others', value: '1' }, 'tab menu Close others sends close_others');
assert.strictEqual(all['tab-menu-panel'].hidden, true, 'tab menu closes after action');

window.setNavState({ can_back: false, can_forward: true });
assert.strictEqual(body.querySelectorAll('[data-action="back"]')[0].disabled, true, 'back disabled when can_back is false');
assert.strictEqual(body.querySelectorAll('[data-action="forward"]')[0].disabled, false, 'forward enabled when can_forward is true');

// Shortcuts: Ctrl+Shift+T, Ctrl+H, Ctrl+1/Ctrl+9, Alt+Home, Ctrl+K.
const msgCountBefore = messages.length;
key({ key: 'T', ctrlKey: true, shiftKey: true });
assert.strictEqual(messages.at(-1).action, 'reopen_closed', 'Ctrl+Shift+T sends reopen_closed');
key({ key: '1', ctrlKey: true });
assert.deepStrictEqual(messages.at(-1), { action: 'select', value: '1' }, 'Ctrl+1 selects first tab');
key({ key: '9', ctrlKey: true });
assert.deepStrictEqual(messages.at(-1), { action: 'select', value: '2' }, 'Ctrl+9 selects last tab');
key({ key: 'Home', altKey: true });
assert.strictEqual(messages.at(-1).action, 'home', 'Alt+Home sends home');
key({ key: 'n', ctrlKey: true });
assert.deepStrictEqual(messages.at(-1), { action: 'window.new', value: '' }, 'Ctrl+N sends window.new');
all['password-autosave-toggle'].checked = false;
all['password-autosave-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_password_autosave', value: 'false' }, 'password autosave toggle sends IPC');
all['clear-autofill-data'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'privacy.clear_autofill', value: '' }, 'clear autofill button sends IPC');
all['open-full-settings'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'settings.open', value: '' }, 'Full Settings button sends settings.open');
key({ key: '2', ctrlKey: true, altKey: true });
assert.deepStrictEqual(messages.at(-1), { action: 'workspace.select', value: 'gaming' }, 'Ctrl+Alt+2 selects Gaming workspace');
window.setTabs([
  { id: 1, url: 'https://example.com/', active: true, sleeping: false, workspace: 'general' },
  { id: 2, url: 'https://twitch.tv/', active: false, sleeping: true, workspace: 'gaming' }
]);
window.setWorkspaces({ active: 'gaming', items: [{ id: 'general', label: 'General', count: 1 }, { id: 'gaming', label: 'Gaming', count: 1 }] });
assert.strictEqual(all['tab-items'].children.length, 1, 'tabstrip filters tabs to active workspace');
assert.strictEqual(all['tab-items'].children[0].querySelector('.tab-label').textContent, 'twitch.tv', 'only gaming workspace tab shown');
window.setWorkspaces({ active: 'general', items: [{ id: 'general', label: 'General', count: 1 }, { id: 'gaming', label: 'Gaming', count: 1 }] });
key({ key: 'h', ctrlKey: true });
assert.strictEqual(hPanel.hidden, false, 'Ctrl+H opens history panel');
key({ key: 'Escape' });

// Command palette: filter & execute theme preset.
key({ key: 'k', ctrlKey: true });
assert.strictEqual(cmdPanel.hidden, false, 'Ctrl+K opens command palette');
cmdInput.value = 'Theme: Violet';
cmdInput.dispatch('input');
cmdInput.dispatch('keydown', { key: 'Enter' });
assert.strictEqual(cmdPanel.hidden, true, 'command palette closes after executing theme command');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_preset', value: 'neon-violet' }, 'Enter executes selected palette item');
assert.ok(messages.length > msgCountBefore, 'new IPC messages dispatched');

// Loading bar, zoom badge, address-bar bookmark star, real tab title, search engine, and contextmenu.
window.setLoading(true);
assert.strictEqual(all['load-bar'].dataset.loading, 'true', 'load bar shows while loading');
window.setLoading(false);
assert.strictEqual(all['load-bar'].dataset.loading, 'false', 'load bar hides when idle');

window.setZoom(120);
assert.strictEqual(all['zoom-badge'].hidden, false, 'zoom badge visible when not 100%');
assert.strictEqual(all['zoom-badge'].textContent, '120%', 'zoom badge shows percentage');
all['zoom-badge'].dispatch('click');
assert.strictEqual(messages.at(-1).action, 'zoom.reset', 'clicking zoom badge resets zoom');
window.setZoom(100);
assert.strictEqual(all['zoom-badge'].hidden, true, 'zoom badge hidden at 100%');

key({ key: '=', ctrlKey: true });
assert.strictEqual(messages.at(-1).action, 'zoom.in', 'Ctrl+= sends zoom.in');
key({ key: '-', ctrlKey: true });
assert.strictEqual(messages.at(-1).action, 'zoom.out', 'Ctrl+- sends zoom.out');
key({ key: '0', ctrlKey: true });
assert.strictEqual(messages.at(-1).action, 'zoom.reset', 'Ctrl+0 sends zoom.reset');

window.setTabs([
  { id: 1, url: 'https://example.com/', title: 'Example Domain', active: true, sleeping: false, loading: false },
  { id: 2, url: 'https://rust-lang.org/', title: '', active: false, sleeping: false, loading: true }
]);
window.setAddress('https://example.com/', true);
window.setBookmarked(false);
all['address-bookmark'].dispatch('click');
assert.ok(messages.slice(-2).some(m => m.action === 'bookmark.add'), 'unbookmarked star sends bookmark.add');
assert.deepStrictEqual(messages.at(-1), { action: 'panel.set', value: 'compact' }, 'star click expands compact bookmark save bar');
assert.strictEqual(all['bookmark-save-panel'].hidden, false, 'bookmark save bar opens on star click');
assert.strictEqual(all['bookmark-save-title'].value, 'Example Domain', 'bookmark save bar pre-fills page title');
all['bookmark-save-title'].value = 'My Example';
all['bookmark-save-folder'].value = 'Reading';
all['bookmark-save-done'].dispatch('click');
assert.ok(messages.slice(-2).some(m => m.action === 'bookmark.edit'), 'Done sends bookmark.edit');
assert.deepStrictEqual(JSON.parse(messages.findLast(m => m.action === 'bookmark.edit').value), {
  url: 'https://example.com/',
  title: 'My Example',
  folder: 'Reading'
}, 'bookmark.edit includes edited title and folder');
assert.strictEqual(all['bookmark-save-panel'].hidden, true, 'Done closes bookmark save bar');
window.setBookmarked(true);
assert.strictEqual(all['address-bookmark'].getAttribute('aria-pressed'), 'true', 'bookmarked star pressed');
all['address-bookmark'].dispatch('click');
assert.strictEqual(all['bookmark-save-panel'].hidden, false, 'clicking filled star opens edit bar');
all['bookmark-save-remove'].dispatch('click');
assert.ok(messages.slice(-2).some(m => m.action === 'bookmark.remove'), 'Remove button sends bookmark.remove');

all['search-engine-select'].value = 'brave';
all['search-engine-select'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_search_engine', value: 'brave' }, 'search engine selector sends prefs.set_search_engine');

window.setTabs([
  { id: 1, url: 'https://example.com/', title: 'Example Domain', active: true, sleeping: false, loading: false },
  { id: 2, url: 'https://rust-lang.org/', title: '', active: false, sleeping: false, loading: true }
]);
assert.strictEqual(all['tab-items'].children[0].querySelector('.tab-label').textContent, 'Example Domain', 'real page title used on tab');
assert.strictEqual(all['tab-items'].children[1].querySelector('.tab-label').textContent, 'rust-lang.org', 'hostname fallback when title is empty');

all['tab-items'].children[0].dispatch('contextmenu');
assert.strictEqual(all['tab-menu-panel'].hidden, false, 'contextmenu opens dedicated tab menu panel');
assert.strictEqual(cmdPanel.hidden, true, 'contextmenu does not open command palette');
all['tab-menu-close-others'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'close_others', value: '1' }, 'tab menu executes close_others for clicked tab');

// Pulse Shield, Sounds, New-tab links, Downloads, and Bookmark Importer.
window.setShield({ enabled: true, tab_blocked: 7, total_blocked: 21, rules: 130 });
assert.ok(all['shield-count'].textContent.includes('7'), 'shield badge shows tab blocked count');
assert.ok(all['shield-summary'].textContent.includes('21 total'), 'shield summary shows total blocked count');
all['shield-badge'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_shield', value: 'false' }, 'clicking shield badge disables shield');

all['sounds-toggle'].checked = true;
all['sounds-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_sounds', value: 'true' }, 'sounds toggle sends prefs.set_sounds');
all['new-tab-links-toggle'].checked = true;
all['new-tab-links-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_new_tab_links', value: 'true' }, 'new-tab links toggle sends prefs.set_new_tab_links');
all['downloads-toggle'].checked = true;
all['downloads-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_downloads', value: 'true' }, 'downloads toggle sends prefs.set_downloads');

window.setPreferences({
  preset: 'pulse-crimson',
  layout: 'sidebar',
  writable: true,
  importers: [{ id: 'opera-gx', label: 'Opera GX' }]
});
assert.strictEqual(all['importer-row'].children.length, 1, 'importer row renders detected browser button');
all['importer-row'].children[0].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'bookmarks.import', value: 'opera-gx' }, 'clicking import button sends bookmarks.import');
all['import-html'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'bookmarks.import_html', value: '' }, 'clicking import-html sends bookmarks.import_html');

// Find in page (Ctrl+F), Downloads (Ctrl+J), Private tab (Ctrl+Shift+N), Site Permissions, and Pinned/Private/Audible tabs.
const panelIpcBeforeFind = messages.filter(m => m.action === 'panel.set').map(m => m.value).length;
key({ key: 'f', ctrlKey: true });
assert.strictEqual(all['find-panel'].hidden, false, 'Ctrl+F opens find panel');
assert.strictEqual(messages.filter(m => m.action === 'panel.set').at(-1).value, 'compact', 'Ctrl+F requests compact native panel height');
window.setFindCounts({ active: 1, total: 5 });
assert.strictEqual(all['find-counts'].textContent, '2 / 5', 'find counts formatted');
key({ key: 'j', ctrlKey: true });
assert.strictEqual(all['find-panel'].hidden, true, 'switching to downloads hides find panel');
assert.strictEqual(all['downloads-panel'].hidden, false, 'Ctrl+J opens downloads panel');
assert.deepStrictEqual(
  messages.filter(m => m.action === 'panel.set').map(m => m.value).slice(panelIpcBeforeFind),
  ['compact', 'open'],
  'switching find -> downloads transitions compact -> open with no closed'
);
window.setDownloads([{ id: 7, filename: 'setup.exe', path: 'C:\\Downloads\\setup.exe', status: 'completed' }]);
assert.strictEqual(all['downloads-list'].children.length, 1, 'downloads list renders item');
assert.strictEqual(all['downloads-empty'].hidden, true, 'downloads empty hidden');
key({ key: 'Escape' });

key({ key: 'N', ctrlKey: true, shiftKey: true });
assert.strictEqual(messages.at(-1).action, 'add_private', 'Ctrl+Shift+N sends add_private');

window.setSitePermissions({ origin: 'https://meet.example', grants: ['microphone'], writable: true, error: '' });
assert.strictEqual(all['perm-microphone'].checked, true, 'mic grant reflected');
assert.strictEqual(all['perm-camera'].checked, false, 'camera default denied');
all['perm-camera'].checked = true;
all['perm-camera'].dispatch('change');
assert.deepStrictEqual(JSON.parse(messages.at(-1).value), { permission: 'camera', allowed: true }, 'site_perm.set sent for camera');

window.setTabs([
  { id: 10, url: 'https://meet.example/', title: 'Meet', active: true, sleeping: false, loading: false, pinned: true, private: true, audible: true, muted: false }
]);
const pTab = all['tab-items'].children[0];
assert.strictEqual(pTab.classList.contains('is-pinned'), true, 'pinned class applied');
assert.strictEqual(pTab.classList.contains('is-private'), true, 'private class applied');
const muteBtn = pTab.querySelector('.tab-audio');
assert.ok(muteBtn, 'audio button rendered on audible tab');
muteBtn.dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'tab.toggle_mute', value: '10' }, 'clicking audio button toggles mute');

window.togglePanelFromNative('find');
assert.strictEqual(all['find-panel'].hidden, false, 'native accelerator hook toggles find panel');

assert.strictEqual(typeof window.setCustomizeTab, 'function', 'setCustomizeTab helper exposed');
window.setCustomizeTab('shield');

window.setPreferences({
  preset: 'pulse-crimson',
  layout: 'top',
  writable: true
});
assert.strictEqual(body.dataset.layout, 'top', 'back to top layout for drawer tests');
const drawerMsgsBefore = messages.length;
all['history-button'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.set', value: 'history' }, 'Top mode history opens right drawer');
assert.strictEqual(all['history-button'].getAttribute('aria-expanded'), 'true', 'history button aria-expanded true for drawer');
all['downloads-button'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.set', value: 'downloads' }, 'Top mode downloads switches right drawer');
assert.strictEqual(all['history-button'].getAttribute('aria-expanded'), 'false', 'history aria-expanded false after switch');
assert.strictEqual(all['downloads-button'].getAttribute('aria-expanded'), 'true', 'downloads aria-expanded true');
key({ key: 'Escape' });
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.set', value: '' }, 'Escape on chrome closes right drawer');
assert.strictEqual(all['downloads-button'].getAttribute('aria-expanded'), 'false', 'downloads aria-expanded false after Escape');
assert.ok(messages.length > drawerMsgsBefore, 'drawer IPC emitted');

// Re-check sidebar toggle after switching back.
all['sidebar-toggle'].checked = true;
all['sidebar-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_layout', value: 'sidebar' }, 'toggling sidebar sends prefs.set_layout');
all['sidebar-toggle'].checked = false;
all['sidebar-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_layout', value: 'top' }, 'toggling sidebar back sends top');

all['win-minimize'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'window.minimize', value: '' }, 'minimize sends window.minimize');
all['win-maximize'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'window.toggle_maximize', value: '' }, 'maximize sends window.toggle_maximize');
all['win-close'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'window.close', value: '' }, 'close sends window.close');
all['titlebar-drag'].dispatch('mousedown', { button: 0, detail: 1 });
assert.deepStrictEqual(messages.at(-1), { action: 'window.drag', value: '' }, 'single mousedown on drag region sends window.drag');
all['titlebar-drag'].dispatch('dblclick');
assert.deepStrictEqual(messages.at(-1), { action: 'window.toggle_maximize', value: '' }, 'dblclick on drag region toggles maximize');
window.setWindowMaximized(true);
assert.strictEqual(body.dataset.maximized, 'true', 'setWindowMaximized updates dataset');

key({ key: 'F4', ctrlKey: true });
assert.deepStrictEqual(messages.at(-1), { action: 'close', value: '10' }, 'Ctrl+F4 closes active tab');

all['downloads-button'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.set', value: 'downloads' }, 'downloads button opens right drawer in top mode');
assert.strictEqual(all['downloads-button'].getAttribute('aria-expanded'), 'true', 'downloads aria-expanded true');
key({ key: 'Escape' });
assert.deepStrictEqual(messages.at(-1), { action: 'drawer.set', value: '' }, 'Escape closes downloads drawer');
assert.strictEqual(document.activeElement, all['downloads-button'], 'Escape returns focus to downloads button');

all['tracking-select'].value = 'strict';
all['tracking-select'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_tracking_prevention', value: 'strict' }, 'tracking select sends prefs.set_tracking_prevention');
all['https-first-toggle'].checked = false;
all['https-first-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_https_first', value: 'false' }, 'https-first toggle sends prefs.set_https_first');
all['clear-exit-toggle'].checked = true;
all['clear-exit-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_clear_cookies_on_exit', value: 'true' }, 'clear-exit toggle sends prefs.set_clear_cookies_on_exit');
all['clear-site-data'].dispatch('click');
assert.deepStrictEqual(messages.at(-1), { action: 'privacy.clear_site_data', value: '' }, 'clear-site-data sends privacy.clear_site_data');

all['bookmarks-bar-toggle'].checked = true;
all['bookmarks-bar-toggle'].dispatch('change');
assert.deepStrictEqual(messages.at(-1), { action: 'prefs.set_bookmarks_bar', value: 'true' }, 'bookmarks bar toggle sends prefs.set_bookmarks_bar');

key({ key: 'F11' });
assert.deepStrictEqual(messages.at(-1), { action: 'window.toggle_fullscreen', value: '' }, 'F11 toggles fullscreen');
key({ key: 'F12' });
assert.deepStrictEqual(messages.at(-1), { action: 'page.devtools', value: '' }, 'F12 opens DevTools');
key({ key: 'B', ctrlKey: true, shiftKey: true });
assert.strictEqual(messages.at(-1).action, 'prefs.set_bookmarks_bar', 'Ctrl+Shift+B toggles bookmarks bar');

window.setTabs([
  { id: 10, url: 'https://meet.example/', title: 'Meet', active: true, favicon: 'data:image/png;base64,AAAA' }
]);
all['address'].value = 'meet';
all['address'].dispatch('input');
assert.strictEqual(all['omnibox-panel'].hidden, false, 'typing in address bar opens omnibox suggestions');
assert.ok(all['omnibox-list'].children.length >= 1, 'omnibox renders matching suggestion');
const enterEv = all['address'].dispatch('keydown', { key: 'Enter' });
assert.strictEqual(enterEv.defaultPrevented, false, 'Enter without ArrowDown must not hijack form submit');
all['address'].dispatch('keydown', { key: 'Escape' });
assert.strictEqual(all['omnibox-panel'].hidden, true, 'Escape closes omnibox');

// Switching tab / forced setAddress closes open omnibox and collapses native panel.
all['address'].value = 'meet';
all['address'].dispatch('input');
assert.strictEqual(all['omnibox-panel'].hidden, false, 'omnibox opens before setAddress');
window.setAddress('https://example.com/', true);
assert.strictEqual(all['omnibox-panel'].hidden, true, 'forced setAddress closes omnibox');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'closed' }, 'forced setAddress collapses native panel');

// Blurring address closes omnibox, collapses native panel, and clears dirty state.
all['address'].value = 'meet';
all['address'].dispatch('input');
assert.strictEqual(all['omnibox-panel'].hidden, false, 'omnibox opens before blur');
document.activeElement = document.body;
all['address'].dispatch('blur');
assert.strictEqual(all['omnibox-panel'].hidden, true, 'blur closes omnibox');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'closed' }, 'blur collapses native panel');
window.setAddress('https://next.example/', false);
assert.strictEqual(all['address'].value, 'https://next.example/', 'blur clears dirty flag so navigation updates address');

// dismissTransientPanels closes open omnibox and tab-menu cleanly.
all['address'].value = 'meet';
all['address'].dispatch('input');
assert.strictEqual(all['omnibox-panel'].hidden, false, 'omnibox opens before dismissTransientPanels');
window.dismissTransientPanels();
assert.strictEqual(all['omnibox-panel'].hidden, true, 'dismissTransientPanels closes omnibox');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'closed' }, 'dismissTransientPanels collapses native panel');

// Speed Dial Add Shortcut bar opens compact, submits IPC payload, and collapses cleanly.
window.openShortcutAdd();
assert.strictEqual(all['shortcut-add-panel'].hidden, false, 'openShortcutAdd reveals shortcut bar');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'compact' }, 'openShortcutAdd requests compact panel height');
all['shortcut-add-url'].value = 'youtube.com';
all['shortcut-add-title'].value = 'YouTube';
all['shortcut-add-form'].dispatch('submit');
assert.strictEqual(all['shortcut-add-panel'].hidden, true, 'submitting shortcut bar closes it');
assert.deepStrictEqual(
  messages.findLast(m => m.action === 'shortcut.add'),
  { action: 'shortcut.add', value: JSON.stringify({ url: 'youtube.com', title: 'YouTube' }) },
  'shortcut bar sends shortcut.add payload'
);
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'closed' }, 'submitting shortcut bar collapses native panel');

// Drawer surface (/drawer) verification in an isolated VM context.
{
  const dBody = new El('body');
  const dRoot = new El('html');
  dRoot.style = { vars: {}, setProperty(k, v) { this.vars[k] = v; } };
  const dAll = {};
  for (const id of ids) {
    const tag = id === 'address' || id === 'command-input' || id === 'find-input' || id === 'bookmark-save-title' || id === 'bookmark-save-folder' || id === 'accent-picker' || id === 'glow-toggle' || id === 'density-toggle' || id === 'sidebar-toggle' || id === 'bookmarks-bar-toggle' || id === 'shield-toggle' || id === 'sounds-toggle' || id === 'new-tab-links-toggle' || id === 'downloads-toggle' || id === 'https-first-toggle' || id === 'clear-exit-toggle' || id.startsWith('perm-')
      ? 'input'
      : id === 'address-form' ? 'form'
      : id === 'sleep-select' || id === 'search-engine-select' || id === 'tracking-select' ? 'select'
      : id.endsWith('-list') ? 'ul' : 'button';
    dAll[id] = new El(tag, id);
    dBody.append(dAll[id]);
  }
  const dMessages = [];
  const dWin = {
    location: { pathname: '/drawer' },
    innerWidth: 360,
    ipc: { postMessage: raw => dMessages.push(JSON.parse(raw)) },
    setTimeout,
    clearTimeout
  };
  const dDoc = {
    activeElement: dBody,
    body: dBody,
    documentElement: dRoot,
    getElementById: id => dAll[id] || null,
    createElement: tag => new El(tag),
    querySelectorAll: sel => dBody.querySelectorAll(sel),
    addEventListener: (type, fn) => dBody.addEventListener(type, fn)
  };
  const dCtx = vm.createContext({ window: dWin, document: dDoc, console, setTimeout, clearTimeout });
  vm.runInContext(src, dCtx);
  assert.strictEqual(dBody.dataset.surface, 'drawer', 'drawer surface dataset set');
  assert.deepStrictEqual(dMessages[0], { action: 'drawer.ready', value: '' }, 'drawer sends drawer.ready on boot');
  dWin.setDrawerPanel('history', 380);
  assert.strictEqual(dAll['history-panel'].hidden, false, 'drawer shows history panel');
  assert.strictEqual(dAll['downloads-panel'].hidden, true, 'drawer hides downloads panel');
  const dMsgsBeforeShortcuts = dMessages.length;
  dBody.dispatch('keydown', { key: 'h', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'drawer.set', value: '' }, 'Ctrl+H inside history drawer closes drawer');
  dWin.setDrawerPanel('history', 380);
  dBody.dispatch('keydown', { key: 'j', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'drawer.set', value: 'downloads' }, 'Ctrl+J inside history drawer switches to downloads drawer');
  dBody.dispatch('keydown', { key: 'k', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'chrome.toggle_panel', value: 'command' }, 'Ctrl+K inside drawer forwards to chrome');
  assert.strictEqual(
    dMessages.slice(dMsgsBeforeShortcuts).some(m => m.action === 'panel.set'),
    false,
    'drawer shortcuts must never send panel.set'
  );
  dBody.dispatch('keydown', { key: 'l', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'chrome.focus_address', value: '' }, 'Ctrl+L inside drawer focuses address bar');
  dBody.dispatch('keydown', { key: 'w', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'tab.close_active', value: '' }, 'Ctrl+W inside drawer closes active tab');
  dAll['drawer-resizer'].dispatch('keydown', { key: 'ArrowLeft' });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'drawer.resize_end', value: '404' }, 'ArrowLeft widens drawer by 24px');
  dAll['drawer-resizer'].dispatch('dblclick');
  assert.deepStrictEqual(dMessages.at(-1), { action: 'drawer.resize_end', value: '360' }, 'dblclick resets drawer to 360px');
  dWin.setDrawerPanel('bookmarks', 360);
  assert.strictEqual(dAll['bookmarks-manager-panel'].hidden, false, 'drawer opens bookmarks manager panel');
  dBody.dispatch('keydown', { key: 'Escape', ctrlKey: false, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(dMessages.at(-1), { action: 'drawer.set', value: '' }, 'Escape on drawer closes it');
}

// Titlebar surface (/titlebar) verification in an isolated VM context.
{
  const tBody = new El('body');
  const tRoot = new El('html');
  tRoot.style = { vars: {}, setProperty(k, v) { this.vars[k] = v; } };
  const tAll = {};
  for (const id of ids) {
    const tag = id === 'address' || id === 'command-input' || id === 'find-input' || id === 'bookmark-save-title' || id === 'bookmark-save-folder' || id === 'accent-picker' || id === 'glow-toggle' || id === 'density-toggle' || id === 'sidebar-toggle' || id === 'bookmarks-bar-toggle' || id === 'shield-toggle' || id === 'sounds-toggle' || id === 'new-tab-links-toggle' || id === 'downloads-toggle' || id === 'https-first-toggle' || id === 'clear-exit-toggle' || id.startsWith('perm-')
      ? 'input'
      : id === 'address-form' ? 'form'
      : id === 'sleep-select' || id === 'search-engine-select' || id === 'tracking-select' ? 'select'
      : id.endsWith('-list') ? 'ul' : 'button';
    tAll[id] = new El(tag, id);
    tBody.append(tAll[id]);
  }
  const tMessages = [];
  const tWin = {
    location: { pathname: '/titlebar' },
    innerWidth: 1200,
    ipc: { postMessage: raw => tMessages.push(JSON.parse(raw)) },
    setTimeout,
    clearTimeout
  };
  const tDoc = {
    activeElement: tBody,
    body: tBody,
    documentElement: tRoot,
    getElementById: id => tAll[id] || null,
    createElement: tag => new El(tag),
    querySelectorAll: sel => tBody.querySelectorAll(sel),
    addEventListener: (type, fn) => tBody.addEventListener(type, fn)
  };
  const tCtx = vm.createContext({ window: tWin, document: tDoc, console, setTimeout, clearTimeout });
  vm.runInContext(src, tCtx);
  assert.strictEqual(tBody.dataset.surface, 'titlebar', 'titlebar surface dataset set');
  assert.deepStrictEqual(tMessages[0], { action: 'titlebar.ready', value: '' }, 'titlebar sends titlebar.ready on boot');
  tWin.setTitlebarText('GitHub');
  assert.strictEqual(tAll['titlebar-page-title'].textContent, 'GitHub', 'titlebar updates page title');
  tWin.setTitlebarText('');
  assert.strictEqual(tAll['titlebar-page-title'].textContent, '', 'titlebar clears page title on start page');
  const tMsgsBeforeShortcuts = tMessages.length;
  tBody.dispatch('keydown', { key: 'l', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(tMessages.at(-1), { action: 'chrome.focus_address', value: '' }, 'Ctrl+L inside titlebar focuses address bar');
  tBody.dispatch('keydown', { key: 'k', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(tMessages.at(-1), { action: 'chrome.toggle_panel', value: 'command' }, 'Ctrl+K inside titlebar forwards to chrome');
  tBody.dispatch('keydown', { key: 'w', ctrlKey: true, altKey: false, metaKey: false, shiftKey: false });
  assert.deepStrictEqual(tMessages.at(-1), { action: 'tab.close_active', value: '' }, 'Ctrl+W inside titlebar closes active tab');
  assert.strictEqual(
    tMessages.slice(tMsgsBeforeShortcuts).some(m => m.action === 'panel.set'),
    false,
    'titlebar shortcuts must never send panel.set'
  );
}

// In-chrome permission prompt bar verification.
window.showPermissionPrompt({ origin: 'https://x.com', permission: 'camera', label: 'Camera' });
assert.strictEqual(all['permission-prompt-panel'].hidden, false, 'permission prompt opens');
assert.strictEqual(all['perm-prompt-text'].textContent, 'x.com wants to use your Camera', 'permission prompt shows host and permission');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'compact' }, 'permission prompt requests compact panel');
all['perm-prompt-allow'].dispatch('click');
assert.strictEqual(all['permission-prompt-panel'].hidden, true, 'Allow hides permission prompt');
assert.deepStrictEqual(
  messages.findLast(m => m.action === 'site_perm.respond'),
  { action: 'site_perm.respond', value: JSON.stringify({ origin: 'https://x.com', permission: 'camera', allowed: true, reload: false }) },
  'Allow sends site_perm.respond allowed=true'
);
window.showPermissionPrompt({ origin: 'https://x.com', permission: 'microphone', label: 'Microphone' });
all['perm-prompt-block'].dispatch('click');
assert.deepStrictEqual(
  messages.findLast(m => m.action === 'site_perm.respond'),
  { action: 'site_perm.respond', value: JSON.stringify({ origin: 'https://x.com', permission: 'microphone', allowed: false, reload: false }) },
  'Block sends site_perm.respond allowed=false'
);

// One-click global download prompt verification.
window.showDownloadPrompt({ filename: 'model.glb', url: 'https://example.com/model.glb' });
assert.strictEqual(all['permission-prompt-panel'].hidden, false, 'download prompt opens');
assert.strictEqual(all['perm-prompt-allow-reload'].hidden, true, 'download prompt hides Allow & reload');
assert.strictEqual(all['perm-prompt-allow'].textContent, 'Allow downloads (always)', 'download prompt labels global allow button');
all['perm-prompt-allow'].dispatch('click');
assert.strictEqual(all['permission-prompt-panel'].hidden, true, 'Allow downloads hides prompt');
assert.deepStrictEqual(
  messages.findLast(m => m.action === 'downloads.allow_global'),
  { action: 'downloads.allow_global', value: 'https://example.com/model.glb' },
  'Allow downloads sends downloads.allow_global with URL'
);

// Opera GX-style bookmarks bar & nested folder dropdown verification.
window.setBookmarks([
  { url: 'https://root.example.com/', title: 'Root Link' },
  { url: 'https://imp.example.com/', title: 'Top Imported', folder: 'Importado' },
  { url: 'https://chrome.example.com/', title: 'Chrome Site', folder: 'Importado/De Google Chrome' },
  { url: 'https://ff.example.com/', title: 'Firefox Site', folder: 'Importado/Mozilla Firefox' }
]);
// 1. Top mode uses native floating popup (`bookmark_menu.open`), never expanding chrome with panel.set 'menu'.
window.setBookmarks([
  { url: 'https://root.example.com/', title: 'Root Link' },
  { url: 'https://imp.example.com/', title: 'Top Imported', folder: 'Importado' },
  { url: 'https://chrome.example.com/', title: 'Chrome Site', folder: 'Importado/De Google Chrome' },
  { url: 'https://ff.example.com/', title: 'Firefox Site', folder: 'Importado/Mozilla Firefox' },
  { url: 'https://other.example.com/', title: 'Other Site', folder: 'Otros' }
]);
window.setPreferences({ preset: 'pulse-crimson', layout: 'top', show_bookmarks_bar: true, writable: true });
const topPanelSetCount = messages.filter(m => m.action === 'panel.set').length;
const topFolderChips = all['bookmarks-list'].querySelectorAll('.bookmark-folder-chip');
assert.strictEqual(topFolderChips.length, 2, 'root bar renders Importado and Otros folder chips');
const openCountBeforeHover = messages.filter(m => m.action === 'bookmark_menu.open').length;
topFolderChips[1].dispatch('mouseenter');
assert.strictEqual(messages.filter(m => m.action === 'bookmark_menu.open').length, openCountBeforeHover, 'hover when closed does not open folder');
topFolderChips[0].dispatch('click');
assert.strictEqual(messages.filter(m => m.action === 'panel.set').length, topPanelSetCount, 'Top mode folder click must not send panel.set');
const openMsg = messages.findLast(m => m.action === 'bookmark_menu.open');
assert.ok(openMsg, 'Top mode folder click sends bookmark_menu.open');
assert.strictEqual(JSON.parse(openMsg.value).path, 'Importado', 'bookmark_menu.open targets Importado');
assert.strictEqual(all['bookmark-menu-panel'].hidden, true, 'Top mode keeps inline bookmark-menu-panel hidden');
topFolderChips[1].dispatch('mouseenter');
const hoverSwitchMsg = messages.findLast(m => m.action === 'bookmark_menu.open');
assert.strictEqual(JSON.parse(hoverSwitchMsg.value).path, 'Otros', 'hovering another folder while open switches popup immediately');
window.syncBookmarkMenuClosed();
const openCountBeforeReopen = messages.filter(m => m.action === 'bookmark_menu.open').length;
topFolderChips[1].dispatch('click');
assert.strictEqual(messages.filter(m => m.action === 'bookmark_menu.open').length, openCountBeforeReopen + 1, 'single click reopens folder immediately after close');
window.syncBookmarkMenuClosed();

// Restore single-folder list for Sidebar assertions below.
window.setBookmarks([
  { url: 'https://root.example.com/', title: 'Root Link' },
  { url: 'https://imp.example.com/', title: 'Top Imported', folder: 'Importado' },
  { url: 'https://chrome.example.com/', title: 'Chrome Site', folder: 'Importado/De Google Chrome' },
  { url: 'https://ff.example.com/', title: 'Firefox Site', folder: 'Importado/Mozilla Firefox' }
]);

// 2. Sidebar mode keeps inline bookmark-menu-panel with nested drill-down.
window.setPreferences({ preset: 'pulse-crimson', layout: 'sidebar', show_bookmarks_bar: true, writable: true });
const rootFolderChips = all['bookmarks-list'].querySelectorAll('.bookmark-folder-chip');
assert.strictEqual(rootFolderChips.length, 1, 'root bar renders single Importado folder chip');
assert.strictEqual(rootFolderChips[0].dataset.folderName, 'Importado', 'folder chip matches root folder name');
rootFolderChips[0].dispatch('click');
assert.strictEqual(all['bookmark-menu-panel'].hidden, false, 'clicking folder opens bookmark-menu-panel in sidebar mode');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'menu' }, 'sidebar folder dropdown requests menu panel mode');
assert.strictEqual(all['bookmarks-list'].querySelectorAll('.bookmark-folder-chip').length, 1, 'root bookmarks bar stays intact when folder opens');
assert.strictEqual(all['bookmark-menu-title'].textContent, 'Importado', 'dropdown shows root folder title');
assert.strictEqual(all['bookmark-menu-back'].hidden, true, 'back button hidden at root folder');
const subFolderBtn = all['bookmark-menu-list'].querySelectorAll('.bm-dropdown-main')[0];
assert.strictEqual(subFolderBtn.getAttribute('aria-label'), 'Open folder De Google Chrome', 'nested subfolder appears in dropdown');
subFolderBtn.dispatch('click');
assert.strictEqual(all['bookmark-menu-title'].textContent, 'De Google Chrome', 'drilling down updates dropdown title');
assert.strictEqual(all['bookmark-menu-back'].hidden, false, 'back button visible inside nested folder');
all['bookmark-menu-back'].dispatch('click');
assert.strictEqual(all['bookmark-menu-title'].textContent, 'Importado', 'back button returns to parent folder');
key({ key: 'Escape' });
assert.strictEqual(all['bookmark-menu-panel'].hidden, true, 'Escape closes bookmark dropdown');
assert.deepStrictEqual(messages.filter(m => m.action === 'panel.set').at(-1), { action: 'panel.set', value: 'closed' }, 'Escape sends panel.set closed');

console.log('PASS: panel exclusivity, IPC transitions, ARIA, Escape and focus');
