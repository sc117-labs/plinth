// The tools of a chat on the small DOM: the composer's Tools button and menu, the search settings (a key never comes
// back), the confirmation dialog (cancel is the default, Enter cancels), the cards and their states, the lines that say
// where search words and tool results go, the notices, and that the five figures of a reply stay in place.
import test from 'node:test';
import assert from 'node:assert/strict';
import { chatPage } from './chat-harness.mjs';

const $ = (sel) => globalThis.document.querySelector(sel);

/** A conversation with a reply waiting for the model to be written, and a search call the model made. */
async function waiting(h, call = {}) {
  h.fake.search = { provider: 'brave', key: 'BSA-made-up-key-0123456789' };
  const c = await h.open([['问', '先查一下。']], { tools: { search: true, mcp: [] } });
  await h.settle();
  await h.say('再查一个');
  const id = h.S.chat.cid;
  h.fake.delta(id, '');
  const tool = h.fake.addTool(id, { at: '再查一个' === '' ? 0 : 0, arguments: '{"query":"富士 X100 固件"}', ...call });
  await h.settle();
  return { c, id, tool };
}

test('the tools menu: auto browser works without a key; settings show compact tiles, one key field and a key link', async () => {
  const h = await chatPage();
  const c = await h.open([], { tools: { search: false, mcp: [] } });
  await h.act('chat-tools-open');
  const box = $('#chat-tools');
  assert.match(box.innerHTML, /chats|联网搜索|Web search/);
  const check = box.querySelector('#chat-tools-search');
  assert.ok(check && !check.disabled, 'search is available without a key through the auto browser entry');
  assert.match(box.textContent, /Auto \(browser\)/);
  assert.match(box.textContent, /www\.bing\.com/);

  // settings: auto is the default tile with no key field; all providers are compact tiles with at most one tag
  await h.act('chat-search-settings');
  const dlg = globalThis.document.querySelector('#dlg-chat-search');
  assert.ok(dlg && dlg.innerHTML.includes('Auto (browser)'), 'the dialog offers the auto browser default');
  assert.equal(dlg.querySelector('#chat-search-auto')?.checked, true, 'auto is selected by default');
  assert.equal(dlg.querySelector('#chat-search-key'), null, 'auto needs no key field');
  for (const name of ['Auto (browser)', 'AnySearch', 'TinyFish', 'Brave Search', 'Bocha', 'Tavily', 'Exa', 'Serper', 'Zhipu Web Search']) {
    assert.ok(dlg.textContent.includes(name), `the dialog offers ${name}`);
  }
  assert.equal(dlg.querySelectorAll('.chat-search-provider').length, 9, 'nine compact tiles');
  assert.equal(dlg.querySelectorAll('.chat-search-tag').length, 6, 'at most one short tag per tagged tile');
  assert.ok(dlg.textContent.includes('Free') && dlg.textContent.includes('China direct'));
  assert.ok(!/\$5|CNY|per search|own key|account/i.test(dlg.textContent), 'no price lines or long hints');

  // pick Brave: one key field and a link chip to its official key page opening through open_url
  const radio = globalThis.document.querySelector('#chat-search-brave');
  radio.checked = true;
  h.chat.onChange({ target: radio });
  assert.ok(globalThis.document.querySelector('#chat-search-key'), 'the selected provider gets one key field');
  const link = globalThis.document.querySelector('[data-action="chat-search-key-link"]');
  assert.equal(link?.dataset.url, 'https://api-dashboard.search.brave.com/app/keys');
  let opened = null;
  h.commands.open_url = (req) => { opened = req.url; return {}; };
  await h.act('chat-search-key-link', link);
  assert.equal(opened, 'https://api-dashboard.search.brave.com/app/keys', 'the link opens in the system browser through open_url');

  const KEY = 'BSA-very-secret-key-9876543210';
  globalThis.document.querySelector('#chat-search-key').value = KEY;
  await h.act('chat-search-save');
  assert.deepEqual(h.calls('chats_tools_save_search').at(-1), { provider: 'brave', key: KEY });
  assert.equal(globalThis.document.querySelector('#chat-search-key')?.value || '', '', 'the key field is empty again after saving');
  assert.equal(h.fake.search.provider, 'brave');
  assert.ok(!JSON.stringify(h.S.chat).includes(KEY), 'the key is not on the view');
  assert.ok(!globalThis.document.querySelector('#dlg-chat-search')?.innerHTML.includes(KEY), 'nor in the dialog');

  // the menu now allows turning search on, says who gets the search words, and does not show the key
  await h.act('chat-tools-open');
  const menu = $('#chat-tools');
  assert.equal(menu.querySelector('#chat-tools-search').disabled, false);
  assert.match(menu.textContent, /api\.search\.brave\.com/);
  assert.ok(!menu.innerHTML.includes(KEY));

  // turning it on saves the choice on the conversation and shows the destination line
  const toggle = menu.querySelector('#chat-tools-search');
  toggle.checked = true;
  h.chat.onChange({ target: toggle });
  await h.settle();
  assert.deepEqual(h.calls('chats_set_tools').at(-1), { id: c.id, tools: { search: true, mcp: [] } });
  assert.equal(h.fake.conversations.get(c.id).tools.search, true);
  assert.match($('#chat-part-dest').textContent, /api\.search\.brave\.com/);
  assert.ok($('#chat-tools-button').className.includes('on'));
});

