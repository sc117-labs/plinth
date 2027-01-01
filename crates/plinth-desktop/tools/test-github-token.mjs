// Settings → Network: the optional GitHub token for engine updates (issue #762). Saved token, environment token,
// anonymous source, Linux without saving, the /rate_limit result (including a 401 fallback) and the engine update
// rate-limit notice are rendered from the real modules with a synthetic DOM and in-memory backend. No request,
// no real credential and no real token is used.
// Run: node --test tools/test-github-token.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
const js = (name) => new URL('../ui/js/' + name, import.meta.url).href;
const TOKEN_URL = 'https://github.com/settings/personal-access-tokens/new';
const FAKE_TOKEN = 'github_pat_FAKE_ui_token_0123456789';

globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = () => 1;
globalThis.clearTimeout = () => {};
globalThis.setInterval = () => 1;
globalThis.clearInterval = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
globalThis.CSS = { escape: (s) => String(s).replace(/["\\]/g, '\\$&') };
globalThis.location = { hash: '#/settings' };

function fakeEl(extra = {}) {
  const node = {
    classList: { add() {}, remove() {}, contains: () => false, toggle() {} },
    style: { setProperty() {} }, dataset: {}, children: [], offsetWidth: 0, open: false, isConnected: true,
    append() {}, remove() {}, animate: () => ({ finished: Promise.resolve(), cancel() {} }),
    addEventListener() {}, setAttribute() {}, getAttribute: () => null, removeAttribute() {},
    querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
    focus() {}, select() {}, matches: () => false, showPopover() {}, hidePopover() {}, showModal() { node.open = true; }, close() { node.open = false; }, getBoundingClientRect: () => ({ height: 100, top: 0, left: 0 }),
    replaceChildren() {}, replaceWith() {}, textContent: '', innerHTML: '', getAnimations: () => [],
    ...extra,
  };
  return node;
}

const toasts = [];
const toastHost = fakeEl({ id: 'toasts' });
toastHost.append = (el) => { toasts.push(el.innerHTML); };
const project = fakeEl({ id: 'settings-project', open: false });
const projectBody = fakeEl({ id: 'project-body' });
const main = { scrollTop: 0 };
const settingsView = fakeEl({ id: 'settings-view' });
const navButtons = [
  { dataset: { group: 'updates' }, attrs: new Map(), setAttribute(k, v) { this.attrs.set(k, v); }, removeAttribute(k) { this.attrs.delete(k); } },
  { dataset: { group: 'network' }, attrs: new Map(), setAttribute(k, v) { this.attrs.set(k, v); }, removeAttribute(k) { this.attrs.delete(k); } },
];
settingsView.querySelectorAll = (s) => (s === '.preferences-nav button' ? navButtons : s === '.preferences-group' ? [netDetails] : []);
const netDetails = fakeEl({ id: 'settings-network', hidden: true });
const tokenInput = { value: '' };
let tokenField = fakeEl({ id: 'f-gh-token' });
tokenField.scrollIntoView = (opts) => { tokenField.scrolled = opts; };
const focused = [];
tokenInput.focus = () => focused.push('input');
const editButton = { focus: () => focused.push('edit') };
tokenField.querySelector = () => editButton;
const getById = new Map();
globalThis.document = {
  documentElement: { lang: 'en', dataset: {}, style: { setProperty() {} } },
  hidden: false, activeElement: null,
  addEventListener() {},
  querySelector: (s) => {
    if (s === '[data-view=settings]') return settingsView;
    if (s === '#toasts') return toastHost;
    if (s === '#main') return main;
    if (s === '#project-body') return projectBody;
    if (s === '#settings-project') return project;
    if (s === '#dlg-confirm') return confirmDlg;
    if (s === '#dc-t') return dcT;
    if (s === '#dc-body') return dcBody;
    if (s === '#dc-ok') return dcOk;
    if (s === '#dc-cancel') return dcCancel;
    return null;
  },
  querySelectorAll: () => [],
  createElement: () => fakeEl(),
  body: fakeEl(),
  getElementById: (id) => (getById.has(id) ? getById.get(id) : null),
};

const confirmListeners = [];
const confirmDlg = fakeEl({ id: 'dlg-confirm', returnValue: '', textContent: 'confirm' });
confirmDlg.addEventListener = (ev, fn) => { if (ev === 'close') confirmListeners.push(fn); };
confirmDlg.close = (value) => { confirmDlg.open = false; confirmDlg.returnValue = value ?? ''; for (const fn of confirmListeners.splice(0)) fn(); };
const dcT = fakeEl(); const dcBody = fakeEl(); const dcOk = fakeEl(); const dcCancel = fakeEl();

const calls = [];
let tokenTestResult = null;
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req || {};
      calls.push([cmd, structuredClone(req)]);
      if (cmd === 'github_token_save') return { saved: true, source: 'saved', can_save: true, token_page: TOKEN_URL };
      if (cmd === 'github_token_remove') return { saved: false, source: 'anonymous', can_save: true, token_page: TOKEN_URL };
      if (cmd === 'github_token_test') {
        if (tokenTestResult === 'throw') throw new Error('synthetic failure');
        return structuredClone(tokenTestResult);
      }
      return {};
    },
  },
  event: { listen: async () => () => {} },
};

