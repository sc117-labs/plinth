// Independent synthetic regression for Chat -> Settings -> Chat after A was handed off.
// Uses only an in-memory synthetic Tauri bridge and a fake view; no temp files, WebView,
// real IPC, network, persistence, message resend/retry or settings write is performed.
// Static candidate for the accompanying chat.js navigation-warning patch.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const js = path.join(ui, 'js');

const timers = [];
globalThis.window = globalThis;
globalThis.matchMedia = () => ({ matches: true });
globalThis.addEventListener = () => {};
globalThis.requestAnimationFrame = (fn) => { fn(0); return 1; };
globalThis.cancelAnimationFrame = () => {};
globalThis.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms }); return id; };
globalThis.clearTimeout = () => {};
globalThis.MutationObserver = class { observe() {} disconnect() {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => '' });
globalThis.HTMLDialogElement = class {};
const fakeEl = () => ({
  classList: { add() {}, remove() {}, contains: () => false },
  style: { setProperty() {} },
  dataset: {}, children: [], offsetWidth: 0, hidden: false,
  append() {}, remove() {}, replaceChildren() {},
  animate: () => ({ finished: Promise.resolve() }),
  addEventListener() {}, setAttribute() {}, getAttribute: () => null,
  querySelector: () => null, querySelectorAll: () => [], closest: () => null, contains: () => false,
});
globalThis.document = {
  documentElement: { lang: 'en', style: { setProperty() {} } },
  hidden: false, activeElement: null, addEventListener() {},
  querySelector: () => null, querySelectorAll: () => [], createElement: () => fakeEl(), body: fakeEl(),
};

const calls = [];
const listeners = {};
let versionSeq = 0;
let lastVersion = null;
const usedVersions = new Set();
let handler = async () => { throw new Error('unexpected bridge call'); };
globalThis.window.__TAURI__ = {
  core: {
    invoke: async (cmd, args) => {
      const req = args?.req;
      calls.push([cmd, req === undefined ? undefined : structuredClone(req)]);
      if (cmd === 'byok_get_turn_version') {
        assert.deepEqual(args, {}, 'byok_get_turn_version must carry no request fields');
        versionSeq += 1;
        lastVersion = `opaque-version-${versionSeq}`;
        return lastVersion;
      }
      if (cmd === 'byok_prepare_turn') {
        assert.deepEqual(Object.keys(req || {}).sort(), ['expectedVersion', 'keyRef', 'text'],
          'conditional prepare request has exact keyRef/text/expectedVersion fields');
        assert.equal(typeof req.expectedVersion, 'string', 'expectedVersion must be an opaque string');
        assert.equal(req.expectedVersion, lastVersion, 'prepare must use the immediately preceding version');
        assert.equal(usedVersions.has(req.expectedVersion), false, 'each transaction has a fresh opaque version');
        usedVersions.add(req.expectedVersion);
      }
      if (cmd === 'byok_review_turn') {
        assert.deepEqual(Object.keys(req || {}), ['id'], 'review request remains exactly ticket id');
      }
      return handler(cmd, req);
    },
  },
  event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
};
const compose = await import(pathToFileURL(path.join(js, 'compose.js')).href);
const store = await import(pathToFileURL(path.join(js, 'store.js')).href);
const chat = await import(pathToFileURL(path.join(js, 'screens/chat.js')).href);
const apiModule = await import(pathToFileURL(path.join(js, 'api.js')).href);
const { byokChanges } = apiModule;
const i18n = await import(pathToFileURL(path.join(js, 'i18n.js')).href);
const { S } = store;
const { actions } = chat;
const en = JSON.parse(readFileSync(path.join(ui, 'i18n', 'en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(ui, 'i18n', 'zh-CN.json'), 'utf8'));
i18n.setCatalogs({ 'zh-CN': zh, en });
await store.wire();
const flush = async (n = 32) => { for (let i = 0; i < n; i += 1) await Promise.resolve(); };
const profileA = { keyRef: 'ref-route-A', baseUrl: 'https://route-a.invalid/v1', model: 'Model-Route-A' };
const profileB = { keyRef: 'ref-route-B', baseUrl: 'https://route-b.invalid/v1', model: 'Model-Route-B' };
const localDraft = 'LOCAL-DRAFT-MUST-STAY-OUTSIDE';
const noSendOrSettings = () => calls.every(([cmd]) => cmd !== 'chat_send' && cmd !== 'set_settings' && cmd !== 'byok_save' && cmd !== 'byok_delete');
const warningKey = 'chat.turn_stopped';
const cancelledKey = 'chat.byok_cancelled_after_uncertain';

function decodeHtml(s) {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
}
function parseTagAttributes(tag) {
  const attrs = {};
  const body = String(tag).replace(/^<\s*[a-zA-Z0-9-]+\b/, '').replace(/\/?>\s*$/, '');
  const re = /([^\s=<>/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
  let match;
  while ((match = re.exec(body))) {
    const name = match[1].toLowerCase();
    attrs[name] = match[2] ?? match[3] ?? match[4] ?? '';
  }
  return attrs;
}

function installView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let status = null;
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) compose.watchInput(box, () => {});
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = match ? {
        tagName: 'P', id: '',
        attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
        textContent: decodeHtml(match[1]),
        getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
        setAttribute(k, v) { this.attributes[k] = String(v); },
      } : null;
    },
  });
  view.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status="turn"]' || sel === '[data-byok-turn-status]') return status;
    if (sel === '#byok-review') return button;
    if (sel === '#byok-text') return box;
    return null;
  };
  view.contains = (node) => Boolean(node && (node === box || node === button || node === status));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get status() { return status; },
    get statusText() { return status?.textContent || ''; },
  };
}

function resetFixture() {
  handler = async () => { throw new Error('unexpected bridge call'); };
  chat.destroy();
  chat.clearChat();
  calls.length = 0;
  versionSeq = 0;
  lastVersion = null;
  usedVersions.clear();
  S.chat = { messages: [{ role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true }], busy: false, id: null, stats: null, early: [], attachments: [], caps: null, attachError: null };
  S.instance = { state: 'stopped' };
  S.settings = { chat: {} };
  chat.onInput({ target: { id: 'chat-in', value: localDraft } });
}

async function openPreview(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function typeInBox(active, value) {
  active.box.value = value;
  active.box.dispatchEvent(new Event('input', { bubbles: true }));
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function routeHandler(state, reviewPromise, cancelPromise, profile = profileA) {
  return async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return typeof profile === 'function' ? profile() : profile;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? state.ticketA : state.ticketB;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === state.ticketA) return reviewPromise();
      if (req.id === state.ticketB) return state.reviewB.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return cancelPromise();
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
}

test('real destroy of handed-off A keeps possible-sent warning on same-target return and ignores late success', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A handed off draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A'], 'leaving Chat sends at most one old-ticket cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'in-flight text is not restored as an unsent draft');
  assert.equal(active.html.includes(en[warningKey]), true, 'A handed-off warning survives real destroy and same-target return');
  assert.equal(active.statusText.includes(en[warningKey]), true);
  assert.deepEqual(state.prepares, ['A handed off draft'], 'no automatic prepare replay');
  assert.deepEqual(state.reviews, ['ticket-A'], 'no automatic review replay');
  assert.deepEqual(state.cancels, ['ticket-A'], 'only the leave-triggered cancel is sent');
  review.resolve('LATE A SUCCESS ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('LATE A SUCCESS ANSWER MUST NOT SURFACE'), false);
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'A fresh draft');
  await flush();
  cancel.resolve(true);
  await flush();
  assert.equal(active.box.value, 'A fresh draft', 'late cancel handed receipt does not overwrite fresh draft');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'handed-off receipt keeps conservative warning');
  assert.deepEqual(state.prepares, ['A handed off draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('late review failure after return leaves A warning and fresh draft intact without retry', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A failure timing draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'handed-off warning shown before late failure');
  typeInBox(active, 'A draft kept across late failure');
  await flush();
  review.reject({ raw: 'byok_after_handoff' });
  await flush();
  assert.equal(active.box.value, 'A draft kept across late failure');
  assert.equal(active.statusText.includes(en[warningKey]), true, 'late failure never clears or transfers old warning');
  assert.equal(active.html.includes('byok_after_handoff'), false);
  cancel.resolve(false);
  await flush();
  assert.equal(active.box.value, 'A draft kept across late failure', 'pre-handoff receipt clears only warning, not new draft');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'late false receipt proves pre-handoff and clears warning');
  assert.deepEqual(state.prepares, ['A failure timing draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('destroy before any ticket keeps no possible-sent warning and late prepare only cancels its own ticket', async () => {
  resetFixture();
  const prepare = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return prepare.promise; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); throw new Error('old review must not start'); }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A before ticket draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, []);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [], 'pre-ticket destroy has no ticket to cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'no possible-sent warning before a ticket exists');
  prepare.resolve('ticket-late');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-late'], 'late prepare ticket is cancelled as cleanup only');
  assert.deepEqual(state.reviews, []);
  assert.equal(active.statusText.includes(en[warningKey]), false);
  assert.equal(active.html.includes('ticket-late'), false);
  assert.deepEqual(state.prepares, ['A before ticket draft']);
  assert.equal(noSendOrSettings(), true);
});

test('cancel receipt timing clears definite pre-handoff and keeps warning for true, rejected or pending cancel', async () => {
  const modes = ['false-before-return', 'false-after-return', 'true-after-return', 'reject-after-return', 'never-settles'];
  for (const mode of modes) {
    resetFixture();
    const review = deferred();
    const cancel = deferred();
    const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
    handler = routeHandler(state, () => review.promise, () => cancel.promise);
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, `A timing ${mode}`);
    active.button.click();
    await flush();
    chat.destroy();
    await flush();
    if (mode === 'false-before-return') {
      cancel.resolve(false);
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), false, `${mode}: definite pre-handoff cancel suppresses warning`);
      assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: no uncertain warning text`);
      review.resolve('OLD ANSWER NOT SHOWN');
      await flush();
      assert.equal(active.html.includes('OLD ANSWER NOT SHOWN'), false);
      assert.equal(active.box.value, '');
    } else {
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: initial conservative warning`);
      typeInBox(active, `A fresh draft ${mode}`);
      await flush();
      if (mode === 'false-after-return') {
        cancel.resolve(false);
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), false, `${mode}: late false proves pre-handoff`);
        assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: no leftover uncertain copy`);
      } else if (mode === 'true-after-return') {
        cancel.resolve(true);
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: handed-off keeps warning`);
      } else if (mode === 'reject-after-return') {
        cancel.reject(new Error('cancel rejected'));
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: rejected cancel keeps conservative warning`);
      } else {
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: pending cancel keeps conservative warning`);
      }
      review.resolve('OLD ANSWER NOT SHOWN');
      await flush();
      assert.equal(active.html.includes('OLD ANSWER NOT SHOWN'), false, `${mode}: late reply never renders`);
      assert.equal(active.box.value, `A fresh draft ${mode}`, `${mode}: late reply/cancel does not overwrite draft`);
      assert.equal(state.prepares.length, 1, `${mode}: no automatic resend`);
      assert.equal(state.reviews.length, 1, `${mode}: no automatic re-review`);
    }
    assert.deepEqual(state.cancels, ['ticket-A']);
    assert.equal(noSendOrSettings(), true);
  }
});

test('Settings target switch clears A warning and late A receipts never enter B draft or B warning', async () => {
  resetFixture();
  const reviewA = deferred();
  const cancelA = deferred();
  const reviewB = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B', current: profileA, reviewB };
  handler = routeHandler(state, () => reviewA.promise, () => cancelA.promise, () => state.current);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A draft before switch');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A']);
  chat.destroy();
  await flush();
  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.statusText.includes(en[warningKey]), false, 'A warning never attaches to B');
  assert.equal(active.box.value, '');
  typeInBox(active, 'B draft');
  await flush();
  assert.deepEqual(state.prepares, ['A draft before switch'], 'B is not auto-prepared');
  cancelA.resolve(false);
  reviewA.resolve('OLD A ANSWER MUST NOT SURFACE');
  await flush();
  assert.equal(active.box.value, 'B draft', 'late A receipts never overwrite B draft');
  assert.equal(active.statusText.includes(en[warningKey]), false, 'late A receipts never add A warning to B');
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A draft before switch', 'B draft']);
  assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
  assert.equal(active.statusText.includes(en[warningKey]), false);
  reviewB.resolve('B NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('B NEW ANSWER'), true);
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('repeated same-target navigation keeps warning and explicit local return clears it', async () => {
  resetFixture();
  const review = deferred();
  const cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], ticketA: 'ticket-A', ticketB: 'ticket-B' };
  handler = routeHandler(state, () => review.promise, () => cancel.promise);
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A repeated navigation draft');
  active.button.click();
  await flush();
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true, 'first return keeps warning');
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true, 'second return keeps warning-only state');
  await actions['chat-local']();
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), false, 'explicit local return clears parked warning');
  cancel.resolve(false);
  review.resolve('OLD ANSWER AFTER LOCAL RETURN');
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), false);
  assert.equal(active.html.includes('OLD ANSWER AFTER LOCAL RETURN'), false);
  assert.equal(active.box.value, '');
  assert.deepEqual(state.prepares, ['A repeated navigation draft']);
  assert.deepEqual(state.reviews, ['ticket-A']);
  assert.deepEqual(state.cancels, ['ticket-A']);
  assert.equal(noSendOrSettings(), true);
});

test('prior uncertain warning survives ticketless busy destroy, repeated return, late prepare cleanup, and target switch', async () => {
  resetFixture();
  const prepare2 = deferred();
  const state = { prepares: [], reviews: [], cancels: [], current: profileA };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.prepares.length === 1 ? 'ticket-A1' : prepare2.promise;
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') throw 'byok_after_handoff';
      throw new Error('unexpected early review ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      return true;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreview('en', handler);
  await flush();
  typeInBox(active, 'A uncertain draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'first attempt establishes prior uncertain warning');
  assert.equal(active.box.value, 'A uncertain draft');
  typeInBox(active, 'A explicit retry draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.deepEqual(state.cancels, []);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [], 'ticketless busy destroy has no ticket to cancel');
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '', 'in-flight retry text is not restored as an unsent draft');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior uncertain reminder survives ticketless busy destroy and return');
  assert.equal(active.statusText.includes(en['chat.turn_wait']), false);
  chat.destroy();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior reminder survives repeated same-target navigation');
  prepare2.resolve('ticket-late');
  await flush();
  assert.deepEqual(state.cancels, ['ticket-late'], 'late prepare ticket is cancelled as cleanup only');
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft']);
  assert.deepEqual(state.reviews, ['ticket-A1']);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'late prepare cleanup keeps prior reminder');
  assert.equal(active.box.value, '');
  state.current = profileB;
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.match(active.html, /route-b\.invalid\/v1/);
  assert.equal(active.box.value, '');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'prior reminder never crosses to target B');
  assert.equal(active.statusText.includes(en[warningKey]), false);
  typeInBox(active, 'B clean draft');
  await flush();
  assert.equal(active.box.value, 'B clean draft');
  assert.deepEqual(state.prepares, ['A uncertain draft', 'A explicit retry draft'], 'no automatic prepare retry on B');
  assert.deepEqual(state.reviews, ['ticket-A1'], 'no automatic review retry on B');
  assert.deepEqual(state.cancels, ['ticket-late']);
  assert.equal(noSendOrSettings(), true);
});