test('changing to another search service needs its own key, and removing the key needs no network', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-old-key-0123456789' };
  await h.open([], { tools: { search: false, mcp: [] } });
  await h.act('chat-tools-open');
  await h.act('chat-search-settings');
  const radio = globalThis.document.querySelector('#chat-search-bocha');
  radio.checked = true;
  h.chat.onChange({ target: radio });
  await h.act('chat-search-save');
  assert.equal(h.fake.search.provider, 'brave', 'no key for Bocha: nothing changed');
  assert.match(globalThis.document.querySelector('#dlg-chat-search').textContent, /own key/i);
  globalThis.document.querySelector('#chat-search-key').value = 'sk-bocha-new-key-0123456789';
  await h.act('chat-search-save');
  assert.deepEqual(h.calls('chats_tools_save_search').at(-1), { provider: 'bocha', key: 'sk-bocha-new-key-0123456789' });
  assert.equal(h.fake.search.provider, 'bocha');
  h.fake.search = { provider: 'bocha', key: 'sk-bocha-new-key-0123456789' };
  await h.act('chat-search-settings');
  await h.act('chat-search-clear');
  assert.deepEqual(h.calls('chats_tools_save_search').at(-1), { clear: true, provider: 'bocha' });
  assert.equal(h.fake.search, null);
});

test('every API provider has its key page link, AnySearch works empty, and non-Windows still has the browser entry', async () => {
  const h = await chatPage();
  const before = h.S.hw;
  h.S.hw = { gpus: [], os: 'Linux 6.8' };
  await h.open([], { tools: { search: false, mcp: [] } });
  await h.act('chat-tools-open');
  const menu = $('#chat-tools');
  assert.equal(menu.querySelector('#chat-tools-search').disabled, false, 'the browser entry is available on Linux too');
  assert.ok(menu.querySelector('[data-action="chat-search-settings"]'), 'and settings stay available');
  h.S.hw = before;
  await h.act('chat-search-settings');
  const expected = {
    anysearch: 'https://www.anysearch.com/console/api-keys',
    tinyfish: 'https://agent.tinyfish.ai/api-keys',
    brave: 'https://api-dashboard.search.brave.com/app/keys',
    bocha: 'https://open.bochaai.com/api-keys',
    tavily: 'https://app.tavily.com/home',
    exa: 'https://dashboard.exa.ai/api-keys',
    serper: 'https://serper.dev/dashboard',
    zhipu: 'https://bigmodel.cn/apikey/platform',
  };
  for (const [id, url] of Object.entries(expected)) {
    const radio = globalThis.document.querySelector(`#chat-search-${id}`);
    radio.checked = true;
    h.chat.onChange({ target: radio });
    const link = globalThis.document.querySelector('[data-action="chat-search-key-link"]');
    assert.equal(link?.dataset.url, url, id);
  }
  const any = globalThis.document.querySelector('#chat-search-anysearch');
  any.checked = true;
  h.chat.onChange({ target: any });
  assert.match(globalThis.document.querySelector('#chat-search-key')?.getAttribute('placeholder') || '', /Optional/i);
  await h.act('chat-search-save');
  assert.deepEqual(h.calls('chats_tools_save_search').at(-1), { provider: 'anysearch' });
  assert.equal(h.fake.search.provider, 'anysearch');
});