const I = await import(js('i18n.js'));
I.setCatalogs({ en, 'zh-CN': zh });
I.setLanguage('en');
const store = await import(js('store.js'));
const settings = await import(js('screens/settings.js'));
const engupd = await import(js('engupd.js'));
const util = await import(js('util.js'));
const { S } = store;
const settle = async () => { for (let i = 0; i < 8; i++) await new Promise((r) => setImmediate(r)); };
const html = () => settingsView.innerHTML;
const fieldHtml = () => (html().match(/<div class="field key-field" id="f-gh-token"[\s\S]*?(?=<div class="field key-field" id="f-(?:hf|ms)-token"|<p class="t-meta" id="s-dl-note")/) || [''])[0];

function setupToken(gt = {}) {
  S.settings = {
    github_token: { saved: false, source: 'anonymous', can_save: true, token_page: TOKEN_URL, ...gt },
    endpoints: [], mirrors: [], modelscope_endpoints: [], downloads: {}, api: {},
  };
  S.engUpd = null;
  calls.length = 0;
  toasts.length = 0;
  settings.render();
}

test('Windows: an unsaved token shows the masked input, the fine-grained-only hint, the create link and the current source', async () => {
  setupToken({});
  await settle();
  const f = fieldHtml();
  assert.match(f, /id="s-gh-token"[^>]*type="password"/, f);
  assert.match(f, /data-action="ghtok-save"/);
  assert.match(f, /data-action="ghtok-test"/);
  assert.match(f, new RegExp(`data-action="ghtok-open-page" data-url="${TOKEN_URL.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}"`));
  assert.match(f, /data-github-token-source="anonymous"/);
  assert.ok(f.includes(I.t('settings.github_token_source.anonymous')));
  assert.ok(f.includes(en['settings.github_token_hint']));
  assert.match(en['settings.github_token_hint'], /fine-grained token with no permissions/);
  assert.match(zh['settings.github_token_hint'], /细粒度令牌/);
  assert.match(f, /data-github-token-can-save="true"/, f);
  assert.ok(!html().includes('id="s-gh-token-box"'), 'unsaved token has no saved mask');
});

test('Windows: a saved token is masked and never returned to the page; Replace and Remove are offered', async () => {
  setupToken({ saved: true, source: 'saved' });
  await settle();
  const f = fieldHtml();
  assert.match(f, /id="s-gh-token-box"/);
  assert.match(f, /data-action="ghtok-edit"/);
  assert.match(f, /data-action="ghtok-remove"/);
  assert.match(f, /data-github-token-source="saved"/);
  assert.ok(!html().includes('id="s-gh-token"'), 'no input when the token is saved');
  assert.ok(!html().includes(FAKE_TOKEN), 'no token value on the page');
  assert.ok(f.includes(en['settings.github_token_source.saved']) && f.includes(en['settings.github_token_hint']));
});