test('ticket retry exact pre-handoff cancel false clears current risk but keeps prior warning before and after return', async () => {
  for (const prior of [false, true]) {
    for (const mode of ['before-return', 'after-return']) {
      resetFixture();
      const review2 = deferred();
      const cancel = deferred();
      let prepareCount = 0;
      const state = { prepares: [], reviews: [], cancels: [] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
        if (cmd === 'byok_prepare_turn') {
          state.prepares.push(req.text);
          prepareCount += 1;
          if (prior && prepareCount === 1) return 'ticket-prior';
          return 'ticket-retry';
        }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-prior') throw 'byok_after_handoff';
          if (req.id === 'ticket-retry') return review2.promise;
          throw new Error('unexpected review ' + req.id);
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          return cancel.promise;
        }
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreview('en', handler);
      await flush();
      if (prior) {
        typeInBox(active, 'prior uncertain draft');
        active.button.click();
        await flush();
        assert.deepEqual(state.reviews, ['ticket-prior']);
        assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'prior warning established');
      }
      typeInBox(active, 'retry ticket draft');
      active.button.click();
      await flush();
      assert.equal(state.reviews.at(-1), 'ticket-retry');
      assert.deepEqual(state.cancels, []);
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-retry']);
      if (mode === 'before-return') {
        cancel.resolve(false);
        await flush();
        await actions['chat-byok']();
        await flush();
        assert.equal(active.box.value, '');
        if (prior) {
          assert.equal(active.statusText.includes(en[cancelledKey]), true, 'prior reminder remains after definite pre-handoff cancel before return');
          assert.equal(active.statusText.includes(en[warningKey]), false, 'current ticket risk cleared before return');
        } else {
          assert.equal(active.statusText.includes(en[warningKey]), false, 'no false ticket warning without prior');
          assert.equal(active.statusText.includes(en[cancelledKey]), false, 'no false prior warning without prior');
          assert.equal(active.statusText.trim(), '');
        }
      } else {
        await actions['chat-byok']();
        await flush();
        assert.equal(active.box.value, '');
        assert.equal(active.statusText.includes(en[warningKey]), true, 'conservative current warning before late false receipt');
        if (prior) assert.equal(active.statusText.includes(en[cancelledKey]), false, 'prior dedicated copy not shown before receipt');
        typeInBox(active, 'fresh draft during cancel');
        await flush();
        cancel.resolve(false);
        await flush();
        if (prior) {
          assert.equal(active.statusText.includes(en[cancelledKey]), true, 'prior reminder remains after definite pre-handoff cancel after return');
          assert.equal(active.statusText.includes(en[warningKey]), false, 'current risk cleared after return');
        } else {
          assert.equal(active.statusText.includes(en[warningKey]), false, 'no false ticket warning without prior after return');
          assert.equal(active.statusText.includes(en[cancelledKey]), false, 'no false prior warning without prior after return');
          assert.equal(active.statusText.trim(), '');
        }
        assert.equal(active.box.value, 'fresh draft during cancel', 'definite cancel keeps fresh draft');
      }
      review2.resolve('LATE RETRY ANSWER MUST NOT SURFACE');
      await flush();
      assert.equal(active.html.includes('LATE RETRY ANSWER MUST NOT SURFACE'), false);
      if (prior) assert.equal(active.statusText.includes(en[cancelledKey]), true, 'late old reply preserves prior reminder');
      else assert.equal(active.statusText.includes(en[warningKey]), false, 'late old reply never adds warning');
      assert.equal(state.prepares.length, prior ? 2 : 1);
      assert.equal(state.reviews.length, prior ? 2 : 1);
      assert.deepEqual(state.cancels, ['ticket-retry']);
      assert.equal(noSendOrSettings(), true);
    }
  }
});

test('matched ticket cancel rejecting byok_stale keeps the conservative warning before and after return', async () => {
  for (const mode of ['reject-before-return', 'reject-after-return']) {
    resetFixture();
    const review = deferred();
    const cancel = deferred();
    const state = { prepares: [], reviews: [], cancels: [] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-stale-cancel'; }
      if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
      if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'stale cancel draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-stale-cancel']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-stale-cancel']);
    if (mode === 'reject-before-return') {
      cancel.reject('byok_stale');
      await flush();
      await actions['chat-byok']();
      await flush();
    } else {
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true, 'conservative warning before cancel rejection');
      cancel.reject('byok_stale');
      await flush();
    }
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: byok_stale cancel rejection keeps conservative warning`);
    assert.equal(active.statusText.includes(en[cancelledKey]), false, `${mode}: not treated as pre-handoff cancellation`);
    assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false, `${mode}: no cancelled copy`);
    assert.equal(active.statusText.includes(en['chat.turn_not_sent']), false, `${mode}: not treated as not sent`);
    review.resolve('LATE STALE REVIEW ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(active.html.includes('LATE STALE REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: late reply cannot clear warning`);
    assert.deepEqual(state.prepares, ['stale cancel draft']);
    assert.deepEqual(state.reviews, ['ticket-stale-cancel']);
    assert.deepEqual(state.cancels, ['ticket-stale-cancel']);
    assert.equal(noSendOrSettings(), true);
  }
});

test('old A cancel and review receipts released after B explicit Review starts do not affect B reminder draft or result', async () => {
  for (const oldCancel of [false, true]) {
    resetFixture();
    const reviewA = deferred();
    const cancelA = deferred();
    const reviewB = deferred();
    const state = { prepares: [], reviews: [], cancels: [], current: profileA };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return req.text === 'A old draft' ? 'ticket-A' : 'ticket-B';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-A') return reviewA.promise;
        if (req.id === 'ticket-B') return reviewB.promise;
        throw new Error('unexpected review ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-A') return cancelA.promise;
        return false;
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreview('en', handler);
    await flush();
    typeInBox(active, 'A old draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A']);
    state.current = profileB;
    byokChanges.dispatchEvent(new Event('change'));
    await flush();
    await actions['chat-byok']();
    await flush();
    assert.match(active.html, /route-b\.invalid\/v1/);
    assert.equal(active.statusText.includes(en[warningKey]), false, 'A warning does not attach to B preview');
    typeInBox(active, 'B explicit draft');
    await flush();
    assert.deepEqual(state.prepares, ['A old draft'], 'B explicit Review has not started yet');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['A old draft', 'B explicit draft']);
    assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B'], 'B explicit Review is pending before old A receipts release');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'B waiting status is active before old A receipts release');
    assert.equal(active.box.value, 'B explicit draft');
    const beforeRelease = calls.length;
    cancelA.resolve(oldCancel);
    reviewA.resolve('OLD A ANSWER MUST NOT SURFACE');
    await flush();
    assert.equal(calls.length, beforeRelease, 'old A receipts trigger no extra bridge calls');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'old A receipt does not clear B waiting status');
    assert.equal(active.statusText.includes(en[warningKey]), false, 'A stop warning never attaches to B');
    assert.equal(active.statusText.includes(en[cancelledKey]), false, 'A cancelled-after-uncertain never attaches to B');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'A prior warning never attaches to B');
    assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
    assert.equal(active.statusText.includes(en['chat.turn_not_sent']), false);
    assert.equal(active.box.value, 'B explicit draft', 'old A receipts do not overwrite B draft');
    assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
    assert.match(active.html, /route-b\.invalid\/v1/);
    assert.deepEqual(state.prepares, ['A old draft', 'B explicit draft']);
    assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
    assert.deepEqual(state.cancels, ['ticket-A']);
    reviewB.resolve('B NEW RESULT');
    await flush();
    assert.equal(active.html.includes('B NEW RESULT'), true);
    assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.statusText.includes(en[cancelledKey]), false);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    assert.equal(state.prepares.length, 2);
    assert.equal(state.reviews.length, 2);
    assert.deepEqual(state.cancels, ['ticket-A']);
    assert.equal(noSendOrSettings(), true);
    const after = calls.length;
    await flush();
    assert.equal(calls.length, after, 'no automatic retry after B result');
  }
});

function installPreviewView() {
  const view = fakeEl();
  let html = '';
  let box = null;
  let button = null;
  let previewButton = null;
  let status = null;
  let statusWrites = 0;
  let htmlWrites = 0;
  let notice = null;
  let closeButton = null;
  let closeButtonCount = 0;
  let closeButtonStartTag = null;
  let heading = null;
  let localInput = null;
  const headingFocusCalls = [];
  Object.defineProperty(view, 'innerHTML', {
    get: () => html,
    set: (value) => {
      htmlWrites += 1;
      html = String(value);
      box = html.includes('id="byok-text"') ? new EventTarget() : null;
      if (box) compose.watchInput(box, () => {});
      if (html.includes('id="byok-review"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        button = self;
      } else button = null;
      if (html.includes('id="byok-round-preview"')) {
        const self = new EventTarget();
        self.click = () => self.dispatchEvent(new Event('click'));
        previewButton = self;
      } else previewButton = null;
      const match = html.match(/<p\b[^>]*\bdata-byok-turn-status="turn"[^>]*>([\s\S]*?)<\/p>/);
      status = null;
      if (match) {
        let value = decodeHtml(match[1]);
        status = {
          tagName: 'P', id: '',
          attributes: { role: 'status', 'data-byok-turn-status': 'turn' },
          get textContent() { return value; },
          set textContent(next) { statusWrites += 1; value = String(next); },
          getAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k) ? this.attributes[k] : null; },
          setAttribute(k, v) { this.attributes[k] = String(v); },
        };
      }
      const headingMatch = html.match(/<h1\b[^>]*id="h-chat"[^>]*>/);
      heading = headingMatch ? {
        attributes: { id: 'h-chat', tabindex: '-1' },
        focusCalls: [],
        focus(options) { headingFocusCalls.push(options); document.activeElement = heading; },
        getAttribute(k) { return this.attributes[k] ?? null; },
        setAttribute(k, v) { this.attributes[k] = String(v); },
      } : null;
      const inputMatch = html.match(/<textarea\b[^>]*id="chat-in"[^>]*>([\s\S]*?)<\/textarea>/);
      if (inputMatch) {
        const input = new EventTarget();
        input.value = decodeHtml(inputMatch[1]);
        input.selectionStart = 0;
        input.selectionEnd = 0;
        localInput = input;
      } else localInput = null;
      notice = null;
      closeButton = null;
      closeButtonCount = 0;
      closeButtonStartTag = null;
      if (html.includes('data-byok-change-prior')) {
        const start = html.indexOf('<div class="notice" role="status" id="byok-change-prior"');
        const end = start >= 0 ? html.indexOf('</div>', start) : -1;
        const noticeHtml = start >= 0 && end >= 0 ? html.slice(start, end + 6) : '';
        const noticeTag = noticeHtml.match(/^<div\b[^>]*>/);
        const noticeAttrs = noticeTag ? parseTagAttributes(noticeTag[0]) : {};
        const self = {
          dataset: { riskEpoch: Object.prototype.hasOwnProperty.call(noticeAttrs, 'data-risk-epoch') ? noticeAttrs['data-risk-epoch'] : '' },
          contains(node) { return Boolean(closeButton && node === closeButton); },
          remove() {
            if (notice !== self) return;
            const removeStart = html.indexOf('<div class="notice" role="status" id="byok-change-prior"');
            if (removeStart >= 0) {
              const removeEnd = html.indexOf('</div>', removeStart);
              if (removeEnd >= 0) html = html.slice(0, removeStart) + html.slice(removeEnd + 6);
            }
            if (closeButton) {
              closeButton._attached = false;
              if (document.activeElement === closeButton) document.activeElement = document.body;
              closeButton = null;
            }
            if (notice === self) notice = null;
          },
        };
        notice = self;
        // Simulated click delegation only: read the complete rendered start tag inside
        // this unique reminder and apply the real attribute/disabled/aria-disabled guard
        // shape before dispatching through the registered action map. Not real main.js
        // and not a real WebView DOM.
        const buttonTags = noticeHtml.match(/<button\b[^>]*>/g) || [];
        closeButtonCount = buttonTags.length;
        const buttonTag = buttonTags.find((tag) => parseTagAttributes(tag).id === 'byok-change-prior-close') || null;
        closeButtonStartTag = buttonTag;
        if (buttonTag) {
          const attrs = parseTagAttributes(buttonTag);
          const selfButton = new EventTarget();
          const dataset = {};
          if (Object.prototype.hasOwnProperty.call(attrs, 'data-action')) dataset.action = attrs['data-action'];
          if (Object.prototype.hasOwnProperty.call(attrs, 'data-risk-epoch')) dataset.riskEpoch = attrs['data-risk-epoch'];
          selfButton.dataset = dataset;
          selfButton.disabled = Object.prototype.hasOwnProperty.call(attrs, 'disabled');
          selfButton.type = Object.prototype.hasOwnProperty.call(attrs, 'type') ? attrs.type : 'submit';
          selfButton._attached = true;
          selfButton.getAttribute = (name) => {
            const key = String(name).toLowerCase();
            return Object.prototype.hasOwnProperty.call(attrs, key) ? attrs[key] : null;
          };
          selfButton.closest = (sel) => {
            if (sel === '[data-byok-change-prior]') return selfButton._attached ? notice : null;
            if (sel === '[data-action]') return Object.prototype.hasOwnProperty.call(attrs, 'data-action') ? selfButton : null;
            return null;
          };
          selfButton.click = () => {
            const el = selfButton.closest('[data-action]');
            if (!el || el.disabled) return;
            const ariaDisabled = el.getAttribute('aria-disabled');
            if (ariaDisabled === 'true' && !String(el.dataset.action || '').startsWith('onb-')) return;
            const act = actions[el.dataset.action];
            if (typeof act === 'function') act(el, { target: el });
          };
          closeButton = selfButton;
        }
      }
    },
  });
  view.querySelector = (sel) => {
    if (sel === '[data-byok-turn-status="turn"]' || sel === '[data-byok-turn-status]') return status;
    if (sel === '#byok-review') return button;
    if (sel === '#byok-text') return box;
    if (sel === '#byok-round-preview') return previewButton;
    if (sel === '#byok-change-prior-close') return closeButton;
    if (sel === '#h-chat') return heading;
    if (sel === '#chat-in') return localInput;
    return null;
  };
  view.querySelectorAll = (sel) => sel === '[data-byok-change-prior]' ? (notice ? [notice] : []) : [];
  view.contains = (node) => Boolean(node && (node === box || node === button || node === previewButton || node === status || node === notice || node === closeButton || node === heading || node === localInput));
  document.querySelector = (sel) => ({
    '[data-view=chat]': view,
    '#byok-text': box,
    '#byok-review': button,
    '#byok-round-preview': previewButton,
    '#byok-change-prior-close': closeButton,
    '#h-chat': heading,
    '#chat-in': localInput,
  })[sel] || null;
  return {
    view,
    get html() { return html; },
    get box() { return box; },
    get button() { return button; },
    get previewButton() { return previewButton; },
    get status() { return status; },
    get statusText() { return status?.textContent || ''; },
    get statusWrites() { return statusWrites; },
    get htmlWrites() { return htmlWrites; },
    get heading() { return heading; },
    get headingFocusCalls() { return headingFocusCalls; },
    get closeButton() { return closeButton; },
    get closeButtonCount() { return closeButtonCount; },
    get closeButtonStartTag() { return closeButtonStartTag; },
    get notice() { return notice; },
    get localInput() { return localInput; },
  };
}

function assertLocalUntouched(context) {
  assert.equal(chat.draftText(), localDraft, `${context}: local draft untouched`);
  assert.deepEqual(S.chat.messages,
    [{ role: 'user', content: 'LOCAL-HISTORY-MUST-STAY-OUTSIDE', done: true }],
    `${context}: local history untouched`);
}

async function openPreviewView(lang, nextHandler) {
  handler = nextHandler;
  i18n.setLanguage(lang);
  const active = installPreviewView();
  await actions['chat-local']();
  await actions['chat-byok']();
  await flush();
  return active;
}

function delayedOldCancelHandler(state, oldReview, oldCancel, newReview) {
  return async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      if (state.tickets) return state.tickets[state.prepares.length - 1];
      return state.prepares.length === 1 ? 'ticket-A1' : 'ticket-B';
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
}

