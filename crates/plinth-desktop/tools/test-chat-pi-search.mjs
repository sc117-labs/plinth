// Pi Agent web search in the chat page: the shared Tools button and destination line work in Pi mode, the menu shows
// the saved search service and saves the conversation's search switch, the confirmation dialog shows the full query
// and search host with the remember option and Pi search wording, the result card keeps its formatted result and link
// after reload, and both languages have the new strings.
// Run: node --test tools/test-chat-pi-search.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { beforeEach, test } from 'node:test';
import { chatPage, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const piComp = await h.load('pi-component.js');
const tools = await h.load('screens/chat/tools.js');

const PI_MODEL = { ...MODEL, ctx: 8192 };
const WS = 'C:\\Synthetic\\Project Folder';
const KEY = 'BSA-made-up-search-key-0123456789';

beforeEach(async () => {
  fake.reset();
  delete fake.pi_component_status;
  delete fake.pi_component_install;
  delete fake.pi_component_uninstall;
  piComp.reset();
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.list.items.length = chats.temporary.length = 0;
  Object.assign(chats.list, { next: null, loading: false, loaded: false, error: null });
  Object.assign(chats.search, { query: '', items: [], next: null, loading: false, error: null });
  Object.assign(chats.store, { status: null, asking: null, seen: new Set() });
  chats.live.clear();
  i18n.setLanguage('en');
  S.instance = { ...PI_MODEL };
  S.settings = { data_dir: 'C:\\PlinthData' };
  tools.setCaps(null);
  Object.assign(tools.lib, { loaded: false, loading: null, error: null, search: { configured: false, provider: 'auto', host: 'www.bing.com', has_key: false, keys: {}, providers: [] }, mcp: [] });
  chats.start();
  Object.assign(S.chat, {
    draft: '', attachments: [], queue: [], error: null, temporary: false, editing: null, busy: false, sending: false,
    compacting: null, unsaved: null, doing: null, attachError: null, queueDraining: false, gone: false,
  });
  chat.render();
  await settle();
});

const readyPiSearch = async ({ search = null, searchOn = true, permission = null } = {}) => {
  fake.piInstalled = true;
  fake.search = search;
  Object.assign(tools.lib, { loaded: false, loading: null, error: null, search: { configured: false, provider: 'auto', host: 'www.bing.com', has_key: false, keys: {}, providers: [] }, mcp: [] });
  const settings = { mode: 'pi', params: {}, workspace: WS };
  if (permission) settings.pi_permission = permission;
  const c = await h.open([['q', 'a']], { target: TARGET, settings, tools: { search: searchOn, mcp: [] } });
  await settle();
  await tools.ensure();
  await settle();
  return c;
};

const beginTurn = async (text = 'search') => {
  await h.say(text);
  const id = S.chat.cid;
  fake.delta(id, '');
  await settle();
  return id;
};

test('Pi mode shows the shared Tools menu with the saved search service, toggles search, and shows where words go', async () => {
  const c = await readyPiSearch({ search: { provider: 'brave', key: KEY }, searchOn: false });
  assert.equal(tools.searchOn(S.chat), false);
  assert.ok($('#chat-part-tools #chat-tools-button'), 'the tools button is present in Pi mode');
  assert.equal($('#chat-part-dest').textContent.includes('api.search.brave.com'), false, 'no search line while off');

  await act('chat-tools-open');
  let menu = $('#chat-tools');
  const box = menu.querySelector('#chat-tools-search');
  assert.ok(box && !box.disabled, 'the search checkbox is enabled in Pi mode when a key is saved');
  assert.match(menu.textContent, /api\.search\.brave\.com/);
  assert.match(menu.textContent, /Brave Search/);
  assert.ok(!menu.innerHTML.includes(KEY), 'the key is never shown in the menu');
  box.checked = true;
  chat.onChange({ target: box });
  await settle();
  assert.deepEqual(h.calls('chats_set_tools').at(-1), { id: c.id, tools: { search: true, mcp: [] } });
  assert.equal(fake.conversations.get(c.id).tools.search, true);
  assert.equal(tools.searchOn(S.chat), true);
  assert.match($('#chat-part-dest').textContent, /api\.search\.brave\.com/);
  assert.ok($('#chat-tools-button').className.includes('on'), 'the tools button shows search is on');

  // Turning search off saves it on the Pi conversation too.
  await act('chat-tools-open');
  menu = $('#chat-tools');
  const again = menu.querySelector('#chat-tools-search');
  again.checked = false;
  chat.onChange({ target: again });
  await settle();
  assert.deepEqual(h.calls('chats_set_tools').at(-1), { id: c.id, tools: { search: false, mcp: [] } });
  assert.equal(fake.conversations.get(c.id).tools.search, false);
  assert.equal($('#chat-part-dest').textContent.includes('api.search.brave.com'), false);
});

test('without a saved search service Pi search works through the auto browser entry and says where words go', async () => {
  await readyPiSearch({ search: null, searchOn: true });
  assert.equal(tools.searchOn(S.chat), true, 'the auto browser entry means search works without a key');
  assert.ok($('#chat-part-tools #chat-tools-button'), 'the tools button is still shown');
  assert.match($('#chat-part-dest').textContent, /www\.bing\.com/);
  await act('chat-tools-open');
  const menu = $('#chat-tools');
  const box = menu.querySelector('#chat-tools-search');
  assert.ok(box && !box.disabled, 'search can be turned on without a key');
  assert.match(menu.textContent, /Auto \(browser\)/i);
  assert.equal(menu.querySelector('[data-action="chat-search-settings"]') !== null, true, 'settings stay available everywhere');
});

test('a Pi search call asks with the full query, search host, remember option and honest Pi search wording', async () => {
  await readyPiSearch({ search: { provider: 'brave', key: KEY } });
  const id = await beginTurn('查一下');
  const query = '富士 X100 "固件" 修复 最新';
  const call = fake.addTool(id, { server: 'search', tool: 'web_search', function_name: 'web_search', arguments: JSON.stringify({ query }) });
  await settle();
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.innerHTML.includes('chat-tool-allow'), 'the existing confirmation dialog opens for Pi search');
  assert.match(dlg.textContent, /Web search · web_search/);
  assert.equal(JSON.parse(dlg.querySelector('.chat-tool-pre').textContent).query, query, 'the full query is shown formatted, not truncated');
  assert.match(dlg.textContent, /Search service api\.search\.brave\.com/, 'the search service host is shown');
  assert.match(dlg.textContent, /The search words go to api\.search\.brave\.com/);
  assert.match(dlg.textContent, /Pi Agent|model on this PC/i);
  const remember = dlg.querySelector('#chat-tool-remember');
  assert.ok(remember && !remember.checked, 'remember is available and unticked');
  assert.match(remember.parentElement.textContent, /web_search/);
  assert.match(remember.parentElement.textContent, /search service changes/i, 'the Pi search remember note names the search service');
  assert.ok(!dlg.innerHTML.includes(KEY), 'the key never appears in the dialog');
  assert.equal(dlg.querySelector('#chat-tool-allow').textContent, 'Allow once');

  // Remembering allows the call; the card records the formatted result and a link; the grant is shown and revocable.
  remember.checked = true;
  chat.onChange({ target: remember });
  assert.equal(dlg.querySelector('#chat-tool-allow').textContent, 'Allow');
  await act('chat-tool-allow');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: S.chat.id, seq: call.seq, allow: true, remember: true });
  assert.deepEqual(fake.conversations.get(id).grants, [{ server: 'search', tool: 'web_search' }]);
  const result = '1. X100 固件说明\n   https://example.com/x100\n   修复对焦';
  fake.stepTool(id, call.seq, { status: 'done', result, is_error: false, ms: 88 });
  fake.end(id, 'done');
  await settle();
  await settle();
  let card = $('.chat-tool');
  assert.equal(card.dataset.state, 'done');
  assert.match(card.textContent, /Web search · web_search/);
  assert.match(card.textContent, /query: 富士 X100/);
  await act('chat-tool-toggle', card.querySelector('[data-action="chat-tool-toggle"]'));
  card = $('.chat-tool');
  assert.ok(card.querySelector('.chat-tool-result').textContent.includes('1. X100 固件说明'));
  assert.equal(card.querySelector('[data-action="chat-link"]')?.dataset.url, 'https://example.com/x100');
  assert.match($('#chat-part-dest').textContent, /Allowed in this conversation/);
  assert.match($('#chat-part-dest').textContent, /Web search · web_search/);

  // Reloading the conversation keeps the card and its result.
  await chats.open(id);
  await settle();
  const reopened = $('.chat-tool');
  assert.equal(reopened.dataset.state, 'done');
  if (!$('.chat-tool .chat-tool-result')) await act('chat-tool-toggle', reopened.querySelector('[data-action="chat-tool-toggle"]'));
  assert.ok($('.chat-tool .chat-tool-result').textContent.includes('https://example.com/x100'));

  // Revoking the remembered allowance calls the backend and clears the chips.
  const forget = $('#chat-part-dest [data-action="chat-tool-forget"]');
  await act('chat-tool-forget', forget);
  assert.deepEqual(h.calls('chats_tool_forget').at(-1), { id, server: 'search', tool: 'web_search' });
  assert.deepEqual(fake.conversations.get(id).grants, []);
  assert.equal($('#chat-part-dest').textContent.includes('Allowed in this conversation'), false);
});