test('Windows: saving clears the draft, stores no value in the page and asks the backend command', async () => {
  setupToken({});
  await settle();
  getById.set('s-gh-token', tokenInput);
  tokenInput.value = `  ${FAKE_TOKEN}  `;
  const btn = fakeEl();
  await settings.actions['ghtok-save'](btn);
  await settle();
  assert.deepEqual(calls.filter(([c]) => c === 'github_token_save').map(([, r]) => r), [{ token: FAKE_TOKEN.trim() }]);
  assert.equal(S.settings.github_token.saved, true);
  assert.equal(S.settings.github_token.source, 'saved');
  assert.ok(!html().includes(FAKE_TOKEN), 'the saved token disappeared from the page');
  assert.ok(!toasts.join(' ').includes(FAKE_TOKEN), 'the toast never includes the token');
  assert.match(toasts.at(-1) || '', /GitHub token saved/);
  assert.match(fieldHtml(), /id="s-gh-token-box"/);
  getById.delete('s-gh-token');
});

test('Windows: an empty or spaced value is refused in the page before any command', async () => {
  setupToken({});
  await settle();
  getById.set('s-gh-token', tokenInput);
  for (const [v, key] of [['', 'settings.github_token_empty'], ['github_pat_FAKE with space', 'settings.github_token_bad_format']]) {
    tokenInput.value = v;
    calls.length = 0;
    await settings.actions['ghtok-save'](fakeEl());
    assert.equal(calls.length, 0, 'nothing reaches the backend');
    assert.ok(toasts.at(-1)?.includes(I.t(key)), `expected ${key}: ${toasts.at(-1)}`);
  }
  getById.delete('s-gh-token');
});

test('testing shows remaining requests, reset time and the source; a 401 token is reported with the anonymous quota', async () => {
  setupToken({ saved: true, source: 'saved' });
  await settle();
  const reset = 1893456000; // 2030-01-01T00:00:00Z
  tokenTestResult = { ok: true, source: 'saved', saved: true, can_save: true, token_page: TOKEN_URL, status: 200, token_invalid: false, anonymous_fallback: false, limit: 5000, remaining: 4999, reset_at: reset };
  await settings.actions['ghtok-test']();
  await settle();
  assert.equal(calls.filter(([c]) => c === 'github_token_test').length, 1);
  let f = fieldHtml();
  assert.match(f, /id="gh-token-test"[^>]*data-ok="true"[^>]*data-source="saved"[^>]*data-token-invalid="false"/);
  const expected = I.t('settings.github_token_result', { source: I.t('settings.github_token_source.saved'), remaining: 4999, limit: 5000, time: I.fmtDateTime(reset * 1000) });
  assert.ok(f.includes(expected), `${expected} not in ${f}`);
  assert.match(f, /4999/);
  assert.match(f, /5000/);

  // A rejected saved token: clear 401 wording plus the anonymous fallback quota.
  tokenTestResult = { ok: true, source: 'saved', saved: true, can_save: true, token_page: TOKEN_URL, status: 200, token_invalid: true, anonymous_fallback: true, limit: 60, remaining: 59, reset_at: reset };
  await settings.actions['ghtok-test']();
  await settle();
  f = fieldHtml();
  assert.match(f, /id="gh-token-test"[^>]*data-token-invalid="true"/);
  assert.ok(f.includes(I.t('settings.github_token_invalid')));
  const fallback = I.t('settings.github_token_fallback', { remaining: 59, limit: 60, time: I.fmtDateTime(reset * 1000) });
  assert.ok(f.includes(fallback), `${fallback} not in ${f}`);
  assert.ok(f.includes(I.t('settings.github_token_source.saved')), 'the source line still says the saved token was tried');

  // An unreachable test says so without a raw error string.
  tokenTestResult = { ok: false, source: 'saved', saved: true, can_save: true, token_page: TOKEN_URL, status: 0 };
  await settings.actions['ghtok-test']();
  await settle();
  assert.ok(fieldHtml().includes(I.t('settings.github_token_test_unreachable')));

  // Environment and anonymous sources are named too.
  setupToken({ saved: false, source: 'env' });
  await settle();
  tokenTestResult = { ok: true, source: 'env', saved: false, can_save: true, token_page: TOKEN_URL, status: 200, token_invalid: false, anonymous_fallback: false, limit: 5000, remaining: 5000, reset_at: reset };
  await settings.actions['ghtok-test']();
  await settle();
  assert.ok(fieldHtml().includes(I.t('settings.github_token_source.env')));
  assert.match(fieldHtml(), /data-source="env"/);
  tokenTestResult = { ok: true, source: 'anonymous', saved: false, can_save: true, token_page: TOKEN_URL, status: 200, token_invalid: false, anonymous_fallback: false, limit: 60, remaining: 60, reset_at: reset };
  setupToken({ saved: false, source: 'anonymous' });
  await settle();
  await settings.actions['ghtok-test']();
  await settle();
  assert.match(fieldHtml(), /data-source="anonymous"/);
  assert.ok(fieldHtml().includes(I.t('settings.github_token_result', { source: I.t('settings.github_token_source.anonymous'), remaining: 60, limit: 60, time: I.fmtDateTime(reset * 1000) })));
});