// Synthetic controllable-bridge frontend ordering, not a real-machine reproduction:
// before the native confirmation modal opens, only the code path allows the new Review
// to wait on the version read while the old pre-handoff cancel takes effect first; this
// ordering is not device-verified.
test('late pre-handoff cancel false during new Review waiting version clears only old prior reminder and preserves wait draft snapshot', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [] };
  handler = delayedOldCancelHandler(state, oldReview, oldCancel, newReview);
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const versionGate = deferred();
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 2) await versionGate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'A draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A1']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A1']);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, 'returned empty box starts with conservative warning');
    typeInBox(active, 'rewritten draft');
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, '');
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en[warningKey]), true, 'warning stays after clearing box');
    typeInBox(active, 'final rewritten draft');
    assert.equal(active.statusText.includes(en[warningKey]), true);
    active.previewButton.click();
    await flush();
    assert.equal(active.html.includes('id="byok-round-preview-text"'), true, 'preview present before explicit reconfirm');
    assert.equal(active.html.includes('final rewritten draft'), true);
    assert.equal(active.statusText.includes(en[warningKey]), true, 'preview keeps warning');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'new Review waits for version');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'prior reminder shown while waiting');
    assert.deepEqual(state.reviews, ['ticket-A1']);
    assert.equal(state.prepares.length, 1);
    const waitingBox = active.box;
    const waitingStatus = active.status;
    const writesBeforeOld = active.statusWrites;
    const callsBeforeOld = calls.length;
    const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
    oldCancel.resolve(false);
    assert.equal(await oldObserved, 'resolve');
    await flush();
    assert.equal(active.status, waitingStatus, 'old false updates the existing status node');
    assert.ok(active.statusWrites > writesBeforeOld, 'old false callback actually processed');
    assert.equal(calls.length, callsBeforeOld, 'old false receipt makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'exact old false keeps new wait status');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'exact old false clears stale prior reminder during wait');
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.statusText.includes(en[cancelledKey]), false);
    assert.equal(active.box, waitingBox, 'status update does not replace active busy textarea');
    assert.equal(active.box.value, 'final rewritten draft');
    assert.equal(active.html.includes('id="byok-round-preview-text"'), true, 'snapshot preview remains in busy page');
    assert.deepEqual(state.reviews, ['ticket-A1']);
    assert.equal(state.prepares.length, 1);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    versionGate.resolve();
    await flush();
    assert.equal(versionReads, 2, 'exactly two version reads after waiting gate');
    assert.equal(calls.length, callsBeforeOld + 3, 'gated version read plus fresh prepare and review only');
    assert.deepEqual(state.prepares, ['A draft', 'final rewritten draft']);
    assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'fresh ticket wait has no old prior reminder');
    assert.equal(active.box.value, 'final rewritten draft');
    newReview.resolve('NEW REVIEW ANSWER');
    await flush();
    assert.equal(active.html.includes('NEW REVIEW ANSWER'), true);
    assert.equal(active.box.value, '');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    const callsBeforeOldReview = calls.length;
    const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
    oldReview.resolve('OLD REVIEW ANSWER MUST NOT SURFACE');
    assert.equal(await oldReviewObserved, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
    assert.deepEqual(state.prepares, ['A draft', 'final rewritten draft']);
    assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    assert.equal(active.box.value, '');
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
    assertLocalUntouched('test11');
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge test, not a real-machine reproduction: only delivery of the
// old cancel receipt is delayed until after the new ticket is ready. The old pre-handoff
// cancel must take effect before the new version is read; this does not claim cancellation
// succeeds after the new ticket. Before the native confirmation modal opens, only the code
// path allows this ordering; not device-verified.
test('synthetic controlled ordering: old pre-handoff false delivered after new ticket ready clears only prior reminder', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [] };
  handler = delayedOldCancelHandler(state, oldReview, oldCancel, newReview);
  const active = await openPreviewView('en', handler);
  typeInBox(active, 'A draft');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-A1']);
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'synthetic new draft');
  typeInBox(active, '');
  typeInBox(active, 'synthetic final draft');
  active.previewButton.click();
  await flush();
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A draft', 'synthetic final draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
  const pendingBox = active.box;
  const pendingStatus = active.status;
  const writesBeforeOld = active.statusWrites;
  const callsBeforeOld = calls.length;
  const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
  oldCancel.resolve(false);
  assert.equal(await oldObserved, 'resolve');
  await flush();
  assert.equal(active.status, pendingStatus, 'late old false updates existing status node');
  assert.ok(active.statusWrites > writesBeforeOld, 'late old false callback actually processed');
  assert.equal(calls.length, callsBeforeOld, 'late old false makes no bridge calls');
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'ticket-ready wait survives late old false');
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false, 'late old false clears stale prior reminder after ticket ready');
  assert.equal(active.box, pendingBox);
  assert.equal(active.box.value, 'synthetic final draft');
  assert.equal(active.html.includes('id="byok-round-preview-text"'), true);
  assert.deepEqual(state.prepares, ['A draft', 'synthetic final draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  const callsBeforeOldReview = calls.length;
  const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
  oldReview.resolve('OLD SYNTHETIC ANSWER MUST NOT SURFACE');
  assert.equal(await oldReviewObserved, 'resolve');
  await flush();
  assert.equal(active.html.includes('OLD SYNTHETIC ANSWER MUST NOT SURFACE'), false);
  assert.equal(calls.length, callsBeforeOldReview);
  newReview.resolve('SYNTHETIC NEW ANSWER');
  await flush();
  assert.equal(active.html.includes('SYNTHETIC NEW ANSWER'), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
  assert.equal(noSendOrSettings(), true);
  const finalCalls = calls.length;
  await flush(12);
  assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
  assertLocalUntouched('test12');
});

// Synthetic controllable-bridge frontend ordering, not a real-machine reproduction:
// before the native confirmation modal opens, only the code path allows the new Review
// to wait on the version read while the old pre-handoff cancel takes effect first; this
// ordering is not device-verified.
test('old cancel false never erases a genuine earlier uncertain reminder on a new same-target Review', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-0', 'ticket-A1', 'ticket-B'] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.tickets[state.prepares.length - 1];
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-0') throw 'byok_after_handoff';
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  const versionGate = deferred();
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 3) await versionGate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'earlier uncertain draft');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
    typeInBox(active, 'retry A draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-0', 'ticket-A1']);
    chat.destroy();
    await flush();
    await actions['chat-byok']();
    await flush();
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, 'earlier-preserving final draft');
    active.previewButton.click();
    await flush();
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
    const pendingBox = active.box;
    const pendingStatus = active.status;
    const callsBeforeOld = calls.length;
    const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
    oldCancel.resolve(false);
    assert.equal(await oldObserved, 'resolve');
    await flush();
    assert.equal(active.status, pendingStatus, 'old false keeps existing status node');
    assert.equal(calls.length, callsBeforeOld, 'old false makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'earlier real uncertainty remains after old attempt cancellation');
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
    assert.equal(active.statusText.includes(en[warningKey]), false);
    assert.equal(active.box, pendingBox);
    assert.equal(active.box.value, 'earlier-preserving final draft');
    const callsBeforeOldReview = calls.length;
    const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
    oldReview.resolve('OLD EARLIER REVIEW ANSWER MUST NOT SURFACE');
    assert.equal(await oldReviewObserved, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD EARLIER REVIEW ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box, pendingBox);
    assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
    versionGate.resolve();
    await flush();
    assert.equal(versionReads, 3, 'exactly three version reads after waiting gate');
    assert.equal(calls.length, callsBeforeOld + 3, 'gated version read plus fresh prepare and review only');
    assert.deepEqual(state.reviews, ['ticket-0', 'ticket-A1', 'ticket-B']);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'earlier reminder remains while fresh ticket waits');
    newReview.resolve('EARLIER PRESERVED NEW ANSWER');
    await flush();
    assert.equal(active.html.includes('EARLIER PRESERVED NEW ANSWER'), true);
    assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
    assert.deepEqual(state.prepares, ['earlier uncertain draft', 'retry A draft', 'earlier-preserving final draft']);
    assert.deepEqual(state.cancels, ['ticket-A1']);
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
    assertLocalUntouched('test13');
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge test, not a real-machine reproduction: only delivery of the
// old cancel receipt is delayed until after the newer post-ticket failure. The old
// pre-handoff cancel must take effect before the new version is read; this does not claim
// cancellation succeeds after the new ticket. Before the native confirmation modal opens,
// only the code path allows this ordering; not device-verified.
test('old cancel false arriving after a newer post-ticket failure cannot erase that newer uncertainty', async () => {
  resetFixture();
  const oldReview = deferred();
  const oldCancel = deferred();
  const newReview = deferred();
  const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-A1', 'ticket-B', 'ticket-C'] };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
    if (cmd === 'byok_prepare_turn') {
      state.prepares.push(req.text);
      return state.tickets[state.prepares.length - 1];
    }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-A1') return oldReview.promise;
      if (req.id === 'ticket-B') throw 'byok_after_handoff';
      if (req.id === 'ticket-C') return newReview.promise;
      throw new Error('unexpected ticket ' + req.id);
    }
    if (cmd === 'byok_cancel_turn') {
      state.cancels.push(req.id);
      if (req.id === 'ticket-A1') return oldCancel.promise;
      return false;
    }
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView('en', handler);
  typeInBox(active, 'A old draft');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  await actions['chat-byok']();
  await flush();
  assert.equal(active.statusText.includes(en[warningKey]), true);
  typeInBox(active, 'newer failure draft');
  active.previewButton.click();
  await flush();
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B']);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'newer post-ticket outcome is uncertain');
  assert.equal(active.box.value, 'newer failure draft');
  const failureBox = active.box;
  const failureStatus = active.status;
  const callsBeforeOld = calls.length;
  const oldObserved = oldCancel.promise.then(() => 'resolve', () => 'reject');
  oldCancel.resolve(false);
  assert.equal(await oldObserved, 'resolve');
  await flush();
  assert.equal(active.status, failureStatus, 'late old false keeps existing status node');
  assert.equal(calls.length, callsBeforeOld, 'late old false makes no bridge calls');
  assert.equal(active.box, failureBox);
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'late old false cannot erase newer uncertainty');
  assert.equal(active.box.value, 'newer failure draft');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['A old draft', 'newer failure draft', 'newer failure draft']);
  assert.deepEqual(state.reviews, ['ticket-A1', 'ticket-B', 'ticket-C']);
  assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'newer uncertainty remains prior to next attempt');
  assert.equal(active.box.value, 'newer failure draft');
  const callsBeforeOldReview = calls.length;
  const oldReviewObserved = oldReview.promise.then(() => 'resolve', () => 'reject');
  oldReview.resolve('OLD A ANSWER MUST NOT SURFACE');
  assert.equal(await oldReviewObserved, 'resolve');
  await flush();
  assert.equal(active.html.includes('OLD A ANSWER MUST NOT SURFACE'), false);
  assert.equal(active.box.value, 'newer failure draft');
  assert.equal(calls.length, callsBeforeOldReview, 'old review settlement makes no bridge calls');
  newReview.resolve('NEWER PRESERVED ANSWER');
  await flush();
  assert.equal(active.html.includes('NEWER PRESERVED ANSWER'), true);
  assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
  assert.deepEqual(state.cancels, ['ticket-A1']);
  assert.equal(noSendOrSettings(), true);
  const finalCalls = calls.length;
  await flush(12);
  assert.equal(calls.length, finalCalls, 'no extra calls after all callbacks settle');
  assertLocalUntouched('test14');
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// two same-target ticket leaves create two independent pending tokens. Receipt order is
// driven by test deferreds; this is not a claim about native modal or IPC timing.
test('multiple same-target leaves keep separate tokens and out-of-order receipts clear only their own', async () => {
  for (const mode of ['oldest-first-both-false', 'latest-first-both-false', 'oldest-false-new-unknown', 'latest-false-old-unknown', 'oldest-unknown-new-false']) {
    resetFixture();
    const review1 = deferred();
    const review2 = deferred();
    const cancel1 = deferred();
    const cancel2 = deferred();
    const state = { prepares: [], reviews: [], cancels: [] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return state.prepares.length === 1 ? 'ticket-1' : 'ticket-2';
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-1') return review1.promise;
        if (req.id === 'ticket-2') return review2.promise;
        throw new Error('unexpected review ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-1') return cancel1.promise;
        if (req.id === 'ticket-2') return cancel2.promise;
        throw new Error('unexpected cancel ' + req.id);
      }
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    typeInBox(active, 'first draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-1']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1']);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.statusText.includes(en[warningKey]), true);
    typeInBox(active, 'second draft');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['first draft', 'second draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-1', 'ticket-2']);
    await actions['chat-byok']();
    await flush();
    typeInBox(active, 'fresh draft before receipts');
    assert.equal(active.statusText, en[warningKey], `${mode}: two leaves show current possible-send warning before receipts`);
    const box = active.box;
    const statusNode = active.status;
    const callsBefore = calls.length;
    if (mode === 'oldest-unknown-new-false') {
      cancel1.resolve(true);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: non-false older receipt keeps warning`);
      assert.equal(calls.length, callsBefore);
      cancel2.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: false newer receipt leaves unknown earlier warning`);
      assert.equal(active.statusText.includes(en[warningKey]), false);
      assert.equal(calls.length, callsBefore);
    } else if (mode === 'oldest-first-both-false' || mode === 'oldest-false-new-unknown') {
      cancel1.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: newer token warning remains`);
      assert.equal(calls.length, callsBefore);
      if (mode === 'oldest-first-both-false') {
        cancel2.resolve(false);
        await flush();
        assert.equal(active.status, statusNode);
        assert.equal(active.statusText.trim(), '', `${mode}: all exact false sources clear warning`);
        assert.equal(active.statusText.includes(en[warningKey]), false);
        assert.equal(active.statusText.includes(en[cancelledKey]), false);
        assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      } else {
        cancel2.reject('byok_stale');
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true, `${mode}: unknown newer receipt preserves warning`);
        assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      }
    } else {
      cancel2.resolve(false);
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: latest canceled while earlier remains uncertain`);
      assert.equal(active.statusText.includes(en[warningKey]), false);
      assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
      assert.equal(calls.length, callsBefore);
      if (mode === 'latest-first-both-false') {
        cancel1.resolve(false);
        await flush();
        assert.equal(active.status, statusNode);
        assert.equal(active.statusText.trim(), '', `${mode}: later exact false clears remaining warning`);
      } else {
        cancel1.resolve(true);
        await flush();
        assert.equal(active.statusText.includes(en[cancelledKey]), true, `${mode}: unknown earlier receipt keeps conservative warning`);
        assert.equal(active.statusText.includes(en[warningKey]), false);
      }
    }
    assert.equal(active.box, box);
    assert.equal(active.box.value, 'fresh draft before receipts');
    assert.equal(calls.length, callsBefore);
    const old1Observed = review1.promise.then(() => 'resolve', () => 'reject');
    const old2Observed = review2.promise.then(() => 'resolve', () => 'reject');
    review1.resolve('OLD FIRST ANSWER MUST NOT SURFACE');
    review2.resolve('OLD SECOND ANSWER MUST NOT SURFACE');
    assert.equal(await old1Observed, 'resolve');
    assert.equal(await old2Observed, 'resolve');
    await flush();
    assert.equal(active.html.includes('OLD FIRST ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.html.includes('OLD SECOND ANSWER MUST NOT SURFACE'), false);
    assert.equal(active.box.value, 'fresh draft before receipts');
    assert.equal(calls.length, callsBefore);
    assert.deepEqual(state.prepares, ['first draft', 'second draft']);
    assert.deepEqual(state.reviews, ['ticket-1', 'ticket-2']);
    assert.deepEqual(state.cancels, ['ticket-1', 'ticket-2']);
    assert.equal(noSendOrSettings(), true);
    const finalCalls = calls.length;
    await flush(12);
    assert.equal(calls.length, finalCalls);
    assertLocalUntouched('test15');
  }
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// the second Review is ticketless while the first destroy token is still unresolved;
// before the native modal opens only the code path allows this order, not device-verified.
test('ticketless busy destroy with an existing unresolved token keeps exact prior reminder and clears only on exact false', async () => {
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  let versionReads = 0;
  let gate = null;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (versionReads === 2 && gate) await gate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    for (const outcome of ['false', 'true', 'reject']) {
      resetFixture();
      versionReads = 0;
      gate = deferred();
      const review = deferred();
      const cancel = deferred();
      const state = { prepares: [], reviews: [], cancels: [] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return 'ticket-A1'; }
        if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
        if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      typeInBox(active, 'first ticket draft');
      active.button.click();
      await flush();
      assert.deepEqual(state.reviews, ['ticket-A1']);
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-A1']);
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en[warningKey]), true);
      typeInBox(active, 'second ticketless draft');
      active.button.click();
      await flush();
      assert.equal(active.statusText.includes(en['chat.turn_wait']), true, `${outcome}: new Review waits on version read`);
      assert.equal(active.box.value, 'second ticketless draft');
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-A1'], `${outcome}: ticketless destroy sends no second cancel`);
      gate.resolve();
      await flush();
      await actions['chat-byok']();
      await flush();
      assert.equal(active.box.value, '', `${outcome}: in-flight ticketless retry text is not restored`);
      assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: exact prior reminder before old cancel receipt`);
      typeInBox(active, 'fresh draft after prior reminder');
      assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: typing keeps exact prior reminder`);
      const statusNode = active.status;
      const writesBefore = active.statusWrites;
      const callsBefore = calls.length;
      const observed = cancel.promise.then(() => 'resolve', () => 'reject');
      if (outcome === 'false') cancel.resolve(false);
      else if (outcome === 'true') cancel.resolve(true);
      else cancel.reject('byok_stale');
      assert.equal(await observed, outcome === 'reject' ? 'reject' : 'resolve');
      await flush();
      assert.equal(active.status, statusNode);
      assert.equal(calls.length, callsBefore, `${outcome}: old cancel receipt makes no bridge calls`);
      if (outcome === 'false') {
        assert.ok(active.statusWrites > writesBefore, `${outcome}: visible warning clear writes existing status node`);
        assert.equal(active.statusText.trim(), '', `${outcome}: exact false clears only unresolved token warning`);
      } else {
        assert.equal(active.statusText, en['chat.byok_prior_uncertain'], `${outcome}: unknown outcome preserves prior reminder`);
      }
      assert.equal(active.box.value, 'fresh draft after prior reminder');
      const oldReviewObserved = review.promise.then(() => 'resolve', () => 'reject');
      review.resolve('OLD TICKETLESS REVIEW ANSWER');
      assert.equal(await oldReviewObserved, 'resolve');
      await flush();
      assert.equal(active.html.includes('OLD TICKETLESS REVIEW ANSWER'), false);
      assert.equal(active.box.value, 'fresh draft after prior reminder');
      assert.equal(calls.length, callsBefore);
      assert.deepEqual(state.prepares, ['first ticket draft']);
      assert.deepEqual(state.reviews, ['ticket-A1']);
      assert.deepEqual(state.cancels, ['ticket-A1']);
      assert.equal(noSendOrSettings(), true);
      const finalCalls = calls.length;
      await flush(12);
      assert.equal(calls.length, finalCalls);
      assertLocalUntouched('test16/' + outcome);
    }
  } finally {
    bridge.invoke = originalInvoke;
  }
});