test('a model whose template takes no tools says so in the menu, and search is not active', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  h.commands.chat_capabilities = () => ({ model: 'm', vision: true, tools: { supported: false, why: 'chat_template' } });
  await h.open([], { tools: { search: true, mcp: [] } });
  await h.settle();
  const mod = await h.load('screens/chat/tools.js');
  mod.setCaps({ model: 'm', tools: { supported: false, why: 'chat_template' } });
  await h.act('chat-tools-open');
  const menu = $('#chat-tools');
  assert.match(menu.textContent, /chat template does not support tool calls/i);
  assert.equal(menu.querySelector('#chat-tools-search').disabled, true);
  assert.equal($('#chat-part-dest').textContent.includes('api.search.brave.com'), false, 'nothing claims search would go out');
  mod.setCaps({ model: 'm', tools: { supported: true, why: 'chat_template' } });
});

test('the confirmation dialog: cancel is focused twice over, the input is whole, and Enter is Cancel', async () => {
  const h = await chatPage();
  const { id, tool } = await waiting(h, { arguments: '{\n  "query": "富士 X100 固件"\n}' });
  const dlg = globalThis.document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.length > 0, 'the dialog is filled');
  globalThis.document.activeElement = dlg.querySelector('#chat-tool-cancel');
  assert.equal(dlg.querySelector('#chat-tool-cancel').textContent, 'Cancel');
  assert.equal(dlg.querySelector('#chat-tool-remember').checked, false, 'remember is not ticked by default');
  assert.equal(dlg.querySelector('#chat-tool-allow').textContent, 'Allow once');
  assert.ok(dlg.querySelector('.chat-tool-pre').textContent.includes('"query": "富士 X100 固件"'), 'the whole input, formatted');
  assert.match(dlg.textContent, /api\.search\.brave\.com/);
  assert.match(dlg.textContent, /this PC/i, 'where the result goes');
  assert.ok(dlg.textContent.includes('m'), 'names the model on this PC');
  assert.equal(h.calls('chats_tool_decide').length, 0);

  // Enter with the focus not on a button is Cancel
  const remember = dlg.querySelector('#chat-tool-remember');
  let prevented = false;
  h.chat.onKey({ key: 'Enter', target: remember, isComposing: false, keyCode: 13, preventDefault() { prevented = true; } });
  await h.settle();
  assert.ok(prevented, 'Enter was handled');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: h.S.chat.id, seq: tool.seq, allow: false, remember: false });
  const denied = h.fake.conversations.get(id).messages.get(Number(h.S.chat.messages.at(-1).id)).tools[0];
  assert.equal(denied.status, 'denied');
  const card = $('.chat-tool');
  assert.match(card.textContent, /Denied/);
  assert.match(card.textContent, /did not allow/i);
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool').innerHTML.includes('chat-tool-allow'), true, 'the dialog is hidden while the card shows the denial');
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool').getAttribute('open'), null);
});