test('remove asks first, calls the backend and shows the environment/anonymous source afterwards', async () => {
  setupToken({ saved: true, source: 'saved' });
  await settle();
  confirmListeners.length = 0;
  const pending = settings.actions['ghtok-remove'](fakeEl());
  await settle();
  assert.ok(dcT.textContent.includes(I.t('settings.github_token_confirm_title')));
  assert.ok(dcBody.innerHTML.includes('GITHUB_TOKEN'));
  assert.ok(dcOk.textContent.includes(I.t('settings.github_token_remove')));
  dcOk.onclick();
  await pending;
  await settle();
  assert.equal(calls.filter(([c]) => c === 'github_token_remove').length, 1);
  assert.equal(S.settings.github_token.saved, false);
  assert.equal(S.settings.github_token.source, 'anonymous');
  assert.match(fieldHtml(), /id="s-gh-token"/, 'the empty input is back after removal');
  assert.ok(!html().includes(FAKE_TOKEN));
  assert.match(toasts.at(-1) || '', /GitHub token removed/);
});

test('Linux: saving is not offered; the card explains why, keeps the environment source and can still test', async () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    setupToken({ saved: false, source: 'env', can_save: false });
    await settle();
    const f = fieldHtml();
    assert.match(f, /data-github-token-can-save="false"/, f);
    assert.ok(f.includes(I.t('settings.github_token_linux')), lang);
    assert.ok(f.includes(lang === 'en' ? 'no secure credential store' : '没有安全凭据存储'));
    assert.match(f, /data-github-token-source="env"/);
    assert.ok(!f.includes('data-action="ghtok-save"'), 'no save button on Linux');
    assert.ok(!f.includes('data-action="ghtok-remove"'), 'no remove button on Linux');
    assert.ok(!f.includes('id="s-gh-token"'), 'no token input on Linux');
    assert.match(f, /data-action="ghtok-test"/, 'testing the active source is still offered');
    assert.match(f, /data-action="ghtok-open-page"/, 'the create-token page link is still offered');
  }
  I.setLanguage('en');

  tokenTestResult = { ok: true, source: 'anonymous', saved: false, can_save: false, token_page: TOKEN_URL, status: 200, token_invalid: false, anonymous_fallback: false, limit: 60, remaining: 59, reset_at: 1893456000 };
  setupToken({ saved: false, source: 'anonymous', can_save: false });
  await settle();
  await settings.actions['ghtok-test']();
  await settle();
  assert.match(fieldHtml(), /data-ok="true"[^>]*data-source="anonymous"/);
  getById.set('f-gh-token', tokenField);
  getById.set('s-gh-token', tokenInput);
  getById.set('settings-network', netDetails);
  focused.length = 0;
  settings.openGithubToken();
  assert.equal(netDetails.hidden, false, 'the Network section is shown');
  assert.equal(navButtons.find((b) => b.dataset.group === 'network').attrs.get('aria-current'), 'location');
  assert.ok(focused.includes('input'), 'the token input is focused');
  getById.clear();
});