// Synthetic controllable-bridge frontend regression, not a real-machine reproduction:
// third-attempt Stop and pre-ticket not-sent are driven by test deferreds/timing; only
// code paths before the native modal opens allow the ticketless/new-version ordering.
test('third attempt Stop and pre-ticket not-sent preserve only genuine earlier uncertainty after late second false', async () => {
  const bridge = window.__TAURI__.core;
  const originalInvoke = bridge.invoke;
  let gate = null;
  let gateVersion = 0;
  let versionReads = 0;
  bridge.invoke = async (cmd, args) => {
    if (cmd === 'byok_get_turn_version') {
      versionReads += 1;
      if (gate && versionReads === gateVersion) await gate.promise;
    }
    return originalInvoke(cmd, args);
  };
  try {
    for (const earlier of [false, true]) {
      for (const thirdMode of ['stop', 'not-sent']) {
        resetFixture();
        versionReads = 0;
        gate = thirdMode === 'not-sent' ? deferred() : null;
        gateVersion = 3;
        const oldReview = deferred();
        const thirdReview = deferred();
        const cancelToken = deferred();
        const cancelThird = deferred();
        const state = { prepares: [], reviews: [], cancels: [] };
        let prepareCount = 0;
        handler = async (cmd, req) => {
          if (cmd === 'byok_get' || cmd === 'byok_check_target') return profileA;
          if (cmd === 'byok_prepare_turn') {
            state.prepares.push(req.text);
            prepareCount += 1;
            if (!earlier && prepareCount === 1) throw 'byok_stale';
            if (earlier && prepareCount === 1) return 'ticket-prior';
            if (prepareCount === 2) return 'ticket-token';
            if (thirdMode === 'not-sent') throw 'byok_stale';
            return 'ticket-third';
          }
          if (cmd === 'byok_review_turn') {
            state.reviews.push(req.id);
            if (req.id === 'ticket-prior') throw 'byok_after_handoff';
            if (req.id === 'ticket-token') return oldReview.promise;
            if (req.id === 'ticket-third') return thirdReview.promise;
            throw new Error('unexpected review ' + req.id);
          }
          if (cmd === 'byok_cancel_turn') {
            state.cancels.push(req.id);
            if (req.id === 'ticket-token') return cancelToken.promise;
            if (req.id === 'ticket-third') return cancelThird.promise;
            throw new Error('unexpected cancel ' + req.id);
          }
          throw new Error('unexpected bridge call ' + cmd);
        };
        const active = await openPreviewView('en', handler);
        if (earlier) {
          typeInBox(active, 'prior uncertain draft');
          active.button.click();
          await flush();
          assert.deepEqual(state.reviews, ['ticket-prior']);
          assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
        } else {
          typeInBox(active, 'definite not-sent first draft');
          active.button.click();
          await flush();
          assert.deepEqual(state.reviews, []);
          assert.equal(active.statusText.includes(en['chat.turn_not_sent']), true);
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false);
        }
        typeInBox(active, 'second attempt draft');
        active.button.click();
        await flush();
        assert.equal(state.reviews.at(-1), 'ticket-token');
        chat.destroy();
        await flush();
        assert.deepEqual(state.cancels, ['ticket-token']);
        await actions['chat-byok']();
        await flush();
        assert.equal(active.statusText.includes(en[warningKey]), true);
        typeInBox(active, 'third attempt draft');
        active.button.click();
        await flush();
        assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
        const pendingBox = active.box;
        const pendingStatus = active.status;
        const writesBeforeOld = active.statusWrites;
        const callsBeforeOld = calls.length;
        const observedOld = cancelToken.promise.then(() => 'resolve', () => 'reject');
        cancelToken.resolve(false);
        assert.equal(await observedOld, 'resolve');
        await flush();
        assert.equal(active.status, pendingStatus);
        if (!earlier) {
          assert.ok(active.statusWrites > writesBeforeOld, `${earlier}/${thirdMode}: visible prior clear writes existing status node`);
        }
        assert.equal(calls.length, callsBeforeOld, `${earlier}/${thirdMode}: old token false makes no bridge calls`);
        assert.equal(active.box, pendingBox);
        assert.equal(active.box.value, 'third attempt draft');
        assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
        if (earlier) {
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true,
            `${earlier}/${thirdMode}: genuine earlier uncertainty remains`);
        } else {
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), false,
            `${earlier}/${thirdMode}: no earlier uncertainty remains`);
        }
        if (thirdMode === 'not-sent') {
          gate.resolve();
          await flush();
          assert.equal(versionReads, 3);
          assert.equal(calls.length, callsBeforeOld + 2, `${earlier}/${thirdMode}: gated version and failed prepare only`);
          assert.equal(state.prepares.length, 3);
          assert.equal(active.statusText.includes(en['chat.turn_not_sent']), true);
          assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
          assert.equal(active.statusText.includes(en[cancelledKey]), false);
          assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), earlier,
            `${earlier}/${thirdMode}: prior reminder only with genuine earlier uncertainty`);
          assert.equal(active.box.value, 'third attempt draft');
        } else {
          active.button.click(); // third Stop with ticket
          await flush();
          assert.deepEqual(state.cancels, ['ticket-token', 'ticket-third']);
          assert.equal(active.statusText.includes(en[warningKey]), true, `${earlier}/${thirdMode}: third Stop shows current warning`);
          const stoppedBox = active.box;
          const writesBeforeThird = active.statusWrites;
          const callsBeforeThird = calls.length;
          const observedThird = cancelThird.promise.then(() => 'resolve', () => 'reject');
          cancelThird.resolve(false);
          assert.equal(await observedThird, 'resolve');
          await flush();
          assert.equal(active.box, stoppedBox);
          assert.ok(active.statusWrites > writesBeforeThird, `${earlier}/${thirdMode}: third cancel false processed in place`);
          assert.equal(calls.length, callsBeforeThird, `${earlier}/${thirdMode}: third cancel receipt makes no bridge calls`);
          if (earlier) {
            assert.equal(active.statusText.includes(en[cancelledKey]), true,
              `${earlier}/${thirdMode}: third pre-handoff false preserves genuine earlier uncertainty`);
            assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
          } else {
            assert.equal(active.statusText.includes(en['chat.turn_cancelled']), true,
              `${earlier}/${thirdMode}: third pre-handoff false is ordinary when no earlier uncertainty`);
            assert.equal(active.statusText.includes(en[cancelledKey]), false);
          }
          assert.equal(active.statusText.includes(en[warningKey]), false);
          assert.equal(active.box.value, 'third attempt draft');
          assert.equal(calls.length, callsBeforeOld + 1, `${earlier}/${thirdMode}: only third Stop cancel call added`);
        }
        const callsBeforeOldReview = calls.length;
        const observedOldReview = oldReview.promise.then(() => 'resolve', () => 'reject');
        oldReview.resolve('OLD REVIEW ANSWER MUST NOT SURFACE');
        assert.equal(await observedOldReview, 'resolve');
        await flush();
        assert.equal(active.html.includes('OLD REVIEW ANSWER MUST NOT SURFACE'), false);
        assert.equal(active.box.value, 'third attempt draft');
        assert.equal(calls.length, callsBeforeOldReview, `${earlier}/${thirdMode}: old review settlement makes no bridge calls`);
        if (earlier) {
          assert.deepEqual(state.prepares, ['prior uncertain draft', 'second attempt draft', 'third attempt draft']);
          assert.deepEqual(state.reviews,
            thirdMode === 'not-sent' ? ['ticket-prior', 'ticket-token'] : ['ticket-prior', 'ticket-token', 'ticket-third']);
        } else {
          assert.deepEqual(state.prepares, ['definite not-sent first draft', 'second attempt draft', 'third attempt draft']);
          assert.deepEqual(state.reviews,
            thirdMode === 'not-sent' ? ['ticket-token'] : ['ticket-token', 'ticket-third']);
        }
        assert.equal(noSendOrSettings(), true);
        const finalCalls = calls.length;
        await flush(12);
        assert.equal(calls.length, finalCalls);
        assertLocalUntouched('test17/' + earlier + '/' + thirdMode);
      }
    }
  } finally {
    bridge.invoke = originalInvoke;
  }
});

const countText = (text, needle) => text.split(needle).length - 1;

function configureState(kind, lang, review, cancel) {
  const state = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: `ticket-cfg-${kind}-${lang}` };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    if (cmd === 'byok_save') throw 'byok_stale';
    if (cmd === 'byok_delete') throw 'byok_request_failed';
    throw new Error('unexpected bridge call ' + cmd);
  };
  return state;
}

async function configureFailureToLocal(lang, kind, active, state, review, cancel, oldDraft) {
  await flush();
  typeInBox(active, oldDraft);
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, [state.ticket]);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [state.ticket]);
  let changes = 0;
  const onChange = () => { changes += 1; };
  byokChanges.addEventListener('change', onChange);
  try {
    if (kind === 'save') await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
    else await assert.rejects(apiModule.api.deleteByok(profileA.keyRef));
  } finally {
    byokChanges.removeEventListener('change', onChange);
  }
  assert.equal(changes, 2, `${lang}/${kind}: one mutation emits exactly two change events`);
  const command = kind === 'save' ? 'byok_save' : 'byok_delete';
  const other = kind === 'save' ? 'byok_delete' : 'byok_save';
  assert.equal(calls.filter(([cmd]) => cmd === command).length, 1, `${lang}/${kind}: actual ${kind} command called once`);
  assert.equal(calls.filter(([cmd]) => cmd === other).length, 0, `${lang}/${kind}: other mutation command not called`);
  await actions['chat-local']();
  await flush();
  return state;
}

test('configuration save and delete failures keep one anonymous local reminder without old content or preview attachment', async () => {
  const oldKeys = ['chat.turn_stopped', 'chat.turn_discarded', 'chat.byok_prior_uncertain', 'chat.byok_cancelled_after_uncertain'];
  for (const lang of ['en', 'zh-CN']) {
    for (const kind of ['save', 'delete']) {
      resetFixture();
      const cat = lang === 'en' ? en : zh;
      const oldDraft = `CONFIG-${lang}-${kind}-OLD-DRAFT-MUST-NOT-RETURN`;
      const review = deferred(), cancel = deferred();
      const state = configureState(kind, lang, review, cancel);
      const active = await openPreviewView(lang, handler);
      await configureFailureToLocal(lang, kind, active, state, review, cancel, oldDraft);
      const reminder = cat['chat.byok_change_prior'];
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${lang}/${kind}: exactly one anonymous reminder node`);
      assert.equal(countText(active.html, reminder), 1, `${lang}/${kind}: exactly one anonymous reminder text`);
      for (const key of oldKeys) assert.equal(active.html.includes(cat[key]), false, `${lang}/${kind}: old warning key absent ${key}`);
      assert.equal(active.html.includes(oldDraft), false, `${lang}/${kind}: old external draft absent`);
      assert.equal(active.html.includes('route-a.invalid'), false, `${lang}/${kind}: old base absent`);
      assert.equal(active.html.includes('Model-Route-A'), false, `${lang}/${kind}: old model absent`);
      assertLocalUntouched(`${lang}/${kind} after settings failure`);
      const writesAfterReturn = active.htmlWrites;
      byokChanges.dispatchEvent(new Event('change'));
      await flush();
      assert.equal(active.htmlWrites, writesAfterReturn, `${lang}/${kind}: repeated change does not redraw local`);
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${lang}/${kind}: repeated change does not duplicate reminder`);
      const beforeCalls = calls.length;
      const beforePrepares = state.prepares.length, beforeReviews = state.reviews.length, beforeCancels = state.cancels.length;
      state.current = profileB;
      await actions['chat-byok']();
      await flush();
      assert.match(active.html, /route-b\.invalid\/v1/, `${lang}/${kind}: new target shown`);
      assert.equal(active.html.includes(reminder), false, `${lang}/${kind}: reminder hidden in BYOK preview`);
      assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${lang}/${kind}: no reminder node in preview`);
      for (const key of oldKeys) assert.equal(active.html.includes(cat[key]), false, `${lang}/${kind}: preview old key absent ${key}`);
      assert.equal(active.statusText, '', `${lang}/${kind}: preview turn status clean`);
      assert.equal(active.box.value, '', `${lang}/${kind}: preview draft empty`);
      assert.equal(active.html.includes('route-a.invalid'), false, `${lang}/${kind}: old target absent in preview`);
      assert.equal(active.html.includes('Model-Route-A'), false, `${lang}/${kind}: old model absent in preview`);
      assert.equal(active.html.includes(oldDraft), false, `${lang}/${kind}: old draft absent in preview`);
      assert.equal(state.prepares.length, beforePrepares, `${lang}/${kind}: no automatic prepare retry`);
      assert.equal(state.reviews.length, beforeReviews, `${lang}/${kind}: no automatic review retry`);
      assert.equal(state.cancels.length, beforeCancels, `${lang}/${kind}: no extra cancel call`);
      assert.equal(calls.length, beforeCalls + 2, `${lang}/${kind}: preview only reads and checks new target`);
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${lang}/${kind}: reminder returns in local chat`);
      assert.equal(countText(active.html, reminder), 1, `${lang}/${kind}: reminder text stays single in local chat`);
      assertLocalUntouched(`${lang}/${kind} after preview return`);
      cancel.resolve(false);
      review.resolve('LATE CONFIG FAILURE ANSWER MUST NOT SURFACE');
      await flush();
      assert.equal(active.html.includes('LATE CONFIG FAILURE ANSWER MUST NOT SURFACE'), false);
    }
  }
});