test('a denied Pi search card says why and the conversation goes on; Chinese dialog copy is complete', async () => {
  await readyPiSearch({ search: { provider: 'bocha', key: 'sk-bocha-fake-key-0123456789' } });
  i18n.setLanguage('zh-CN');
  chats.changed();
  await settle();
  const id = await beginTurn('搜一下');
  const call = fake.addTool(id, { server: 'search', tool: 'web_search', function_name: 'web_search', arguments: JSON.stringify({ query: '博查 查询' }) });
  await settle();
  const dlg = document.querySelector('#dlg-chat-tool');
  assert.ok(dlg && dlg.textContent.includes('允许这次工具调用吗'));
  assert.ok(dlg.textContent.includes('api.bocha.cn'), 'the Chinese dialog shows the saved host');
  assert.ok(dlg.textContent.includes('博查 查询'), 'the Chinese dialog shows the query');
  assert.match(dlg.querySelector('#chat-tool-remember')?.parentElement.textContent || '', /联网搜索|搜索服务|失效/);
  await act('chat-tool-cancel');
  assert.deepEqual(h.calls('chats_tool_decide').at(-1), { id, request: S.chat.id, seq: call.seq, allow: false, remember: false });
  fake.end(id, 'done');
  await settle();
  await settle();
  const card = $('.chat-tool');
  assert.equal(card.dataset.state, 'denied');
  assert.match(card.textContent, /没有执行/);
  await h.say('那算了');
  assert.equal(h.calls('chats_send').length, 2, 'the conversation continues after a denied search');
});

test('the new Pi search copy exists in both languages and the old no-search wording is gone', () => {
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  for (const key of ['chats.pi_search_remember_note', 'chats.pi_rule_search', 'chats.pi_rule_full', 'chats.pi_rule_off', 'chats.pi_tools_off_desc']) {
    for (const cat of [en, zh]) assert.ok(typeof cat[key] === 'string' && cat[key].length > 6, key);
  }
  assert.equal(en['chats.pi_no_tools'], undefined);
  assert.match(en['chats.pi_rule_search'], /web search/i);
  assert.match(zh['chats.pi_rule_search'], /联网搜索/);
  assert.match(en['chats.pi_search_remember_note'], /search service/);
  assert.match(zh['chats.pi_search_remember_note'], /搜索服务/);
  assert.match(en['chats.pi_perm_full_desc'], /without asking/i);
  assert.match(zh['chats.pi_perm_full_desc'], /不再问你/);
  assert.equal(en['chats.pi_search_remember_note'].includes('。'), false);
});