test('the engine update card shows the reset time and the entry to add a token when the API is rate limited', () => {
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    const resetMs = Date.now() + 3600_000;
    S.engUpd = { checked_ms: Date.now(), engines: [], rate_limit: { reset_at: Math.floor(resetMs / 1000), reset_ms: resetMs, authenticated: false } };
    const card = engupd.engUpdCard();
    assert.match(card, /id="engupd-rate-limit"/, card);
    assert.match(card, /data-mode="anonymous"/);
    assert.match(card, /data-action="open-github-token"/);
    assert.ok(card.includes(I.t('engupd.rate_limit.title', { time: I.fmtDateTime(resetMs) })), lang);
    assert.ok(card.includes(I.t('engupd.rate_limit.anonymous')), lang);
    assert.ok(card.includes(I.t('engupd.rate_limit.action')), lang);
    S.engUpd.rate_limit.authenticated = true;
    const tokenCard = engupd.engUpdCard();
    assert.match(tokenCard, /data-mode="token"/);
    assert.ok(tokenCard.includes(I.t('engupd.rate_limit.token')), lang);
    // a secondary limit shows its own retry time instead of a primary quota reset, and is not presented as lifted by a token
    S.engUpd.rate_limit = { reset_at: Math.floor(resetMs / 1000), reset_ms: resetMs, authenticated: false, kind: 'secondary' };
    const secondaryCard = engupd.engUpdCard();
    assert.match(secondaryCard, /data-kind="secondary"/, lang);
    assert.ok(secondaryCard.includes(I.t('engupd.rate_limit.retry_title', { time: I.fmtDateTime(resetMs) })), lang);
    assert.ok(secondaryCard.includes(I.t('engupd.rate_limit.secondary_anonymous')), lang);
    assert.ok(!secondaryCard.includes(I.t('engupd.rate_limit.title', { time: I.fmtDateTime(resetMs) })), lang);
    S.engUpd.rate_limit.authenticated = true;
    const secondaryTokenCard = engupd.engUpdCard();
    assert.ok(secondaryTokenCard.includes(I.t('engupd.rate_limit.secondary_token')), lang);
    // an expired limit is no longer shown
    S.engUpd.rate_limit.reset_ms = Date.now() - 1000;
    assert.ok(!engupd.engUpdCard().includes('engupd-rate-limit'), 'expired reset is hidden');
  }
  I.setLanguage('en');
});

test('rate-limit update errors offer the add-token action in their error block, and the token codes word clearly in both languages', () => {
  const e = { code: 'update_no_source', params: { build: 'b1', sources: 'api.github.com is over its request limit; resets at 2030-01-01T00:00:00Z' }, next: [{ key: 'act.open_github_token', action: 'open_github_token' }] };
  const block = util.errorBlock(e);
  assert.match(block, /data-action="open-github-token"/);
  assert.ok(block.includes(en['act.open_github_token']));
  for (const lang of ['en', 'zh-CN']) {
    I.setLanguage(lang);
    for (const key of ['act.open_github_token', 'msg.github_token_invalid', 'msg.github_token_save_unsupported', 'msg.github_token_storage_failed', 'engupd.rate_limit.title', 'engupd.rate_limit.retry_title', 'engupd.rate_limit.anonymous', 'engupd.rate_limit.secondary_anonymous', 'engupd.rate_limit.secondary_token', 'engupd.rate_limit.token', 'engupd.rate_limit.action']) {
      assert.ok(I.t(key, { detail: 'x', time: 'T' }).length > 0, key);
    }
  }
});