test('same-ticket cancel false clears only its anonymous source while earlier independent risk remains', async () => {
  resetFixture();
  const laterReview = deferred(), laterCancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-earlier', 'ticket-later'], current: profileA };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.tickets[state.prepares.length - 1]; }
    if (cmd === 'byok_review_turn') {
      state.reviews.push(req.id);
      if (req.id === 'ticket-earlier') throw 'byok_after_handoff';
      return laterReview.promise;
    }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return laterCancel.promise; }
    if (cmd === 'byok_save') throw 'byok_failed';
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView('en', handler);
  await flush();
  typeInBox(active, 'EARLIER-UNCERTAIN-CONFIG-DRAFT');
  active.button.click();
  await flush();
  assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'earlier uncertainty established');
  typeInBox(active, 'LATER-PENDING-CONFIG-DRAFT');
  active.button.click();
  await flush();
  assert.deepEqual(state.prepares, ['EARLIER-UNCERTAIN-CONFIG-DRAFT', 'LATER-PENDING-CONFIG-DRAFT']);
  assert.deepEqual(state.reviews, ['ticket-earlier', 'ticket-later']);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, ['ticket-later']);
  await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
  await actions['chat-local']();
  await flush();
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1);
  assert.equal(countText(active.html, en['chat.byok_change_prior']), 1);
  const writesBeforeReceipt = active.htmlWrites;
  const callsBeforeReceipt = calls.length;
  laterCancel.resolve(false);
  await flush();
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1, 'earlier independent source keeps reminder after newer ticket false');
  assert.equal(countText(active.html, en['chat.byok_change_prior']), 1);
  assert.equal(active.htmlWrites, writesBeforeReceipt, 'retaining reminder does not redraw local chat');
  assert.equal(calls.length, callsBeforeReceipt, 'cancel receipt makes no bridge call');
  assert.equal(active.html.includes('EARLIER-UNCERTAIN-CONFIG-DRAFT'), false);
  assert.equal(active.html.includes('LATER-PENDING-CONFIG-DRAFT'), false);
  assertLocalUntouched('earlier source retained');
  laterReview.resolve('LATE EARLIER-RISK REPLY MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('LATE EARLIER-RISK REPLY MUST NOT SURFACE'), false);
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1);
  assert.equal(calls.length, callsBeforeReceipt, 'late reply makes no bridge call');
});

// Synthetic bridge timing: both tickets are staged and both false receipts are held in JS
// while the test chooses their delivery order; this does not infer unsent from a stale ticket.
test('earlier and later same-ticket cancel false receipts clear only their own anonymous source in either order', async () => {
  for (const order of ['earlier-first', 'later-first']) {
    resetFixture();
    const reviews = { one: deferred(), two: deferred() };
    const cancels = { one: deferred(), two: deferred() };
    const state = { prepares: [], reviews: [], cancels: [], tickets: ['ticket-one', 'ticket-two'], current: profileA };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.tickets[state.prepares.length - 1]; }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-one') return reviews.one.promise;
        if (req.id === 'ticket-two') return reviews.two.promise;
        throw new Error('unexpected ticket ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-one') return cancels.one.promise;
        if (req.id === 'ticket-two') return cancels.two.promise;
        throw new Error('unexpected ticket ' + req.id);
      }
      if (cmd === 'byok_save') throw 'byok_failed';
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    await flush();
    const firstDraft = `ORDER-${order}-FIRST-DRAFT`;
    const secondDraft = `ORDER-${order}-SECOND-DRAFT`;
    typeInBox(active, firstDraft);
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-one']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-one']);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_stopped']), true, `${order}: first pending warning restored`);
    typeInBox(active, secondDraft);
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-one', 'ticket-two']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-one', 'ticket-two']);
    await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
    await actions['chat-local']();
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: one reminder for two sources`);
    const writesBeforeReceipts = active.htmlWrites;
    const callsBeforeReceipts = calls.length;
    const first = order === 'earlier-first' ? 'one' : 'two';
    const second = first === 'one' ? 'two' : 'one';
    cancels[first].resolve(false);
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: first false leaves the other source active`);
    assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: first false does not redraw local`);
    cancels[second].resolve(false);
    await flush();
    assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${order}: second false clears remaining reminder`);
    assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
    assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: both receipts update dedicated node without full redraw`);
    assert.equal(calls.length, callsBeforeReceipts, `${order}: cancel receipts make no bridge calls`);
    assert.equal(active.html.includes(firstDraft), false, `${order}: first draft absent`);
    assert.equal(active.html.includes(secondDraft), false, `${order}: second draft absent`);
    assertLocalUntouched('two-token ' + order);
    reviews.one.resolve('LATE-ONE-' + order);
    reviews.two.resolve('LATE-TWO-' + order);
    await flush();
    assert.equal(active.html.includes('LATE-ONE-' + order), false);
    assert.equal(active.html.includes('LATE-TWO-' + order), false);
    assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${order}: late replies do not revive reminder`);
    assert.equal(calls.length, callsBeforeReceipts, `${order}: late replies make no bridge calls`);
  }
});

test('same-ticket cancel false clears anonymous reminder live without redraw or late answer revival', async () => {
  resetFixture();
  const review = deferred(), cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-live-clear' };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    if (cmd === 'byok_save') throw 'byok_failed';
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView('en', handler);
  await flush();
  typeInBox(active, 'CONFIG-LIVE-CLEAR-DRAFT');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
  await actions['chat-local']();
  await flush();
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1);
  const writesBeforeReceipt = active.htmlWrites;
  const callsBeforeReceipt = calls.length;
  cancel.resolve(false);
  await flush();
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false, 'same-ticket false clears reminder live');
  assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
  assert.equal(active.htmlWrites, writesBeforeReceipt, 'same-ticket clear updates dedicated node without full redraw');
  assert.equal(calls.length, callsBeforeReceipt, 'cancel receipt makes no bridge call');
  assertLocalUntouched('same-ticket live clear');
  assert.equal(active.html.includes('CONFIG-LIVE-CLEAR-DRAFT'), false);
  review.resolve('LATE AFTER LIVE CLEAR MUST NOT SURFACE');
  await flush();
  assert.equal(active.html.includes('LATE AFTER LIVE CLEAR MUST NOT SURFACE'), false);
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false, 'late reply does not revive reminder');
  assert.equal(calls.length, callsBeforeReceipt, 'late reply makes no bridge call');
});

test('Clear conversation removes anonymous reminder and late receipts or config events do not revive it', async () => {
  resetFixture();
  const review = deferred(), cancel = deferred();
  const state = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-clear-all' };
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    if (cmd === 'byok_save') throw 'byok_failed';
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView('en', handler);
  await flush();
  typeInBox(active, 'CONFIG-CLEAR-ALL-DRAFT');
  active.button.click();
  await flush();
  chat.destroy();
  await flush();
  await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
  await actions['chat-local']();
  await flush();
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1);
  await actions['chat-clear']();
  await flush();
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false, 'Clear conversation removes reminder');
  assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
  assert.equal(chat.draftText(), '', 'Clear conversation clears local draft');
  assert.deepEqual(S.chat.messages, [], 'Clear conversation clears local history');
  assert.equal(active.html.includes('LOCAL-HISTORY-MUST-STAY-OUTSIDE'), false);
  assert.equal(active.html.includes('CONFIG-CLEAR-ALL-DRAFT'), false);
  const callsBeforeLate = calls.length;
  const writesAfterClear = active.htmlWrites;
  cancel.resolve(false);
  review.resolve('LATE AFTER CLEAR MUST NOT SURFACE');
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false, 'late events do not revive reminder');
  assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
  assert.equal(chat.draftText(), '', 'late events do not restore local draft');
  assert.deepEqual(S.chat.messages, [], 'late events do not restore local history');
  assert.equal(active.html.includes('LATE AFTER CLEAR MUST NOT SURFACE'), false);
  assert.equal(calls.length, callsBeforeLate, 'late receipts and config event make no bridge call');
  assert.equal(active.htmlWrites, writesAfterClear, 'late events do not redraw local chat');
});

// Synthetic bridge timing: refusal/cancel RPCs may already have completed on the backend;
// the deferred cancel promises hold only the JS receipt callbacks. A reused or expired ticket
// that rejects stale is never treated as proof that the request was not sent.
test('Stop and reachable recheck keep source identity across config change until all sources resolve', async () => {
  for (const mode of ['stop', 'recheck']) {
    for (const bResult of ['false', 'true', 'stale']) {
      resetFixture();
      const reviewA = deferred(), reviewB = deferred();
      const cancelA = deferred(), cancelB = deferred();
      const checkGate = deferred();
      let gatedChecks = 0;
      const state = { prepares: [], reviews: [], cancels: [], current: profileA, tickets: ['ticket-A', 'ticket-B'] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get') return state.current;
        if (cmd === 'byok_check_target') {
          if (mode === 'recheck' && state.reviews.includes('ticket-B') && gatedChecks === 0) {
            gatedChecks += 1;
            return checkGate.promise;
          }
          return state.current;
        }
        if (cmd === 'byok_prepare_turn') {
          state.prepares.push(req.text);
          return state.tickets[state.prepares.length - 1];
        }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-A') return reviewA.promise;
          if (req.id === 'ticket-B') return reviewB.promise;
          throw new Error('unexpected ticket ' + req.id);
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          if (req.id === 'ticket-A') return cancelA.promise;
          if (req.id === 'ticket-B') return cancelB.promise;
          throw new Error('unexpected ticket ' + req.id);
        }
        if (cmd === 'byok_save') throw 'byok_failed';
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      await flush();
      const draftA = `DUAL-${mode}-${bResult}-A-OLD-DRAFT`;
      const draftB = `DUAL-${mode}-${bResult}-B-OLD-DRAFT`;
      typeInBox(active, draftA);
      active.button.click();
      await flush();
      assert.deepEqual(state.reviews, ['ticket-A']);
      chat.destroy();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-A']);
      await actions['chat-byok']();
      await flush();
      assert.equal(active.statusText.includes(en['chat.turn_stopped']), true, `${mode}/${bResult}: A warning restored on same target`);
      typeInBox(active, draftB);
      active.button.click();
      await flush();
      assert.deepEqual(state.prepares, [draftA, draftB]);
      assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
      let recheckPromise = null;
      if (mode === 'stop') {
        active.button.click();
        await flush();
        assert.deepEqual(state.cancels, ['ticket-A', 'ticket-B']);
        assert.equal(active.statusText.includes(en['chat.turn_stopped']), true, `${mode}/${bResult}: B Stop warning active`);
      } else {
        recheckPromise = actions['chat-byok']();
        await flush();
        assert.deepEqual(state.cancels, ['ticket-A', 'ticket-B']);
        assert.equal(gatedChecks, 1, `${mode}/${bResult}: recheck entered checking before receipts`);
      }
      chat.destroy();
      await flush();
      await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${mode}/${bResult}: one anonymous reminder after config change`);
      assert.equal(countText(active.html, en['chat.byok_change_prior']), 1);
      assert.equal(active.html.includes(draftA), false, `${mode}/${bResult}: A draft absent`);
      assert.equal(active.html.includes(draftB), false, `${mode}/${bResult}: B draft absent`);
      assertLocalUntouched(`${mode}/${bResult} after config change`);
      const writesBeforeReceipts = active.htmlWrites;
      const callsBeforeReceipts = calls.length;
      if (bResult === 'false') cancelB.resolve(false);
      else if (bResult === 'true') cancelB.resolve(true);
      else cancelB.reject('byok_stale');
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${mode}/${bResult}: B receipt leaves earlier A source active`);
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${mode}/${bResult}: B receipt does not redraw local`);
      assert.equal(calls.length, callsBeforeReceipts, `${mode}/${bResult}: B receipt makes no bridge call`);
      cancelA.resolve(false);
      await flush();
      if (bResult === 'false') {
        assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${mode}/${bResult}: A false clears final reminder`);
        assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
      } else {
        assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${mode}/${bResult}: B true or stale keeps conservative reminder after A false`);
        assert.equal(active.html.includes(en['chat.byok_change_prior']), true);
      }
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${mode}/${bResult}: receipts update dedicated node without full redraw`);
      assert.equal(calls.length, callsBeforeReceipts, `${mode}/${bResult}: receipts make no extra bridge calls`);
      assert.equal(active.html.includes(draftA), false);
      assert.equal(active.html.includes(draftB), false);
      const expectedAfter = bResult === 'false' ? 0 : 1;
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), expectedAfter, `${mode}/${bResult}: local re-entry preserves cleared or uncleared state`);
      await actions['chat-byok']();
      await flush();
      assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${mode}/${bResult}: preview hides reminder`);
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), expectedAfter, `${mode}/${bResult}: returning local keeps state`);
      if (mode === 'recheck') {
        checkGate.resolve(profileA);
        await flush();
        await recheckPromise;
        await flush();
      }
      reviewA.resolve(`DUAL-${mode}-${bResult}-LATE-A-ANSWER`);
      reviewB.resolve(`DUAL-${mode}-${bResult}-LATE-B-ANSWER`);
      await flush();
      assert.equal(active.html.includes(`DUAL-${mode}-${bResult}-LATE-A-ANSWER`), false);
      assert.equal(active.html.includes(`DUAL-${mode}-${bResult}-LATE-B-ANSWER`), false);
      assert.equal(countText(active.html, 'data-byok-change-prior'), expectedAfter, `${mode}/${bResult}: late replies do not revive or clear reminder`);
      assertLocalUntouched(`${mode}/${bResult} final`);
    }
  }
});

// Synthetic bridge timing: A cancel already completed on the backend and returned false;
// only its JS receipt promise is delayed. B then read the next version and prepared
// successfully. A parallel B cancel rejecting stale is not proof of not sent, so only
// the explicit same-ticket review result byok_cancelled clears B's matching source.
test('explicit cancelled review clears only its matching anonymous source despite parallel stale cancel', async () => {
  for (const order of ['review-cancel-first', 'stale-cancel-first']) {
    resetFixture();
    const reviewA = deferred(), reviewB = deferred();
    const cancelA = deferred(), cancelB = deferred();
    const state = { prepares: [], reviews: [], cancels: [], current: profileA, tickets: ['ticket-A', 'ticket-B'] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') {
        state.prepares.push(req.text);
        return state.tickets[state.prepares.length - 1];
      }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-A') return reviewA.promise;
        if (req.id === 'ticket-B') return reviewB.promise;
        throw new Error('unexpected ticket ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-A') return cancelA.promise;
        if (req.id === 'ticket-B') return cancelB.promise;
        throw new Error('unexpected ticket ' + req.id);
      }
      if (cmd === 'byok_save') throw 'byok_failed';
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    await flush();
    const draftA = `EXPLICIT-${order}-A-OLD-DRAFT`;
    const draftB = `EXPLICIT-${order}-B-OLD-DRAFT`;
    typeInBox(active, draftA);
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A']);
    await actions['chat-byok']();
    await flush();
    typeInBox(active, draftB);
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-A', 'ticket-B']);
    chat.destroy();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-A', 'ticket-B']);
    await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
    await actions['chat-local']();
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: two anonymous sources before receipts`);
    const writesBeforeReceipts = active.htmlWrites;
    const callsBeforeReceipts = calls.length;
    if (order === 'review-cancel-first') {
      reviewB.reject('byok_cancelled');
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: explicit cancelled clears only B source, A remains`);
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: explicit cancelled keeps dedicated node`);
      cancelB.reject('byok_stale');
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: later stale cancel cannot revive B or add identityless hard`);
      cancelA.resolve(false);
      await flush();
      assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${order}: A false clears final anonymous reminder`);
      assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: final source clears dedicated node only`);
      assert.equal(calls.length, callsBeforeReceipts, `${order}: final receipt makes no bridge calls`);
    } else {
      cancelB.reject('byok_stale');
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: stale cancel alone preserves conservative reminder`);
      cancelA.resolve(false);
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${order}: A false first keeps the stale B source visible`);
      assert.equal(active.html.includes(en['chat.byok_change_prior']), true, `${order}: B unknown source still shows local reminder`);
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: A false without clearing B does not redraw local`);
      assert.equal(calls.length, callsBeforeReceipts, `${order}: A false without clearing B makes no bridge calls`);
      reviewB.reject('byok_cancelled');
      await flush();
      assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${order}: later explicit cancelled clears only B source`);
      assert.equal(countText(active.html, 'data-byok-change-prior'), 0);
      assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: final source clears dedicated node only`);
      assert.equal(calls.length, callsBeforeReceipts, `${order}: final receipt makes no bridge calls`);
    }
    assert.equal(active.htmlWrites, writesBeforeReceipts, `${order}: matching source receipts do not full redraw`);
    assert.equal(calls.length, callsBeforeReceipts, `${order}: receipts make no bridge calls`);
    assert.equal(active.html.includes(draftA), false);
    assert.equal(active.html.includes(draftB), false);
    assertLocalUntouched(`${order} after receipts`);
    await actions['chat-local']();
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${order}: re-entry local does not revive reminder`);
    await actions['chat-byok']();
    await flush();
    assert.equal(active.html.includes(en['chat.byok_change_prior']), false, `${order}: preview has no reminder`);
    await actions['chat-local']();
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${order}: second local re-entry stays clear`);
    reviewA.resolve('EXPLICIT-' + order + '-LATE-A-ANSWER');
    await flush();
    assert.equal(active.html.includes('EXPLICIT-' + order + '-LATE-A-ANSWER'), false);
    assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${order}: late old reply does not revive reminder`);
    assertLocalUntouched(`${order} final`);
  }
});

async function armLocalAnonymousRisk(lang, state, review, cancel, draft) {
  handler = async (cmd, req) => {
    if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
    if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
    if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
    if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
    if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
    throw new Error('unexpected bridge call ' + cmd);
  };
  const active = await openPreviewView(lang, handler);
  await flush();
  typeInBox(active, draft);
  active.button.click();
  await flush();
  assert.deepEqual(state.reviews, [state.ticket]);
  chat.destroy();
  await flush();
  assert.deepEqual(state.cancels, [state.ticket]);
  await assert.rejects(apiModule.api.deleteByok(profileA.keyRef));
  await actions['chat-local']();
  await flush();
  assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${lang}: local anonymous reminder rendered`);
  assert.ok(active.closeButton, `${lang}: close button exists`);
  assert.equal(active.closeButton.disabled, false, `${lang}: close button enabled`);
  return active;
}