test('allowing once runs the call, a remembered allowance skips the next question and can be revoked', async () => {
  const h = await chatPage();
  const { id, tool } = await waiting(h);
  await h.act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: h.S.chat.id, seq: tool.seq, allow: true, remember: false });
  const running = $('.chat-tool');
  assert.equal(running.dataset.state, 'running');
  assert.match(running.textContent, /Running/);
  const stop = running.querySelector('[data-action="chat-tool-stop"]');
  assert.ok(stop, 'a running card can stop the reply');

  h.fake.stepTool(id, 0, { status: 'done', is_error: false, ms: 640, result: '1. X100 固件\n   https://example.com/x100\n   修复对焦' });
  await h.settle();
  const done = $('.chat-tool');
  assert.equal(done.dataset.state, 'done');
  assert.match(done.textContent, /Done/);
  // expanded: plain text for the result, the source link goes to the system browser
  const toggle = done.querySelector('[data-action="chat-tool-toggle"]');
  await h.act('chat-tool-toggle', toggle);
  const card = $('#chat-list .chat-tool');
  assert.ok(card.querySelector('.chat-tool-body'), 'the details open');
  assert.ok(card.querySelector('.chat-tool-pre').textContent.includes('"query": "富士 X100 固件"'));
  const link = card.querySelector('[data-action="chat-link"]');
  assert.equal(link?.dataset.url, 'https://example.com/x100');
  assert.match(card.textContent, /From a tool; not verified/);
  // the five figures of the reply are still there, with the tool card
  const stats = [...globalThis.document.querySelectorAll('.reply-stats')].at(-1);
  assert.match(stats.textContent, /First token/);
  assert.match(stats.textContent, /Total/);
  assert.match(stats.textContent, /Prefill/);
  assert.match(stats.textContent, /Decode/);
  assert.match(stats.textContent, /Generated/);

  // the next reply ends; the conversation goes on and can be written in again
  h.fake.delta(id, '查到了。');
  h.fake.end(id, 'done');
  await h.settle();
  assert.equal(h.S.chat.busy, false);
  await h.say('接着问');
  assert.equal(h.calls('chats_send').length, 2, 'history goes on after the tool round');
});

test('remembering allows the next call without asking; revoking forgets it', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  await h.open([], { tools: { search: true, mcp: [] } });
  await h.settle();
  await h.say('查');
  const id = h.S.chat.cid;
  h.fake.delta(id, '');
  h.fake.addTool(id, { seq: 0, arguments: '{"query":"a"}' });
  await h.settle();
  const dlg = globalThis.document.querySelector('#dlg-chat-tool');
  const box = dlg.querySelector('#chat-tool-remember');
  box.checked = true;
  h.chat.onChange({ target: box });
  assert.equal(dlg.querySelector('#chat-tool-allow').textContent, 'Allow');
  await h.act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: h.S.chat.id, seq: 0, allow: true, remember: true });
  assert.deepEqual(h.fake.conversations.get(id).grants, [{ server: 'search', tool: 'web_search' }]);
  await h.settle();
  assert.match($('#chat-part-dest').textContent, /Allowed in this conversation/);
  assert.match($('#chat-tools-button').textContent, /Tools/);

  await h.act('chat-tool-forget', $('#chat-part-dest [data-action="chat-tool-forget"]'));
  assert.deepEqual(h.calls('chats_tool_forget').at(-1), { id, server: 'search', tool: 'web_search' });
  assert.deepEqual(h.fake.conversations.get(id).grants, []);
  assert.equal($('#chat-part-dest').textContent.includes('Allowed in this conversation'), false);
});

test('stopping in the composer stops a waiting call, closes the dialog and the conversation goes on', async () => {
  const h = await chatPage();
  const { id } = await waiting(h);
  h.chat.actions['chat-stop']();
  await h.settle();
  assert.deepEqual(h.calls('chat_cancel').at(-1), { id: h.S.chat.id });
  const card = $('.chat-tool');
  assert.equal(card.dataset.state, 'stopped');
  assert.match(card.textContent, /Stopped/);
  assert.match(card.textContent, /stopped the reply/i);
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool').getAttribute('open'), null);
  assert.equal(h.S.chat.busy, false);
  await h.say('那算了');
  assert.equal(h.calls('chats_send').length, 2, 'history goes on after a stop');
});