// Simulated main.js data-action click delegation: the fixture reads the unique rendered
// reminder button start tag, then applies the data-action/disabled/aria-disabled guard and
// registered-action dispatch. This is not the real main.js entry or WebView DOM.
test('local anonymous reminder close button works with empty history and no model while blocking stale generations', async () => {
  assert.equal(en['chat.byok_change_prior_close'], 'Close this reminder');
  assert.equal(zh['chat.byok_change_prior_close'], '关闭此提醒');
  const pendingReviews = [], pendingCancels = [];
  try {
  resetFixture('en');
  S.chat.messages = [];
  S.chat.attachments = [];
  assert.equal(S.instance.state, 'stopped', 'no local model running');
  const review1 = deferred(), cancel1 = deferred();
  pendingReviews.push(review1);
  pendingCancels.push(cancel1);
  const state1 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-close-1' };
  const active = await armLocalAnonymousRisk('en', state1, review1, cancel1, 'CLOSE-EMPTY-HISTORY-DRAFT');
  assert.equal(S.chat.messages.length, 0, 'local history stays empty');
  assert.equal(active.html.includes('data-action="chat-clear" disabled'), true, 'Clear conversation stays disabled on empty history');
  assert.equal(active.closeButtonCount, 1, 'reminder contains exactly one button');
  assert.ok(active.closeButtonStartTag && /^<button\b/.test(active.closeButtonStartTag), 'full rendered button start tag captured');
  assert.equal(active.closeButton.getAttribute('type'), 'button', 'native type=button close control');
  assert.equal(active.closeButton.getAttribute('data-action'), 'chat-byok-change-prior-close', 'rendered data-action attribute');
  assert.equal(active.closeButton.dataset.action, 'chat-byok-change-prior-close', 'dataset action from rendered attribute');
  assert.equal(typeof actions[active.closeButton.dataset.action], 'function', 'close action is registered');
  assert.equal(active.closeButton.disabled, false, 'close control enabled without disabled attribute');
  assert.notEqual(active.closeButton.getAttribute('aria-disabled'), 'true', 'close control not aria-disabled');
  assert.equal(active.closeButton.getAttribute('aria-disabled'), null, 'no aria-disabled attribute on enabled close control');
  assert.equal(active.html.includes(en['chat.byok_change_prior']), true, 'reminder text visible');
  assert.equal(active.html.includes(en['chat.byok_change_prior_close']), true, 'close label visible');
  assert.equal(chat.draftText(), localDraft, 'local draft present');
  assert.equal(active.localInput.value, localDraft, 'draft rendered in local input');
  // Attachments are in-memory array markers only here; no files, IPC, or persistence.
  const attachmentMarker = { name: 'KEEP-ATTACHMENT', size: 7, kind: 'text' };
  S.chat.attachments = [attachmentMarker];
  document.activeElement = active.localInput;
  active.localInput.selectionStart = 2;
  active.localInput.selectionEnd = 5;
  compose.imeStart(active.localInput);
  const down = new Event('mousedown', { cancelable: true });
  active.closeButton.dispatchEvent(down);
  assert.equal(down.defaultPrevented, true, 'mouse press protects active composing input selection');
  assert.equal(document.activeElement, active.localInput, 'mouse press does not steal input focus');
  const oldButton = active.closeButton;
  const writesBefore = active.htmlWrites;
  const callsBefore = calls.length;
  oldButton.click();
  assert.equal(active.notice, null, 'normal delegated click removes reminder');
  assert.equal(active.closeButton, null);
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false);
  assert.equal(active.html.includes('data-byok-change-prior'), false);
  assert.equal(active.htmlWrites, writesBefore, 'close removes dedicated notice without full redraw');
  assert.equal(calls.length, callsBefore, 'close makes no bridge call');
  assert.equal(document.activeElement, active.localInput, 'close preserves input focus');
  assert.equal(active.localInput.selectionStart, 2);
  assert.equal(active.localInput.selectionEnd, 5);
  assert.equal(active.localInput.value, localDraft);
  assert.equal(chat.draftText(), localDraft);
  assert.equal(S.chat.messages.length, 0);
  assert.equal(S.chat.attachments[0], attachmentMarker);
  assert.equal(active.headingFocusCalls.length, 0, 'input focus prevents heading fallback');
  compose.imeEnd(active.localInput);
  // Repeated click on the removed button is inert.
  oldButton.click();
  await flush();
  assert.equal(active.notice, null);
  assert.equal(active.htmlWrites, writesBefore);
  assert.equal(calls.length, callsBefore);
  // Late cancel, late reply, and change events do not revive the closed reminder.
  cancel1.resolve(false);
  review1.resolve('LATE AFTER CLOSE MUST NOT SURFACE');
  byokChanges.dispatchEvent(new Event('change'));
  await flush();
  assert.equal(active.html.includes(en['chat.byok_change_prior']), false);
  assert.equal(active.html.includes('LATE AFTER CLOSE MUST NOT SURFACE'), false);
  assert.equal(active.htmlWrites, writesBefore);
  assert.equal(calls.length, callsBefore);
  assert.equal(chat.draftText(), localDraft);
  S.chat.attachments = [];
  // A later independent risk gets a new generation; the old button and free-floating nodes cannot clear it.
  const review2 = deferred(), cancel2 = deferred();
  pendingReviews.push(review2);
  pendingCancels.push(cancel2);
  const state2 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-close-2' };
  const active2 = await armLocalAnonymousRisk('en', state2, review2, cancel2, 'CLOSE-SECOND-RISK-DRAFT');
  const attachmentMarker2 = { name: 'KEEP-ATTACHMENT-2', size: 9, kind: 'text' };
  S.chat.attachments = [attachmentMarker2];
  assert.ok(active2.closeButton);
  assert.notEqual(active2.closeButton.dataset.riskEpoch, oldButton.dataset.riskEpoch, 'new risk uses new epoch');
  const writes2 = active2.htmlWrites;
  const calls2 = calls.length;
  oldButton.click();
  assert.equal(countText(active2.html, 'data-byok-change-prior'), 1, 'old epoch button cannot clear later reminder');
  assert.equal(active2.htmlWrites, writes2);
  assert.equal(calls.length, calls2);
  const floating = new EventTarget();
  floating.dataset = { action: 'chat-byok-change-prior-close', riskEpoch: active2.notice.dataset.riskEpoch };
  floating.disabled = false;
  floating.getAttribute = () => null;
  floating.closest = () => null;
  floating.click = () => {
    const el = floating.closest('[data-action]');
    if (!el || el.disabled) return;
    if (el.getAttribute('aria-disabled') === 'true') return;
    const act = actions[el.dataset.action];
    if (typeof act === 'function') act(el, { target: el });
  };
  floating.click();
  assert.equal(countText(active2.html, 'data-byok-change-prior'), 1, 'detached free-floating button cannot clear current reminder');
  assert.equal(active2.htmlWrites, writes2);
  assert.equal(calls.length, calls2);
  // Focus currently on the removed button falls back to the Chat heading with preventScroll.
  document.activeElement = active2.closeButton;
  active2.closeButton.click();
  assert.equal(active2.notice, null);
  assert.equal(active2.htmlWrites, writes2, 'focused close still removes only dedicated node');
  assert.deepEqual(active2.headingFocusCalls, [{ preventScroll: true }], 'button focus falls back to heading without scroll');
  assert.equal(document.activeElement, active2.heading);
  assert.equal(chat.draftText(), localDraft);
  assert.equal(S.chat.attachments[0], attachmentMarker2);
  assert.equal(calls.length, calls2);
  } finally {
    for (const cancel of pendingCancels) cancel.resolve(false);
    for (const review of pendingReviews) review.resolve('LATE CLEANUP');
    await flush();
  }
});

test('automatic anonymous reminder removal restores heading focus only from a visible local reminder', async () => {
  const pendingReviews = [], pendingCancels = [];
  try {
  // Focus inside the reminder while local is visible: automatic exact-ticket removal falls back to heading.
  resetFixture('en');
  S.chat.messages = [];
  const review1 = deferred(), cancel1 = deferred();
  pendingReviews.push(review1);
  pendingCancels.push(cancel1);
  const state1 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-auto-1' };
  const active1 = await armLocalAnonymousRisk('en', state1, review1, cancel1, 'AUTO-FOCUS-DRAFT');
  document.activeElement = active1.closeButton;
  const writes1 = active1.htmlWrites;
  const calls1 = calls.length;
  cancel1.resolve(false);
  await flush();
  assert.equal(active1.notice, null, 'exact ticket false removes reminder');
  assert.equal(active1.htmlWrites, writes1, 'automatic removal does not redraw local chat');
  assert.equal(calls.length, calls1, 'automatic removal makes no bridge call');
  assert.deepEqual(active1.headingFocusCalls, [{ preventScroll: true }], 'focused reminder auto-removal falls back to heading');
  assert.equal(document.activeElement, active1.heading);
  // Focus outside the reminder: automatic removal does not steal current control focus.
  resetFixture('en');
  const review2 = deferred(), cancel2 = deferred();
  pendingReviews.push(review2);
  pendingCancels.push(cancel2);
  const state2 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-auto-2' };
  const active2 = await armLocalAnonymousRisk('en', state2, review2, cancel2, 'AUTO-INPUT-FOCUS-DRAFT');
  document.activeElement = active2.localInput;
  active2.localInput.selectionStart = 1;
  active2.localInput.selectionEnd = 4;
  cancel2.resolve(false);
  await flush();
  assert.equal(active2.notice, null);
  assert.equal(document.activeElement, active2.localInput, 'input focus stays when reminder did not own focus');
  assert.equal(active2.localInput.selectionStart, 1);
  assert.equal(active2.localInput.selectionEnd, 4);
  assert.equal(active2.headingFocusCalls.length, 0);
  // Preview / non-visible local state: automatic removal does not focus heading.
  resetFixture('en');
  const review3 = deferred(), cancel3 = deferred();
  pendingReviews.push(review3);
  pendingCancels.push(cancel3);
  const state3 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-auto-3' };
  const active3 = await armLocalAnonymousRisk('en', state3, review3, cancel3, 'AUTO-PREVIEW-FOCUS-DRAFT');
  document.activeElement = active3.closeButton;
  await actions['chat-byok']();
  await flush();
  cancel3.resolve(false);
  await flush();
  assert.equal(active3.notice, null);
  assert.equal(active3.headingFocusCalls.length, 0, 'preview transition never focuses chat heading');
  // Hidden local view: automatic removal does not focus heading.
  resetFixture('en');
  const review4 = deferred(), cancel4 = deferred();
  pendingReviews.push(review4);
  pendingCancels.push(cancel4);
  const state4 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-auto-4' };
  const active4 = await armLocalAnonymousRisk('en', state4, review4, cancel4, 'AUTO-HIDDEN-FOCUS-DRAFT');
  document.activeElement = active4.closeButton;
  active4.view.hidden = true;
  cancel4.resolve(false);
  await flush();
  assert.equal(active4.notice, null);
  assert.equal(active4.headingFocusCalls.length, 0, 'hidden local view does not focus heading');
  // Chinese UI text and delegated close remain available.
  resetFixture('zh-CN');
  S.chat.messages = [];
  const review5 = deferred(), cancel5 = deferred();
  pendingReviews.push(review5);
  pendingCancels.push(cancel5);
  const state5 = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-auto-zh' };
  const active5 = await armLocalAnonymousRisk('zh-CN', state5, review5, cancel5, '关闭提醒中文草稿');
  assert.equal(active5.html.includes(zh['chat.byok_change_prior_close']), true);
  const callsZh = calls.length;
  active5.closeButton.click();
  assert.equal(active5.notice, null);
  assert.equal(calls.length, callsZh);
  assert.equal(chat.draftText(), localDraft);
  } finally {
    for (const cancel of pendingCancels) cancel.resolve(false);
    for (const review of pendingReviews) review.resolve('LATE CLEANUP');
    await flush();
  }
});