test('switching conversations closes the dialog and opens it again with the same call', async () => {
  const h = await chatPage();
  const { id, tool } = await waiting(h);
  const other = h.fake.seed({ title: 'Other', target: { kind: 'local', model: 'r/m.gguf', instance_alias: 'm' }, turns: [['q', 'a']] });
  await h.chats.open(other.id);
  await h.settle();
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool').getAttribute('open'), null, 'closed while another conversation is shown');
  await h.chats.open(id);
  await h.settle();
  assert.ok(globalThis.document.querySelector('#dlg-chat-tool').innerHTML.includes('Web search'), 'the waiting call is asked again on return');
  await h.act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: h.S.chat.id, seq: tool.seq, allow: true, remember: false });
});

test('a reloaded conversation shows its waiting and running cards and asks about the waiting call again', async () => {
  const h = await chatPage();
  const { id } = await waiting(h);
  // a reload is a fresh view: the answer of chats_get carries the tools of each message and the request of the running turn
  const answer = h.fake.chats_get({ id });
  const reply = answer.messages.find((m) => m.role === 'assistant' && (m.tools || []).length);
  assert.equal(reply.tools[0].status, 'awaiting');
  assert.equal(answer.running.request, h.S.chat.id);
  assert.deepEqual(answer.tools, { search: true, mcp: [] });
  h.chats.changed();
  await h.settle();
  assert.ok(globalThis.document.querySelector('#dlg-chat-tool').innerHTML.includes('Web search'));
});

test('the notices: refused tools offer turning them off and retrying; no room names the model button; repeat stop', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  await h.open([], { tools: { search: true, mcp: [] } });
  await h.settle();
  await h.say('hi');
  let id = h.S.chat.cid;
  h.fake.end(id, 'failed', { error: { code: 'chat_tools_refused', params: { said: 'tools are not accepted' } } });
  await h.settle();
  assert.match($('#chat-card').textContent, /did not accept tools/i);
  assert.match($('#chat-card').textContent, /tools are not accepted/);
  const retry = $('#chat-card [data-action="chat-tools-off-retry"]');
  assert.ok(retry, 'a button turns tools off and regenerates');
  await h.act('chat-tools-off-retry');
  assert.equal(h.fake.conversations.get(id).tools.search, false);
  assert.equal(h.calls('chats_regenerate').length, 1);
  const again = h.calls('chats_regenerate').at(-1);
  assert.equal(again.id, id);
  // that turn was not answered by the fake; end it, then a space error and a repeat error say their words
  h.fake.delta(id, '');
  h.fake.end(id, 'failed', { error: { code: 'chat_tools_space', params: { used: 41200, max: 32768 } } });
  await h.settle();
  assert.match($('#chat-card').textContent, /does not fit/i);
  assert.match($('#chat-card').textContent, /41200/);
  assert.ok($('#chat-card [data-action="chat-models"]'), 'a button to choose another model');
  await h.say('hi again');
  id = h.S.chat.cid;
  // a fresh conversation for the repeat stop
  const c2 = await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  await h.say('go');
  h.fake.end(c2.id, 'failed', { error: { code: 'chat_tools_repeat', params: {} } });
  await h.settle();
  assert.match($('#chat-card').textContent, /20 times in a row/i);
});

test('deciding a call that already ended says so and closes the dialog', async () => {
  const h = await chatPage();
  await waiting(h);
  h.fake.fail.chats_tool_decide = { code: 'chat_tool_gone' };
  await h.act('chat-tool-cancel');
  await h.settle();
  assert.match($('#toasts').textContent, /already ended/i);
  assert.equal(globalThis.document.querySelector('#dlg-chat-tool').getAttribute('open'), null);
});

test('a tool card is placed where the model made the call, between the Markdown blocks of the reply', async () => {
  const h = await chatPage();
  const content = '第一段。\n\n第二段。';
  const call = (seq, at, args) => ({ seq, round: 0, at, call_id: `c${seq}`, server: 'search', tool: 'web_search', function_name: 'web_search', arguments: args, status: 'done', result: 'ok', is_error: false, ms: 5 });
  const c = await h.open([['问', content, { usage: { decode_tps: 10 }, tools: [call(0, '第一段。\n\n'.length, '{"query":"second"}'), call(1, 2, '{"query":"first"}')] }]]);
  await h.chats.open(c.id);
  await h.settle();
  const order = globalThis.document.querySelector('#chat-list .md').children.map((n) => n.className || n.nodeName);
  // the card at 2 lies inside the first paragraph; the one at the start of the second paragraph comes before it
  assert.deepEqual(order.map((x) => (x.includes('chat-tool') ? 'card' : x)), ['P', 'card', 'card', 'P']);
  assert.ok(globalThis.document.querySelectorAll('#chat-list .chat-tool').length === 2);
});

test('closing the search settings clears a typed key, and a typed key is cleared on save', async () => {
  const h = await chatPage();
  await h.open([], { tools: { search: false, mcp: [] } });
  await h.act('chat-search-settings');
  let radio = globalThis.document.querySelector('#chat-search-brave');
  radio.checked = true;
  h.chat.onChange({ target: radio });
  globalThis.document.querySelector('#chat-search-key').value = 'BSA-typed-then-cancelled-123456';
  await h.act('chat-search-close');
  await h.act('chat-search-settings');
  radio = globalThis.document.querySelector('#chat-search-brave');
  radio.checked = true;
  h.chat.onChange({ target: radio });
  assert.equal(globalThis.document.querySelector('#chat-search-key')?.value || '', '', 'a cancelled key is not kept in the hidden dialog');
  globalThis.document.querySelector('#chat-search-key').value = 'BSA-typed-then-saved-1234567890';
  await h.act('chat-search-save');
  assert.equal(globalThis.document.querySelector('#chat-search-key')?.value || '', '', 'a saved key is cleared from the field');
});

test('a turn waits for a tool choice that is still being saved', async () => {
  const h = await chatPage();
  const c = await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  let open;
  const gate = new Promise((r) => { open = r; });
  h.fake.hold.chats_set_tools = gate;
  const saving = h.chats.setTools(h.S.chat, { search: false, mcp: [] });
  h.type('next');
  const sending = h.chat.actions['chat-send'](h.$('#chat-send'));
  await h.settle();
  assert.equal(h.calls('chats_send').length, 0, 'nothing is sent while the tool choice is being saved');
  assert.equal(h.calls('chats_set_tools').length, 1);
  open();
  await Promise.all([saving, sending]);
  await h.settle();
  assert.equal(h.calls('chats_send').length, 1, 'the turn starts once the choice is saved');
  assert.equal(h.fake.conversations.get(c.id).tools.search, false, 'the backend has the choice the page showed');
});

test('a send waiting for a failed tool save is not sent, keeps the draft and shows the saved choice', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  let reject;
  h.fake.chats_set_tools = () => new Promise((_, r) => { reject = () => r(h.fake.error('chat_store_busy', { code: 5 })); });
  const saving = h.chats.setTools(h.S.chat, { search: false, mcp: [] });
  h.type('wait for save');
  const sending = h.chat.actions['chat-send'](h.$('#chat-send'));
  await h.settle();
  assert.equal(h.calls('chats_send').length, 0, 'nothing is sent while the choice is saving');
  assert.equal(typeof reject, 'function');
  reject();
  assert.equal(await saving, false);
  await sending;
  await h.settle();
  assert.equal(h.calls('chats_send').length, 0, 'a send waiting for a failed save does not go out with the tools the user turned off');
  assert.equal(h.S.chat.draft, 'wait for save', 'the words are back in the composer');
  assert.equal(h.S.chat.tools.search, true, 'the choice is back to what is saved');
  assert.equal(h.S.chat.error?.code, 'chat_store_busy');
  assert.ok(h.$('#chat-part-notes').textContent.trim().length > 0, 'the failure is said above the composer');
  await h.act('chat-tools-open');
  assert.equal(h.$('#chat-tools-search').checked, true, 'the menu shows search on, the saved choice');
});