// Continuation E: after editing the restored draft, a stale old receipt must not change
// the current edited state or DOM. Configuration failure absorbs only unresolved A.
test('edited restored draft ignores old receipt and configuration failure omits a resolved A source', async () => {
  for (const outcome of ['false', 'true', 'stale']) {
    resetFixture();
    const review = deferred();
    const cancel = deferred();
    try {
      const state = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: `ticket-e-${outcome}` };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
        if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return review.promise; }
        if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancel.promise; }
        if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      await flush();
      typeInBox(active, 'E ORIGINAL DRAFT');
      active.button.click();
      await flush();
      assert.deepEqual(state.reviews, [state.ticket]);
      const recheck = actions['chat-byok']();
      await flush();
      await recheck;
      await flush();
      assert.equal(active.box.value, 'E ORIGINAL DRAFT');
      assert.equal(active.statusText.includes(en['chat.turn_stopped']), true);
      assert.deepEqual(state.cancels, [state.ticket]);
      typeInBox(active, 'E EDITED DRAFT');
      await flush();
      const box = active.box, status = active.status, button = active.button;
      const writesBeforeReceipt = active.htmlWrites;
      const callsBeforeReceipt = calls.length;
      if (outcome === 'false') cancel.resolve(false);
      else if (outcome === 'true') cancel.resolve(true);
      else cancel.reject('byok_stale');
      await flush();
      assert.equal(active.box, box, `${outcome}: edited textarea node stays`);
      assert.equal(active.status, status, `${outcome}: edited status node stays`);
      assert.equal(active.button, button, `${outcome}: button stays`);
      assert.equal(active.box.value, 'E EDITED DRAFT');
      assert.equal(active.statusText.includes(en['chat.turn_stopped']), true, `${outcome}: edited draft keeps conservative warning`);
      assert.equal(active.statusText.includes(en['chat.turn_cancelled']), false);
      assert.equal(active.htmlWrites, writesBeforeReceipt, `${outcome}: stale receipt does not redraw`);
      assert.equal(calls.length, callsBeforeReceipt, `${outcome}: stale receipt makes no bridge call`);
      assert.deepEqual(state.prepares, ['E ORIGINAL DRAFT']);
      assert.deepEqual(state.reviews, [state.ticket]);
      assert.deepEqual(state.cancels, [state.ticket]);
      let changes = 0;
      const onChange = () => { changes += 1; };
      byokChanges.addEventListener('change', onChange);
      try {
        await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
      } finally {
        byokChanges.removeEventListener('change', onChange);
      }
      assert.equal(changes, 2, `${outcome}: real save failure emits exactly two change events`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 1, `${outcome}: actual save attempted once`);
      await actions['chat-local']();
      await flush();
      const expected = outcome === 'false' ? 0 : 1;
      assert.equal(countText(active.html, 'data-byok-change-prior'), expected, `${outcome}: resolved A yields zero anonymous nodes; unknown A yields one`);
      assert.equal(active.html.includes(en['chat.byok_change_prior']), expected === 1);
      assert.equal(active.html.includes('E ORIGINAL DRAFT'), false);
      assert.equal(active.html.includes('E EDITED DRAFT'), false);
      assert.equal(chat.draftText(), localDraft);
      assert.equal(S.chat.messages.length, 1);
      assert.deepEqual(state.prepares, ['E ORIGINAL DRAFT'], `${outcome}: no automatic prepare retry`);
      assert.deepEqual(state.reviews, [state.ticket], `${outcome}: no automatic review retry`);
      assert.deepEqual(state.cancels, [state.ticket], `${outcome}: no extra cancel`);
      review.resolve('E LATE ANSWER MUST NOT SURFACE');
      await flush();
      assert.equal(active.html.includes('E LATE ANSWER MUST NOT SURFACE'), false);
      assert.equal(countText(active.html, 'data-byok-change-prior'), expected);
    } finally {
      cancel.resolve(false);
      review.resolve('LATE CLEANUP');
      await flush();
    }
  }
});

// Continuation R: retry B is pending while old A false arrives; B wait/prior and nodes stay
// unchanged. Configuration failure absorbs only B; B false clears it, B true/stale keeps it.
test('pending retry B isolates old A receipt and configuration failure absorbs only B source', async () => {
  for (const outcome of ['false', 'true', 'stale']) {
    resetFixture();
    const reviewA = deferred(), reviewB = deferred();
    const cancelA = deferred(), cancelB = deferred();
    try {
      const state = { prepares: [], reviews: [], cancels: [], current: profileA, tickets: ['ticket-r-A', 'ticket-r-B'] };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.tickets[state.prepares.length - 1]; }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-r-A') return reviewA.promise;
          if (req.id === 'ticket-r-B') return reviewB.promise;
          throw new Error('unexpected ticket ' + req.id);
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          if (req.id === 'ticket-r-A') return cancelA.promise;
          if (req.id === 'ticket-r-B') return cancelB.promise;
          throw new Error('unexpected ticket ' + req.id);
        }
        if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      await flush();
      typeInBox(active, 'R A DRAFT');
      active.button.click();
      await flush();
      assert.deepEqual(state.reviews, ['ticket-r-A']);
      active.button.click();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-r-A']);
      typeInBox(active, 'R B DRAFT');
      active.button.click();
      await flush();
      assert.deepEqual(state.prepares, ['R A DRAFT', 'R B DRAFT']);
      assert.deepEqual(state.reviews, ['ticket-r-A', 'ticket-r-B']);
      const boxB = active.box, statusNodeB = active.status, buttonB = active.button;
      const htmlB = active.html;
      const writesBeforeOld = active.htmlWrites;
      const callsBeforeOld = calls.length;
      assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'B waiting status');
      assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true, 'B prior warning from pending A');
      cancelA.resolve(false);
      await flush();
      assert.equal(active.box, boxB, 'A stale false keeps B textarea node');
      assert.equal(active.status, statusNodeB, 'A stale false keeps B status node');
      assert.equal(active.button, buttonB, 'A stale false keeps B button');
      assert.equal(active.html, htmlB, 'A stale false keeps B rendered state');
      assert.equal(active.statusText.includes(en['chat.turn_wait']), true);
      assert.equal(active.statusText.includes(en['chat.byok_prior_uncertain']), true);
      assert.equal(active.htmlWrites, writesBeforeOld, 'A stale false does not redraw B');
      assert.equal(calls.length, callsBeforeOld, 'A stale false makes no bridge call');
      let changes = 0;
      const onChange = () => { changes += 1; };
      byokChanges.addEventListener('change', onChange);
      try {
        await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
      } finally {
        byokChanges.removeEventListener('change', onChange);
      }
      assert.equal(changes, 2, `${outcome}: real save failure emits exactly two change events`);
      assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 1, 'actual save attempted once');
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 1, 'only B unresolved source produces one anonymous reminder');
      assert.equal(active.html.includes(en['chat.byok_change_prior']), true);
      assert.equal(active.html.includes('R A DRAFT'), false);
      assert.equal(active.html.includes('R B DRAFT'), false);
      assert.equal(chat.draftText(), localDraft);
      assert.equal(S.chat.messages.length, 1);
      assert.deepEqual(state.prepares, ['R A DRAFT', 'R B DRAFT'], 'no automatic prepare retry');
      assert.deepEqual(state.reviews, ['ticket-r-A', 'ticket-r-B'], 'no automatic review retry');
      assert.deepEqual(state.cancels, ['ticket-r-A', 'ticket-r-B'], 'only A Stop and B config cancel calls');
      const writesAfterLocal = active.htmlWrites;
      const callsAfterConfig = calls.length;
      if (outcome === 'false') cancelB.resolve(false);
      else if (outcome === 'true') cancelB.resolve(true);
      else cancelB.reject('byok_stale');
      await flush();
      const expected = outcome === 'false' ? 0 : 1;
      assert.equal(countText(active.html, 'data-byok-change-prior'), expected, `B ${outcome}: only B source resolution controls reminder`);
      assert.equal(active.html.includes(en['chat.byok_change_prior']), expected === 1);
      assert.equal(active.htmlWrites, writesAfterLocal, `B ${outcome}: receipt updates dedicated node only`);
      assert.equal(calls.length, callsAfterConfig, `B ${outcome}: receipt makes no bridge call`);
      assert.equal(active.html.includes('R A DRAFT'), false);
      assert.equal(active.html.includes('R B DRAFT'), false);
      reviewA.resolve('R LATE A ANSWER MUST NOT SURFACE');
      reviewB.resolve('R LATE B ANSWER MUST NOT SURFACE');
      await flush();
      assert.equal(active.html.includes('R LATE A ANSWER MUST NOT SURFACE'), false);
      assert.equal(active.html.includes('R LATE B ANSWER MUST NOT SURFACE'), false);
      assert.equal(countText(active.html, 'data-byok-change-prior'), expected);
      assert.equal(calls.length, callsAfterConfig, `B ${outcome}: late replies make no bridge calls`);
      assert.equal(chat.draftText(), localDraft);
      assert.equal(S.chat.messages.length, 1);
    } finally {
      cancelA.resolve(false);
      cancelB.resolve(false);
      reviewA.resolve('LATE CLEANUP A');
      reviewB.resolve('LATE CLEANUP B');
      await flush();
    }
  }
});

// Continuation 193: an explicitly resolved inherited A token must not hide B's
// independent post-handoff failure risk when configuration changes via Settings.
// Configuration failure is simulated through the real api.saveByok wrapper and
// synthetic bridge, not a real Settings form or WebView.
test('resolved inherited source does not hide independent B after-handoff risk on configuration failure', async () => {
  for (const resolvedBy of ['stop-false', 'review-cancelled']) {
    for (const bFailure of ['byok_after_handoff', 'byok_request_failed']) {
      for (const trigger of ['settings-destroy', 'direct']) {
        resetFixture();
        const reviewA = deferred();
        const cancelA = deferred();
        try {
          const state = { prepares: [], reviews: [], cancels: [], current: profileA, tickets: ['ticket-193-A', 'ticket-193-B'] };
          handler = async (cmd, req) => {
            if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
            if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.tickets[state.prepares.length - 1]; }
            if (cmd === 'byok_review_turn') {
              state.reviews.push(req.id);
              if (req.id === 'ticket-193-A') return reviewA.promise;
              if (req.id === 'ticket-193-B') throw bFailure;
              throw new Error('unexpected ticket ' + req.id);
            }
            if (cmd === 'byok_cancel_turn') {
              state.cancels.push(req.id);
              if (req.id === 'ticket-193-A') return cancelA.promise;
              throw new Error('unexpected cancel ' + req.id);
            }
            if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
            throw new Error('unexpected bridge call ' + cmd);
          };
          const active = await openPreviewView('en', handler);
          await flush();
          typeInBox(active, '193 A DRAFT');
          active.button.click();
          await flush();
          active.button.click();
          await flush();
          assert.deepEqual(state.cancels, ['ticket-193-A']);
          const recheck = actions['chat-byok']();
          await flush();
          await recheck;
          await flush();
          if (resolvedBy === 'stop-false') {
            cancelA.resolve(false);
            await flush();
          } else {
            reviewA.reject('byok_cancelled');
            await flush();
          }
          assert.equal(active.statusText.includes(en['chat.turn_stopped']), true, 'resolved A source stays inherited in current state');
          typeInBox(active, '193 B HANDOFF DRAFT');
          active.button.click();
          await flush();
          assert.deepEqual(state.prepares, ['193 A DRAFT', '193 B HANDOFF DRAFT']);
          assert.deepEqual(state.reviews, ['ticket-193-A', 'ticket-193-B']);
          const statusKey = bFailure === 'byok_after_handoff' ? 'chat.turn_discarded' : 'chat.turn_failed';
          assert.equal(active.statusText.includes(en[statusKey]), true, 'independent B risk visible before Settings');
          // After B fails, only edit the draft; do not start a third ticket.
          typeInBox(active, '193 B EDITED AFTER FAILURE');
          await flush();
          assert.equal(active.box.value, '193 B EDITED AFTER FAILURE');
          assert.deepEqual(state.prepares, ['193 A DRAFT', '193 B HANDOFF DRAFT'], 'edit starts no third prepare');
          assert.deepEqual(state.reviews, ['ticket-193-A', 'ticket-193-B'], 'edit starts no third review');
          if (trigger === 'settings-destroy') {
            chat.destroy();
            await flush();
          }
          let changes = 0;
          const onChange = () => { changes += 1; };
          byokChanges.addEventListener('change', onChange);
          try {
            await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
          } finally {
            byokChanges.removeEventListener('change', onChange);
          }
          assert.equal(changes, 2, 'real save failure emits exactly two change events');
          assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 1, 'actual save attempted once');
          await actions['chat-local']();
          await flush();
          assert.equal(countText(active.html, 'data-byok-change-prior'), 1, `${resolvedBy}/${bFailure}/${trigger}: independent B risk yields one anonymous reminder`);
          assert.equal(active.html.includes(en['chat.byok_change_prior']), true);
          assert.equal(active.html.includes('193 A DRAFT'), false);
          assert.equal(active.html.includes('193 B HANDOFF DRAFT'), false);
          assert.equal(active.html.includes('193 B EDITED AFTER FAILURE'), false);
          assert.equal(chat.draftText(), localDraft);
          assert.equal(S.chat.messages.length, 1);
          assert.deepEqual(state.prepares, ['193 A DRAFT', '193 B HANDOFF DRAFT'], 'no automatic prepare retry');
          assert.deepEqual(state.reviews, ['ticket-193-A', 'ticket-193-B'], 'no automatic review retry');
          assert.ok(state.cancels.includes('ticket-193-A'));
        } finally {
          cancelA.resolve(false);
          reviewA.resolve('LATE CLEANUP 193 A');
          await flush();
        }
      }
    }
  }
});

test('independent B handoff risk survives when the last older inherited source is later resolved false', async () => {
  resetFixture();
  const reviewA = deferred();
  const cancelA = deferred();
  try {
    const state = { prepares: [], reviews: [], cancels: [], current: profileA, tickets: ['ticket-193-multi-A', 'ticket-193-multi-B'] };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.tickets[state.prepares.length - 1]; }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-193-multi-A') return reviewA.promise;
        if (req.id === 'ticket-193-multi-B') throw 'byok_after_handoff';
        throw new Error('unexpected ticket ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-193-multi-A') return cancelA.promise;
        throw new Error('unexpected cancel ' + req.id);
      }
      if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    await flush();
    typeInBox(active, '193 MULTI A DRAFT');
    active.button.click();
    await flush();
    active.button.click();
    await flush();
    assert.deepEqual(state.cancels, ['ticket-193-multi-A']);
    typeInBox(active, '193 MULTI B DRAFT');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['193 MULTI A DRAFT', '193 MULTI B DRAFT']);
    assert.deepEqual(state.reviews, ['ticket-193-multi-A', 'ticket-193-multi-B']);
    assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
    cancelA.resolve(false);
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_discarded']), true, 'resolving old A source does not clear independent B risk');
    assert.equal(state.prepares.length, 2, 'no automatic prepare retry');
    assert.equal(state.reviews.length, 2, 'no automatic review retry');
    chat.destroy();
    await flush();
    await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
    await actions['chat-local']();
    await flush();
    assert.equal(countText(active.html, 'data-byok-change-prior'), 1, 'independent B hard risk remains after last older source resolves');
    assert.equal(active.html.includes('193 MULTI A DRAFT'), false);
    assert.equal(active.html.includes('193 MULTI B DRAFT'), false);
    assert.equal(chat.draftText(), localDraft);
    assert.equal(S.chat.messages.length, 1);
  } finally {
    cancelA.resolve(false);
    reviewA.resolve('LATE CLEANUP MULTI A');
    await flush();
  }
});