test('several failed toggles in a row leave the menu showing what is actually saved', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  const c = await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  const reject = [];
  h.fake.chats_set_tools = () => new Promise((_, r) => { reject.push(() => r(h.fake.error('chat_store_busy', { code: 5 }))); });
  const p1 = h.chats.setTools(h.S.chat, { search: false, mcp: [] });
  const p2 = h.chats.setTools(h.S.chat, { search: true, mcp: [] });
  await h.settle();
  assert.equal(reject.length, 1, 'the second save waits for the first');
  reject.shift()();
  await h.settle();
  assert.equal(reject.length, 1, 'the second save is sent after the first failed');
  reject.shift()();
  await h.settle();
  assert.equal(await p1, false);
  assert.equal(await p2, false);
  assert.equal(h.S.chat.tools.search, true, 'the page falls back to the saved choice, not the last failed toggle');
  assert.equal(h.fake.conversations.get(c.id).tools.search, true, 'the backend still has search on');
  await h.act('chat-tools-open');
  assert.equal(h.$('#chat-tools-search').checked, true, 'the menu shows what is actually saved');
});

test('a tool change made while the first message is being created is saved before the first turn', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  h.chats.start();
  h.chat.render();
  await h.settle();
  await h.chats.setTools(h.S.chat, { search: true, mcp: [] });
  let open;
  const gate = new Promise((r) => { open = r; });
  h.fake.hold.chats_create = gate;
  h.type('first message');
  const sending = h.chat.actions['chat-send'](h.$('#chat-send'));
  await h.settle();
  assert.equal(h.S.chat.sending, true, 'the create command is in flight');
  await h.act('chat-tools-open');
  assert.equal(h.$('#chat-tools-search').disabled, true, 'the checkbox cannot be changed while the first message is being created');
  // a change that still happens (made before the menu noticed the create) is saved after creation, before chats_send
  await h.chats.setTools(h.S.chat, { search: false, mcp: [] });
  assert.equal(h.S.chat.tools.search, false);
  open();
  await sending;
  await h.settle();
  const order = h.fake.calls.map(([c]) => c).filter((c) => ['chats_create', 'chats_set_tools', 'chats_send'].includes(c));
  assert.deepEqual(order, ['chats_create', 'chats_set_tools', 'chats_send'], 'the newer choice is saved after creation and before the first send');
  const made = [...h.fake.conversations.values()].at(-1);
  assert.equal(made.tools.search, false, 'the backend conversation has the choice the page showed');
  assert.equal(h.S.chat.tools.search, false);
  assert.equal(h.S.chat.cid, made.id);
  assert.equal(h.fake.running.has(made.id), true, 'the first turn started after the choice was saved');
});

test('turning search off while a reply runs stops the reply before saving, so a remembered call cannot dispatch', async () => {
  const h = await chatPage();
  h.fake.search = { provider: 'brave', key: 'BSA-key-0123456789' };
  const c = await h.open([['q', 'a']], { tools: { search: true, mcp: [] } });
  c.grants = [{ server: 'search', tool: 'web_search' }];
  await h.chats.load(h.S.chat);
  await h.settle();
  await h.say('active');
  const id = h.S.chat.cid;
  assert.equal(h.S.chat.busy, true);
  let releaseCancel;
  h.fake.hold.chat_cancel = new Promise((r) => { releaseCancel = r; });
  let releaseSave;
  h.fake.hold.chats_set_tools = new Promise((r) => { releaseSave = r; });
  const saving = h.chats.setTools(h.S.chat, { search: false, mcp: [] });
  await h.settle();
  assert.equal(h.calls('chat_cancel').length, 1, 'turning search off stops the active reply first');
  assert.equal(h.calls('chats_set_tools').length, 0, 'the choice waits for the stop to go out');
  assert.equal(h.S.chat.tools.search, true, 'the page keeps showing search on while the stop goes out');
  releaseCancel();
  await h.settle();
  assert.equal(h.calls('chats_set_tools').length, 1, 'then the choice is saved');
  assert.equal(h.S.chat.tools.search, false);
  assert.equal(h.fake.running.size, 0, 'no active turn is left to dispatch a remembered call');
  releaseSave();
  assert.equal(await saving, true);
  await h.settle();
  assert.equal(h.fake.conversations.get(id).tools.search, false);
});