test('resolved inherited source without independent B risk yields zero anonymous reminders', async () => {
  for (const resolvedBy of ['stop-false', 'review-cancelled']) {
    resetFixture();
    const reviewA = deferred();
    const cancelA = deferred();
    try {
      const state = { prepares: [], reviews: [], cancels: [], current: profileA, ticket: 'ticket-193-only-A' };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return state.ticket; }
        if (cmd === 'byok_review_turn') { state.reviews.push(req.id); return reviewA.promise; }
        if (cmd === 'byok_cancel_turn') { state.cancels.push(req.id); return cancelA.promise; }
        if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      await flush();
      typeInBox(active, '193 ONLY A DRAFT');
      active.button.click();
      await flush();
      active.button.click();
      await flush();
      const recheck = actions['chat-byok']();
      await flush();
      await recheck;
      await flush();
      if (resolvedBy === 'stop-false') {
        cancelA.resolve(false);
        await flush();
      } else {
        reviewA.reject('byok_cancelled');
        await flush();
      }
      chat.destroy();
      await flush();
      await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
      await actions['chat-local']();
      await flush();
      assert.equal(countText(active.html, 'data-byok-change-prior'), 0, `${resolvedBy}: no independent B risk yields zero anonymous reminders`);
      assert.equal(active.html.includes(en['chat.byok_change_prior']), false);
      assert.equal(active.html.includes('193 ONLY A DRAFT'), false);
      assert.equal(chat.draftText(), localDraft);
      assert.equal(S.chat.messages.length, 1);
      assert.deepEqual(state.prepares, ['193 ONLY A DRAFT']);
      assert.deepEqual(state.reviews, ['ticket-193-only-A']);
    } finally {
      cancelA.resolve(false);
      reviewA.resolve('LATE CLEANUP ONLY A');
      await flush();
    }
  }
});

// Continuation 194/195: shared real-local render checks and exact ticket accounting.
function assertNoticeConsistency(active, expectedCount, context) {
  const nodes = active.view.querySelectorAll('[data-byok-change-prior]');
  assert.equal(nodes.length, expectedCount, `${context}: view.querySelectorAll notice count ${expectedCount}`);
  assert.equal(countText(active.html, 'data-byok-change-prior'), expectedCount, `${context}: rendered notice marker count ${expectedCount}`);
  assert.equal(active.html.includes(en['chat.byok_change_prior']), expectedCount === 1, `${context}: reminder text presence matches ${expectedCount}`);
  if (expectedCount === 1) {
    assert.ok(active.notice, `${context}: current notice pointer exists`);
    assert.equal(nodes[0], active.notice, `${context}: querySelectorAll returns current notice pointer`);
  } else {
    assert.equal(active.notice, null, `${context}: notice pointer absent`);
  }
}

function assertRealLocalRender(active, historyBefore, oldTexts, context) {
  assert.equal(active.html.includes('id="chat-in"'), true, `${context}: chat-in rendered`);
  assert.equal(active.html.includes('id="byok-text"'), false, `${context}: byok-text absent in local chat`);
  assert.ok(active.localInput, `${context}: localInput node captured`);
  assert.equal(active.view.querySelector('#chat-in'), active.localInput, `${context}: chat-in is the actual local input node`);
  assert.equal(active.localInput.value, localDraft, `${context}: actual localInput value equals localDraft`);
  assert.equal(chat.draftText(), localDraft, `${context}: draftText equals localDraft`);
  assert.deepEqual(S.chat.messages, historyBefore, `${context}: preloaded local history deep-equals original snapshot`);
  for (const text of oldTexts) assert.equal(active.html.includes(text), false, `${context}: old draft absent ${text}`);
}

async function failConfigAndReturnLocal(active, expectedNotice, historyBefore, oldTexts, context) {
  let changes = 0;
  const onChange = () => { changes += 1; };
  byokChanges.addEventListener('change', onChange);
  try {
    await assert.rejects(apiModule.api.saveByok({ baseUrl: profileA.baseUrl, model: profileA.model, apiKey: 'synthetic-config-key', previousRef: profileA.keyRef }));
  } finally {
    byokChanges.removeEventListener('change', onChange);
  }
  assert.equal(changes, 2, `${context}: configuration failure emits exactly two change events`);
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 1, `${context}: exactly one actual byok_save`);
  await flush();
  // Baseline immediately before the real local-return render, after save failure settled.
  const writesBeforeLocal = active.htmlWrites;
  await actions['chat-local']();
  await flush();
  const writesAfterLocal = active.htmlWrites;
  assert.equal(writesAfterLocal, writesBeforeLocal + 1, `${context}: local route actually rendered once (${writesBeforeLocal} -> ${writesAfterLocal})`);
  assertRealLocalRender(active, historyBefore, oldTexts, context);
  assertNoticeConsistency(active, expectedNotice, context);
  return { writesAfterLocal, noticePointer: active.notice };
}

function assertExactTicketCalls(state, expectedPrepares, expectedReviews, expectedCancels, context) {
  assert.deepEqual(state.prepares, expectedPrepares, `${context}: exact prepare texts at end`);
  assert.deepEqual(state.reviews, expectedReviews, `${context}: exact review tickets at end`);
  assert.deepEqual(state.cancels, expectedCancels, `${context}: exact cancel tickets at end`);
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_prepare_turn').length, expectedPrepares.length, `${context}: exact prepare call count`);
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_review_turn').length, expectedReviews.length, `${context}: exact review call count`);
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_cancel_turn').length, expectedCancels.length, `${context}: exact cancel call count`);
  assert.equal(calls.filter(([cmd]) => cmd === 'byok_save').length, 1, `${context}: exactly one save call at end`);
}

async function settleLateAAndRecheck(active, baseline, expectedNotice, historyBefore, oldTexts, context, settle) {
  const writesBeforeLate = active.htmlWrites;
  const pointerBefore = active.notice;
  // The single independent A cancel deferred is settled late; B/C never share it.
  settle();
  await flush();
  assert.equal(active.htmlWrites, writesBeforeLate, `${context}: late A settlement does not redraw local`);
  assert.equal(active.notice, pointerBefore, `${context}: notice pointer unchanged after late A settlement`);
  assert.equal(active.notice, baseline.noticePointer, `${context}: baseline notice pointer unchanged after late A settlement`);
  assertRealLocalRender(active, historyBefore, oldTexts, `${context} after late settlement`);
  assertNoticeConsistency(active, expectedNotice, `${context} after late settlement`);
}

// Continuation 194/195: when only an explicitly resolved token remains, a B cancelled
// review must not synthesize a new hard source from CANCELLED_AFTER_UNCERTAIN.
test('explicit cancelled A and B leave zero anonymous reminder when only resolved token remains', async () => {
  for (const order of ['stale-first', 'review-first', 'stale-after-local']) {
    resetFixture();
    const historyBefore = JSON.parse(JSON.stringify(S.chat.messages));
    const reviewA = deferred();
    const reviewB = deferred();
    const cancelA = deferred();
    try {
      const state = { prepares: [], reviews: [], cancels: [], current: profileA };
      handler = async (cmd, req) => {
        if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
        if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return `ticket-194-${state.prepares.length}`; }
        if (cmd === 'byok_review_turn') {
          state.reviews.push(req.id);
          if (req.id === 'ticket-194-1') return reviewA.promise;
          if (req.id === 'ticket-194-2') return reviewB.promise;
          throw new Error('unexpected review ticket ' + req.id);
        }
        if (cmd === 'byok_cancel_turn') {
          state.cancels.push(req.id);
          if (req.id === 'ticket-194-1') return cancelA.promise;
          throw new Error('unexpected cancel ticket ' + req.id);
        }
        if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
        throw new Error('unexpected bridge call ' + cmd);
      };
      const active = await openPreviewView('en', handler);
      await flush();
      typeInBox(active, '194 A DRAFT');
      active.button.click();
      await flush();
      active.button.click();
      await flush();
      assert.deepEqual(state.cancels, ['ticket-194-1']);
      if (order === 'stale-first') {
        cancelA.reject('byok_stale');
        await flush();
        reviewA.reject('byok_cancelled');
        await flush();
      } else if (order === 'review-first') {
        reviewA.reject('byok_cancelled');
        await flush();
        cancelA.reject('byok_stale');
        await flush();
      } else {
        reviewA.reject('byok_cancelled');
        await flush();
      }
      typeInBox(active, '194 B DRAFT');
      active.button.click();
      await flush();
      assert.deepEqual(state.prepares, ['194 A DRAFT', '194 B DRAFT']);
      assert.deepEqual(state.reviews, ['ticket-194-1', 'ticket-194-2']);
      assert.equal(active.statusText.includes(en['chat.turn_wait']), true, `${order}: B review pending is consumed before leave`);
      reviewB.reject('byok_cancelled');
      await flush();
      assert.equal(active.statusText.includes(en['chat.turn_wait']), false, `${order}: no turn_wait before leaving`);
      assert.equal(active.statusText.includes(en['chat.byok_cancelled_after_uncertain']), true, 'B cancelled shows cancelled-after-uncertain state');
      assert.deepEqual(state.prepares, ['194 A DRAFT', '194 B DRAFT']);
      assert.deepEqual(state.reviews, ['ticket-194-1', 'ticket-194-2']);
      assert.deepEqual(state.cancels, ['ticket-194-1']);
      chat.destroy();
      await flush();
      const baseline = await failConfigAndReturnLocal(active, 0, historyBefore, ['194 A DRAFT', '194 B DRAFT'], order);
      await settleLateAAndRecheck(active, baseline, 0, historyBefore, ['194 A DRAFT', '194 B DRAFT'], order, () => cancelA.reject('byok_stale'));
      assertExactTicketCalls(state, ['194 A DRAFT', '194 B DRAFT'], ['ticket-194-1', 'ticket-194-2'], ['ticket-194-1'], order);
    } finally {
      cancelA.resolve(false);
      reviewA.resolve('LATE CLEANUP 194 A');
      reviewB.resolve('LATE CLEANUP 194 B');
      await flush();
    }
  }
});

test('explicit cancelled B then C does not synthesize fake hard from resolved source', async () => {
  resetFixture();
  const historyBefore = JSON.parse(JSON.stringify(S.chat.messages));
  const reviewA = deferred();
  const reviewB = deferred();
  const reviewC = deferred();
  const cancelA = deferred();
  try {
    const state = { prepares: [], reviews: [], cancels: [], current: profileA };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return `ticket-194-${state.prepares.length}`; }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-194-1') return reviewA.promise;
        if (req.id === 'ticket-194-2') return reviewB.promise;
        if (req.id === 'ticket-194-3') return reviewC.promise;
        throw new Error('unexpected review ticket ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-194-1') return cancelA.promise;
        throw new Error('unexpected cancel ticket ' + req.id);
      }
      if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    await flush();
    typeInBox(active, '194 C-A DRAFT');
    active.button.click();
    await flush();
    active.button.click();
    await flush();
    reviewA.reject('byok_cancelled');
    await flush();
    typeInBox(active, '194 C-B DRAFT');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'B pending before cancellation arrives');
    reviewB.reject('byok_cancelled');
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), false, 'B cancellation consumed before C/leave');
    assert.deepEqual(state.reviews, ['ticket-194-1', 'ticket-194-2']);
    typeInBox(active, '194 C-C DRAFT');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'C pending before cancellation arrives');
    reviewC.reject('byok_cancelled');
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), false, 'C cancellation consumed before leave');
    assert.equal(active.statusText.includes(en['chat.byok_cancelled_after_uncertain']), true, 'C cancelled keeps cancelled-after-uncertain state without hard');
    chat.destroy();
    await flush();
    const baseline = await failConfigAndReturnLocal(active, 0, historyBefore, ['194 C-A DRAFT', '194 C-B DRAFT', '194 C-C DRAFT'], 'B then C');
    await settleLateAAndRecheck(active, baseline, 0, historyBefore, ['194 C-A DRAFT', '194 C-B DRAFT', '194 C-C DRAFT'], 'B then C', () => cancelA.reject('byok_stale'));
    assertExactTicketCalls(state, ['194 C-A DRAFT', '194 C-B DRAFT', '194 C-C DRAFT'], ['ticket-194-1', 'ticket-194-2', 'ticket-194-3'], ['ticket-194-1'], 'B then C');
  } finally {
    cancelA.resolve(false);
    reviewA.resolve('LATE CLEANUP 194 C-A');
    reviewB.resolve('LATE CLEANUP 194 C-B');
    reviewC.resolve('LATE CLEANUP 194 C-C');
    await flush();
  }
});

test('resolved token alongside independent earlier risk keeps one anonymous reminder', async () => {
  resetFixture();
  const historyBefore = JSON.parse(JSON.stringify(S.chat.messages));
  const reviewA = deferred();
  const reviewB = deferred();
  const cancelA = deferred();
  try {
    const state = { prepares: [], reviews: [], cancels: [], current: profileA };
    handler = async (cmd, req) => {
      if (cmd === 'byok_get' || cmd === 'byok_check_target') return state.current;
      if (cmd === 'byok_prepare_turn') { state.prepares.push(req.text); return `ticket-194-p${state.prepares.length}`; }
      if (cmd === 'byok_review_turn') {
        state.reviews.push(req.id);
        if (req.id === 'ticket-194-p1') throw 'byok_after_handoff';
        if (req.id === 'ticket-194-p2') return reviewA.promise;
        if (req.id === 'ticket-194-p3') return reviewB.promise;
        throw new Error('unexpected review ticket ' + req.id);
      }
      if (cmd === 'byok_cancel_turn') {
        state.cancels.push(req.id);
        if (req.id === 'ticket-194-p2') return cancelA.promise;
        throw new Error('unexpected cancel ticket ' + req.id);
      }
      if (cmd === 'byok_save' || cmd === 'byok_delete') throw 'byok_failed';
      throw new Error('unexpected bridge call ' + cmd);
    };
    const active = await openPreviewView('en', handler);
    await flush();
    typeInBox(active, '194 PRIOR DRAFT');
    active.button.click();
    await flush();
    assert.deepEqual(state.reviews, ['ticket-194-p1']);
    assert.equal(active.statusText.includes(en['chat.turn_discarded']), true);
    typeInBox(active, '194 A DRAFT');
    active.button.click();
    await flush();
    assert.deepEqual(state.prepares, ['194 PRIOR DRAFT', '194 A DRAFT']);
    active.button.click();
    await flush();
    reviewA.reject('byok_cancelled');
    await flush();
    typeInBox(active, '194 B DRAFT');
    active.button.click();
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), true, 'B pending before cancellation arrives');
    reviewB.reject('byok_cancelled');
    await flush();
    assert.equal(active.statusText.includes(en['chat.turn_wait']), false, 'B cancellation consumed before leave');
    assert.deepEqual(state.reviews, ['ticket-194-p1', 'ticket-194-p2', 'ticket-194-p3']);
    assert.equal(active.statusText.includes(en['chat.byok_cancelled_after_uncertain']), true);
    chat.destroy();
    await flush();
    const baseline = await failConfigAndReturnLocal(active, 1, historyBefore, ['194 PRIOR DRAFT', '194 A DRAFT', '194 B DRAFT'], 'earlier risk');
    await settleLateAAndRecheck(active, baseline, 1, historyBefore, ['194 PRIOR DRAFT', '194 A DRAFT', '194 B DRAFT'], 'earlier risk', () => cancelA.reject('byok_stale'));
    assertExactTicketCalls(state, ['194 PRIOR DRAFT', '194 A DRAFT', '194 B DRAFT'], ['ticket-194-p1', 'ticket-194-p2', 'ticket-194-p3'], ['ticket-194-p2'], 'earlier risk');
  } finally {
    cancelA.resolve(false);
    reviewA.resolve('LATE CLEANUP 194 PRIOR A');
    reviewB.resolve('LATE CLEANUP 194 PRIOR B');
    await flush();
  }
});
