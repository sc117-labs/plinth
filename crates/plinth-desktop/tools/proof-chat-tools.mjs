// The tools of the chat page in a real browser (Edge, the engine of WebView2) under the app's real CSP, with `fake-chats.mjs`
// behind it: the Tools button and menu, the search settings (Brave and Bocha only, never the key back), the confirmation
// dialog (Cancel focused, Enter and Escape cancel, full input, target, destination, remember), the tool cards and every
// state, the destination lines for a local and a cloud conversation, grants and revoking them, the notices, a reload
// with a waiting and a running call, and the five figures of every reply.
//   node tools/proof-chat-tools.mjs <output directory> [browser channel, default msedge]
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-tools');
mkdirSync(out, { recursive: true });
const channel = process.argv[3] || 'msedge';
const KEY = 'BSA-mock-search-key-000000000001';
const BKEY = 'sk-bocha-mock-key-000000000001';
const SEARCH = { provider: 'brave', key: KEY };

const W = {
  en: {
    title: 'Camera X100 firmware',
    other: 'Notes on the week',
    question: 'What is new in the X100 firmware?',
    before: 'Let me search first. ',
    after: ' Back up your photos before updating.',
    query: 'Fujifilm X100 latest firmware fixes',
    model: 'Qwen3.5-9B',
    cancel: 'Cancel', allowOnce: 'Allow once', allow: 'Allow',
    hint: 'Enter or Esc cancels',
    labels: ['First token', 'Total', 'Prefill', 'Decode', 'Generated'],
    stats: [
      '1. X100 firmware notes\n   https://example.com/x100-firmware\n   Better autofocus, fixes',
      '2. Hands-on with the new firmware\n   https://example.org/x100-fw\n   Faster bursts',
    ].join('\n'),
    toolResultHtml: '<img src=x onerror=alert(1)> <b>not bold</b>\nhttps://example.com/raw',
    states: { awaiting: 'Waiting', running: 'Running', done: 'Done', failed: 'Failed', denied: 'Denied', stopped: 'Stopped', interrupted: 'Interrupted' },
    platform: 'no safe place to keep keys', template: 'chat template does not support tool calls',
    refused: 'did not accept tools', space: 'does not fit', repeat: '20 times in a row',
    grant: 'Allowed in this conversation', grantNote: 'web_search',
    retry: 'Turn tools off and try again',
    savedPlaceholder: 'Saved; leave empty to keep',
  },
  'zh-CN': {
    title: '相机 X100 固件升级',
    other: '一周笔记',
    question: 'X100 最新固件修复了什么？',
    before: '我先查一下。',
    after: ' 升级前先备份照片。',
    query: '富士 X100 最新固件 修复',
    model: 'Qwen3.5-9B',
    cancel: '取消', allowOnce: '允许一次', allow: '允许',
    hint: '按回车或 Esc 是取消',
    labels: ['首字延迟', '累计', '输入速度', '输出速度', '生成'],
    stats: [
      '1. X100 固件更新说明\n   https://example.com/x100-firmware\n   改善自动对焦、修复…',
      '2. 新版固件实测\n   https://example.org/x100-fw\n   升级后连拍缓存…',
    ].join('\n'),
    toolResultHtml: '<img src=x onerror=alert(1)> <b>不是粗体</b>\nhttps://example.com/raw',
    states: { awaiting: '等确认', running: '运行中', done: '完成', failed: '失败', denied: '已拒绝', stopped: '已停止', interrupted: '已中断' },
    platform: '没有安全保存密钥的地方', template: '对话模板不支持工具调用',
    refused: '没有接受工具', space: '放不下', repeat: '连续 20 次',
    grant: '本次对话已允许', grantNote: 'web_search',
    retry: '关掉工具并重试',
    savedPlaceholder: '已保存，留空不改',
  },
};

let checks = 0;
const ok = (cond, msg) => { assert.ok(cond, msg); checks += 1; };

async function runLang(l) {
  const w = W[l];
  const u = await openUi({ channel });
  const { page } = u;
const shot = async (name) => { await u.frame(); await page.waitForTimeout(280); await page.screenshot({ path: resolve(out, `${name}.png`) }); };
const openConv = async (id) => { await page.evaluate((id) => import('/js/screens/chat/chats.js').then((c) => c.open(id)), id); await page.waitForTimeout(60); await u.frame(); };
const reset = () => page.evaluate(async () => {
  fake.reset();
  fake.service = null;
  sessionStorage.clear();
  window.__plinth.S.hw = { gpus: [] };
  const m = await import('/js/screens/chat/tools.js');
  Object.assign(m.lib, { loaded: false, loading: null, error: null, search: { configured: false, provider: 'auto', host: 'www.bing.com', has_key: false, keys: {}, providers: [] }, mcp: [] });
});
const seed = (opts) => page.evaluate((opts) => {
  const target = opts.cloud
    ? { kind: 'service', service_id: 'ref-1', model: 'gpt-4o-mini', host: 'api.example.com', instance_alias: null }
    : { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  if (opts.service) fake.service = opts.service;
  if (opts.search !== undefined) fake.search = opts.search;
  const c = fake.seed({ title: opts.title, target, tools: opts.tools || { search: false, mcp: [] }, turns: opts.turns || [] });
  return c.id;
}, opts);
const send = async (cid, text) => {
  await page.fill('#chat-in', text);
  await page.press('#chat-in', 'Enter');
  await page.waitForFunction((id) => fake.running.has(id) && !!document.querySelector('#chat-send[data-action="chat-stop"]'), cid);
  await u.frame();
};
const dlgState = () => page.evaluate(() => {
  const d = document.querySelector('#dlg-chat-tool');
  return {
    open: !!d?.open, text: d?.innerText || '', active: document.activeElement?.id,
    remember: !!document.querySelector('#chat-tool-remember')?.checked,
    allow: document.querySelector('#chat-tool-allow')?.textContent || '',
    cancel: document.querySelector('#chat-tool-cancel')?.textContent || '',
    input: document.querySelector('#dlg-chat-tool .chat-tool-pre')?.textContent || '',
    hasKey: !!d?.innerHTML.includes('BSA-') || !!d?.innerHTML.includes('sk-bocha'),
  };
});
const statsTexts = () => page.evaluate(() => [...document.querySelectorAll('.reply-stats')].map((n) => n.innerText));
const cardStates = () => page.evaluate(() => [...document.querySelectorAll('#chat-list .chat-tool')].map((n) => ({ state: n.dataset.state, text: n.innerText })));

const USAGE = { ttft_ms: 84.2, total_tokens: 512, completion_tokens: 431, prefill_tps: 940, decode_tps: 61.3 };
  await reset();
  await u.lang(l);
  await u.theme('light');

  /* ---------- 1. the Tools menu: auto browser needs no key -> settings -> key saved (never echoed) -> turned on ---------- */
  const cid = await seed({ title: w.title, turns: [], tools: { search: false, mcp: [] } });
  await openConv(cid);
  await page.click('#chat-tools-button');
  await page.waitForSelector('#chat-tools[popover]:popover-open, #chat-tools');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search'));
  ok(!(await page.evaluate(() => document.querySelector('#chat-tools-search').disabled)), 'search is available without a key through the auto browser entry');
  ok((await page.locator('#chat-tools').innerText()).length > 10, 'the menu has content');
  await page.click('#chat-tools [data-action="chat-search-settings"]');
  await page.waitForFunction(() => document.querySelector('#dlg-chat-search')?.open);
  const settingsText = await page.locator('#dlg-chat-search').innerText();
  ok(await page.evaluate(() => ['auto', 'anysearch', 'tinyfish', 'brave', 'bocha', 'tavily', 'exa', 'serper', 'zhipu'].every((id) => !!document.querySelector(`#chat-search-${id}`))), 'compact tiles offer auto and every provider');
  ok(!/\$5|0\.036|CNY|per search|own key|需自备/i.test(settingsText), 'no price lines or long hints');
  ok(await page.evaluate(() => document.querySelector('#chat-search-auto')?.checked && !document.querySelector('#chat-search-key')), 'auto is the default and needs no key field');
  await page.click('label[for="chat-search-brave"]');
  await page.waitForSelector('#chat-search-key');
  const link = await page.locator('[data-action="chat-search-key-link"]').getAttribute('data-url');
  ok(link === 'https://api-dashboard.search.brave.com/app/keys', 'the selected provider has a link to its official key page');
  await page.fill('#chat-search-key', KEY);
  ok(await page.evaluate(() => !document.body.innerText.includes('BSA-mock-search-key')), 'a password field does not show the key as text');
  await page.click('[data-action="chat-search-save"]');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-search')?.open);
  const savedCall = await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tools_save_search').at(-1)[1]);
  ok(savedCall.provider === 'brave' && savedCall.key === KEY, 'the key goes to the backend only');
  ok(await page.evaluate((key) => !document.body.innerHTML.includes(key), KEY), 'the key is not in the page');
  ok(await page.evaluate(() => (document.querySelector('#chat-search-key')?.value || '') === ''), 'the key field is empty again after saving');
  await page.evaluate(() => fake.calls.length = 0);

  // the menu now lets search be turned on; settings show the key as saved without its value
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search') && !document.querySelector('#chat-tools-search').disabled);
  const menuOn = await page.locator('#chat-tools').innerText();
  ok(/api\.search\.brave\.com/.test(menuOn) && menuOn.includes('Brave Search'), 'the menu names the service and host');
  ok(!menuOn.includes(KEY), 'the menu never shows the key');
  await page.click('#chat-tools [data-action="chat-search-settings"]');
  await page.waitForFunction(() => document.querySelector('#dlg-chat-search')?.open);
  ok(await page.evaluate(() => document.querySelector('#chat-search-key').value === ''), 'the saved key is not filled in');
  ok((await page.locator('#chat-search-key').getAttribute('placeholder')) === w.savedPlaceholder, 'the key field says it is saved');
  await shot(`search-settings-${l}-light`);
  await u.theme('dark');
  await shot(`search-settings-${l}-dark`);
  await u.theme('light');
  await page.fill('#chat-search-key', 'BSA-typed-before-dismissing-0001');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-search')?.open);
  ok(await page.evaluate(() => (document.querySelector('#chat-search-key')?.value || '') === ''), 'a key typed and then dismissed with Escape is cleared');
  await u.theme('light');

  // turn search on from the menu
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools-search') && !document.querySelector('#chat-tools-search').disabled);
  await page.click('#chat-tools-search');
  await page.waitForFunction(() => fake.calls.some(([c]) => c === 'chats_set_tools'));
  ok(await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_set_tools').at(-1)[1].tools.search) === true, 'turning search on saves it on the conversation');
  await page.waitForFunction(() => document.querySelector('#chat-part-dest')?.innerText.includes('api.search.brave.com'));
  ok(await page.evaluate(() => document.querySelector('#chat-tools-button').classList.contains('on')), 'the Tools button shows it is on');
  // menu screenshot with search on; keep it open for the dark shot too
  await page.waitForFunction(() => document.querySelector('#chat-tools[popover]:popover-open'));
  await shot(`tools-menu-${l}-light`);
  await u.theme('dark');
  await shot(`tools-menu-${l}-dark`);
  await u.theme('light');
  await page.keyboard.press('Escape');

  // a failed save puts the tick back to what is saved, in a real browser too
  await page.evaluate(() => { fake.chats_set_tools = () => { throw fake.error('chat_store_busy', { code: 5 }); }; });
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search') && !document.querySelector('#chat-tools-search').disabled);
  await page.click('#chat-tools-search');
  await page.waitForFunction(() => window.__plinth.S.chat.error?.code === 'chat_store_busy' && document.querySelector('#chat-tools-search')?.checked === true);
  ok(await page.evaluate(() => !!document.querySelector('#chat-tools-search').checked), 'a failed toggle puts the tick back to what is saved');
  ok((await page.locator('#chat-part-dest').innerText()).includes('api.search.brave.com'), 'and the destination line still shows search on');
  await page.evaluate(() => { delete fake.chats_set_tools; window.__plinth.S.chat.error = null; });
  await page.keyboard.press('Escape');
  await page.evaluate(() => import('/js/screens/chat/chats.js').then((m) => m.changed()));
  await page.waitForFunction(() => !document.querySelector('#chat-part-notes .err-block'));

  /* ---------- 2. the confirmation dialog: Cancel focused, full input, target, destination, Enter is Cancel ---------- */
  await send(cid, w.question);
  await page.evaluate(({ cid, before, query }) => { fake.delta(cid, before); fake.addTool(cid, { arguments: JSON.stringify({ query }) }); }, { cid, before: w.before, query: w.query });
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  let d = await dlgState();
  ok(d.active === 'chat-tool-cancel', 'the focus starts on Cancel');
  ok(d.remember === false, 'remember is not ticked by default');
  ok(d.cancel === w.cancel && d.allow === w.allowOnce, 'the buttons are Cancel and Allow once');
  ok(d.input.includes(`"query": "${w.query}"`), 'the whole input is shown, formatted');
  ok(d.text.includes('api.search.brave.com'), 'the dialog names the search service');
  ok(d.text.includes(w.model), 'the dialog says the result goes to the local model');
  ok(d.text.includes(w.hint), 'the footer says Enter or Esc cancels');
  ok(!d.hasKey, 'no key in the dialog');
  await shot(`confirm-local-${l}-light`);
  await u.theme('dark');
  await shot(`confirm-local-${l}-dark`);
  await u.theme('light');
  // Enter on the default (Cancel) cancels: the call is denied, nothing is sent anywhere
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-tool')?.open);
  await page.waitForFunction(() => !document.querySelector('#chat-send[data-action="chat-stop"]') || true);
  const denyCall = await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tool_decide').at(-1)[1]);
  ok(denyCall.allow === false && denyCall.remember === false, 'Enter is Cancel: allow:false reaches the backend');
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'denied');
  let cards = await cardStates();
  ok(cards.at(-1).state === 'denied' && cards.at(-1).text.includes(w.states.denied), 'the card shows the denial');
  // the denied turn continues and the conversation can go on
  await page.evaluate(({ cid, after }) => { fake.delta(cid, after); fake.end(cid, 'done'); }, { cid, after: w.after });
  await page.waitForFunction(() => !fake.running.size);
  await send(cid, l === 'en' ? 'Thanks, anything else?' : '谢谢，还有别的吗？');
  ok(await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_send').length) === 2, 'the conversation goes on after a denial');
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => !fake.running.size);
  await page.waitForFunction(() => !document.querySelector('#chat-send[data-action="chat-stop"]'));
  ok(true, 'a stopped turn frees the composer');

  /* ---------- 3. cards in every state, with the five figures ---------- */
  await reset();
  const cardsCid = await seed({
    title: w.title, tools: { search: true, mcp: [] }, search: SEARCH,
    turns: [[w.question, w.before + w.after, {
      usage: USAGE,
      tools: [
        { seq: 0, round: 0, at: w.before.length, call_id: 'c0', server: 'search', tool: 'web_search', function_name: 'web_search', arguments: JSON.stringify({ query: w.query }), status: 'done', result: w.stats, is_error: false, ms: 640 },
        { seq: 1, round: 0, at: w.before.length, call_id: 'c1', server: 'search', tool: 'web_search', function_name: 'web_search', arguments: '{"query":"rare words"}', status: 'failed', result: l === 'en' ? 'Search failed (HTTP 429): rate limited' : '搜索失败（HTTP 429）：请求过于频繁', is_error: true, ms: 300 },
        { seq: 2, round: 0, at: w.before.length, call_id: 'c2', server: 'search', tool: 'web_search', function_name: 'web_search', arguments: JSON.stringify({ query: w.toolResultHtml }), status: 'done', result: w.toolResultHtml, is_error: false, ms: 210 },
        { seq: 3, round: 0, at: w.before.length, call_id: 'c3', server: 'search', tool: 'web_search', function_name: 'web_search', arguments: '{"query":"stopped"}', status: 'stopped', result: null, is_error: false, ms: null },
        { seq: 4, round: 0, at: w.before.length, call_id: 'c4', server: 'search', tool: 'web_search', function_name: 'web_search', arguments: '{"query":"interrupted"}', status: 'interrupted', result: null, is_error: false, ms: null },
      ],
    }], [w.other, w.other, { usage: USAGE }]],
  });
  await openConv(cardsCid);
  await page.waitForSelector('#chat-list .chat-tool');
  cards = await cardStates();
  ok(cards.length === 5, 'five cards are drawn');
  ok(cards[0].state === 'done' && cards[0].text.includes(w.states.done), 'done card');
  ok(cards[1].state === 'failed' && cards[1].text.includes(w.states.failed) && /429/.test(cards[1].text), 'failed card shows the reason');
  ok(cards[2].state === 'done', 'third card');
  ok(cards[3].state === 'stopped' && cards[3].text.includes(w.states.stopped), 'stopped card');
  ok(cards[4].state === 'interrupted' && cards[4].text.includes(w.states.interrupted), 'interrupted card');
  for (const sc of await statsTexts()) for (const label of w.labels) ok(sc.includes(label), `every reply has the five figures (${label})`);
  // expand the first card: input, result as plain text, and the source link opens in the system browser
  await page.click('#chat-list .chat-tool [data-action="chat-tool-toggle"]');
  await page.waitForSelector('#chat-list .chat-tool .chat-tool-body');
  const body = await page.locator('#chat-list .chat-tool .chat-tool-body').first().innerText();
  ok(body.includes(`"query": "${w.query}"`) && body.includes('https://example.com/x100-firmware'), 'the expanded card shows the input and result');
  await page.locator('#chat-list .chat-tool .chat-tool-result a[data-action="chat-link"]').first().click();
  await page.waitForFunction(() => window.opened.includes('https://example.com/x100-firmware'));
  ok(true, 'a source link is handed to the system browser');
  // the card whose result looks like HTML stays text: no image, no bold
  ok(await page.evaluate(() => document.querySelectorAll('#chat-list .chat-tool-result img, #chat-list .chat-tool-result b').length) === 0, 'tool results never become markup');
  await page.evaluate(() => document.querySelector('#chat-list').scrollTo(0, 0));
  await shot(`cards-${l}-light`);
  await page.evaluate(() => { const l = document.querySelector('#chat-list'); l.scrollTop = l.scrollHeight; });
  await shot(`cards-stats-${l}-light`);
  await page.evaluate(() => { const l = document.querySelector('#chat-list'); l.scrollTop = 0; });
  await u.theme('dark');
  await shot(`cards-${l}-dark`);
  await u.theme('light');

  /* ---------- 4. running, stop while running, a remembered allowance and revoking it ---------- */
  await reset();
  const live = await seed({ title: w.title, turns: [], tools: { search: true, mcp: [] }, search: SEARCH });
  await openConv(live);
  await send(live, w.question);
  await page.evaluate(({ cid, before, query }) => { fake.delta(cid, before); fake.addTool(cid, { arguments: JSON.stringify({ query }) }); }, { cid: live, before: w.before, query: w.query });
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  // tick "allow in this conversation": the allow button says Allow
  await page.click('#chat-tool-remember');
  ok((await dlgState()).allow === w.allow, 'ticking remember changes the button to Allow');
  await page.click('#chat-tool-allow');
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'running');
  const allowCall = await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tool_decide').at(-1)[1]);
  ok(allowCall.allow === true && allowCall.remember === true, 'allow with remember reaches the backend');
  await page.waitForSelector('#chat-list .chat-tool .chat-tool-spin');
  await shot(`running-${l}-light`);
  // the next call of the same tool goes straight to running, with no dialog (the allowance is remembered)
  await page.evaluate(({ cid }) => { fake.stepTool(cid, 0, { status: 'done', result: '1. note', ms: 120 }); fake.addTool(cid, { seq: 1, arguments: '{"query":"again"}' }); }, { cid: live });
  await page.waitForFunction(() => document.querySelector('#chat-list .chat-tool[data-seq="1"]')?.dataset.state === 'running');
  ok(!(await page.evaluate(() => !!document.querySelector('#dlg-chat-tool')?.open)), 'a remembered call is not asked again');
  ok(await page.evaluate(() => document.querySelector('#chat-part-dest').innerText.includes('web_search')), 'the allowance is listed above the composer');
  // revoke it from the list
  await page.click('#chat-part-dest [data-action="chat-tool-forget"]');
  await page.waitForFunction(() => !document.querySelector('#chat-part-dest [data-action="chat-tool-forget"]'));
  ok(await page.evaluate(() => fake.calls.some(([c]) => c === 'chats_tool_forget')), 'revoking reaches the backend');
  ok(await page.evaluate((id) => (fake.conversations.get(id).grants || []).length === 0, live), 'the grant is gone from the conversation');
  // stop while a tool runs, with the Stop button on the card
  await page.click('#chat-list .chat-tool[data-seq="1"] [data-action="chat-tool-stop"]');
  await page.waitForFunction(() => document.querySelector('#chat-list .chat-tool[data-seq="1"]')?.dataset.state === 'stopped');
  ok(await page.evaluate(() => !fake.running.size), 'stopping frees the turn');
  await send(live, l === 'en' ? 'Go on' : '继续');
  ok(await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_send').length) === 2, 'the conversation goes on after stopping a tool');
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => !fake.running.size);

  /* ---------- 5. a cloud conversation: the destination lines and the dialog ---------- */
  await reset();
  const cloud = await seed({
    title: w.title, cloud: true, service: { baseUrl: 'https://api.example.com/v1', model: 'gpt-4o-mini', keyRef: 'ref-1' },
    tools: { search: true, mcp: [] }, search: SEARCH, turns: [],
  });
  await openConv(cloud);
  await page.evaluate(() => import('/js/screens/chat/targets.js').then((t) => t.readService()));
  await page.waitForFunction(() => document.querySelector('#chat-part-cloud')?.innerText.includes('api.example.com'));
  const cloudLines = await page.locator('#chat-part-cloud').innerText() + '\n' + await page.locator('#chat-part-dest').innerText();
  ok(/tool calls and results|工具调用与结果/.test(cloudLines), 'the cloud line says tool calls and results go there too');
  ok(/api\.search\.brave\.com/.test(cloudLines) && /cloud|云端/.test(cloudLines), 'the search line says the result goes to the cloud');
  await shot(`dest-cloud-${l}-light`);
  await send(cloud, w.question);
  await page.evaluate(({ cid, before, query }) => { fake.delta(cid, before); fake.addTool(cid, { arguments: JSON.stringify({ query }) }); }, { cid: cloud, before: w.before, query: w.query });
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  d = await dlgState();
  ok(d.text.includes('api.example.com') && d.text.includes('gpt-4o-mini'), 'the cloud dialog says which service and model get the result');
  ok(d.text.includes('api.search.brave.com'), 'the cloud dialog names the search service');
  await shot(`confirm-cloud-${l}-light`);
  // Escape closes the dialog and is a refusal
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-tool')?.open);
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'denied');
  ok((await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tool_decide').at(-1)[1])).allow === false, 'Escape is Cancel');
  await page.evaluate((cid) => { fake.delta(cid, ' '); fake.end(cid, 'done'); }, cloud);
  await page.waitForFunction(() => !fake.running.size);

  /* ---------- 6. reload with a waiting call and a running call: both come back ---------- */
  await reset();
  const reloadId = await seed({ title: w.title, turns: [], tools: { search: true, mcp: [] }, search: SEARCH });
  await openConv(reloadId);
  await send(reloadId, w.question);
  await page.evaluate(({ cid, before, query }) => { fake.delta(cid, before); fake.addTool(cid, { arguments: JSON.stringify({ query }) }); }, { cid: reloadId, before: w.before, query: w.query });
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  await page.evaluate(() => sessionStorage.setItem('chat-tools-snapshot', JSON.stringify(fake.snapshot())));
  await page.addInitScript(() => {
    const s = sessionStorage.getItem('chat-tools-snapshot');
    if (s && window.fake) window.fake.restore(JSON.parse(s));
  });
  await page.reload();
  await page.waitForSelector('#main:not([aria-busy])');
  await u.lang(l);
  await page.waitForSelector('#chat-rows .chat-row-main');
  await page.locator('#chat-rows .chat-row-main').first().click();
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  d = await dlgState();
  ok(d.active === 'chat-tool-cancel' && d.remember === false, 'after a reload the dialog comes back with the focus on Cancel');
  ok(d.input.includes(w.query) && d.text.includes('api.search.brave.com'), 'after a reload the waiting call shows its whole input again');
  await page.waitForSelector('#chat-list .chat-tool[data-state="awaiting"]');
  ok(true, 'the waiting card is back');
  await shot(`reload-waiting-${l}`);
  // Enter while the focus is on the checkbox is still Cancel
  await page.focus('#chat-tool-remember');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-tool')?.open);
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'denied');
  ok((await page.evaluate(() => fake.calls.filter(([c]) => c === 'chats_tool_decide').slice(-1)[0][1])).allow === false, 'Enter off the default button still cancels');
  await page.evaluate((cid) => { fake.delta(cid, ' '); fake.end(cid, 'done'); }, reloadId);
  await page.waitForFunction(() => !fake.running.size);
  // now a running call across a reload
  await send(reloadId, w.question);
  await page.evaluate(({ cid, query }) => { fake.delta(cid, ''); fake.addTool(cid, { arguments: JSON.stringify({ query }) }); }, { cid: reloadId, query: w.query });
  await page.waitForFunction(() => document.querySelector('#dlg-chat-tool')?.open);
  await page.click('#chat-tool-allow');
  await page.waitForFunction(() => document.querySelector('#chat-list .chat-tool[data-state="running"]'));
  await page.evaluate(() => sessionStorage.setItem('chat-tools-snapshot', JSON.stringify(fake.snapshot())));
  await page.reload();
  await page.waitForSelector('#main:not([aria-busy])');
  await u.lang(l);
  await page.waitForSelector('#chat-rows .chat-row-main');
  await page.locator('#chat-rows .chat-row-main').first().click();
  await page.waitForSelector('#chat-list .chat-tool[data-state="running"]');
  ok(!(await page.evaluate(() => !!document.querySelector('#dlg-chat-tool')?.open)), 'a running call is not asked again');
  await shot(`reload-running-${l}`);
  await page.click('#chat-send[data-action="chat-stop"]');
  await page.waitForFunction(() => !fake.running.size);
  await page.waitForFunction(() => [...document.querySelectorAll('#chat-list .chat-tool')].at(-1)?.dataset.state === 'stopped');
  await page.waitForFunction(() => !document.querySelector('#chat-send[data-action="chat-stop"]'));
  ok(true, 'a stopped call after a reload leaves the composer free');

  /* ---------- 7. notices: tools refused, no room, repeat stop ---------- */
  await reset();
  const notice = await seed({ title: w.title, turns: [], tools: { search: true, mcp: [] }, search: SEARCH });
  await openConv(notice);
  await send(notice, w.question);
  await page.evaluate(() => { const [id] = [...fake.running.keys()]; fake.end(id, 'failed', { error: { code: 'chat_tools_refused', params: { said: 'tools are not supported' } } }); });
  await page.waitForFunction(() => document.querySelector('#chat-card .err-block'));
  let cardText = await page.locator('#chat-card').innerText();
  ok(cardText.includes(w.refused) && cardText.includes('tools are not supported'), 'the refused notice gives the reason');
  ok(await page.locator('#chat-card .err-block [data-action="chat-tools-off-retry"]').count() === 1, 'the refused notice offers to turn tools off and retry');
  await shot(`notice-refused-${l}`);
  await page.click('#chat-card [data-action="chat-tools-off-retry"]');
  await page.waitForFunction(() => fake.calls.some(([c]) => c === 'chats_regenerate'));
  ok(await page.evaluate((id) => fake.conversations.get(id).tools.search === false, notice), 'retry runs with tools off');
  await page.waitForFunction(() => fake.running.size > 0);
  await page.evaluate(() => { const [id] = [...fake.running.keys()]; fake.end(id, 'failed', { error: { code: 'chat_tools_space', params: { used: 41200, max: 32768 } } }); });
  await page.waitForFunction(() => document.querySelector('#chat-card .err-block'));
  cardText = await page.locator('#chat-card').innerText();
  ok(cardText.includes(w.space) && cardText.includes('41200') && cardText.includes('32768'), 'the no-room notice gives the numbers');
  ok(await page.locator('#chat-card .err-block [data-action="chat-models"]').count() === 1, 'the no-room notice offers another model');
  await shot(`notice-space-${l}`);
  await openConv(notice);
  await send(notice, w.question);
  await page.evaluate(() => { const [id] = [...fake.running.keys()]; fake.end(id, 'failed', { error: { code: 'chat_tools_repeat', params: {} } }); });
  await page.waitForFunction(() => document.querySelector('#chat-card .err-block'));
  cardText = await page.locator('#chat-card').innerText();
  ok(cardText.includes(w.repeat), 'the repeat-stop notice is shown');
  await shot(`notice-repeat-${l}`);
  await page.evaluate(() => { const [id] = [...fake.running.keys()]; });
  await page.waitForFunction(() => !fake.running.size);

  /* ---------- 8. a non-Windows platform still has the browser entry, and a template without tools ---------- */
  await reset();
  const menuCid = await seed({ title: w.title, turns: [], tools: { search: false, mcp: [] } });
  await openConv(menuCid);
  await page.evaluate(() => { window.__plinth.S.hw = { gpus: [], os: 'Ubuntu 24.04' }; });
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search'));
  const platMenu = await page.locator('#chat-tools').innerText();
  ok(platMenu.includes('www.bing.com'), 'a non-Windows platform still offers the auto browser entry');
  ok(!(await page.evaluate(() => document.querySelector('#chat-tools-search').disabled)), 'the search checkbox works without a key store');
  ok(await page.locator('#chat-tools [data-action="chat-search-settings"]').count() === 1, 'with the settings button');
  await shot(`menu-nonwindows-${l}`);
  await page.keyboard.press('Escape');
  await page.evaluate(() => { window.__plinth.S.hw = { gpus: [] }; });
  await page.evaluate(() => {
    window.capAnswers.chat_capabilities = { model: instanceFixture.name, vision: true, tools: { supported: false, why: 'chat_template' } };
    setModel({ ...window.model, started_ms: (window.model.started_ms || 0) + 1 });
  });
  await page.evaluate(() => import('/js/screens/chat/tools.js').then((m) => m.setCaps({ model: instanceFixture.name, tools: { supported: false, why: 'chat_template' } })));
  await page.evaluate(() => import('/js/store.js').then((m) => m.notify('chat')));
  await page.click('#chat-tools-button');
  await page.waitForFunction(() => document.querySelector('#chat-tools #chat-tools-search'));
  const tmplMenu = await page.locator('#chat-tools').innerText();
  ok(tmplMenu.includes(w.template), 'a template without tools says so in the menu');
  ok(await page.evaluate(() => document.querySelector('#chat-tools-search').disabled), 'and search is disabled');
  await shot(`menu-template-${l}`);
  await page.keyboard.press('Escape');
  await page.evaluate(() => {
    window.capAnswers.chat_capabilities = { model: instanceFixture.name, vision: true, tools: { supported: true, why: 'chat_template' } };
    setModel({ ...window.model, started_ms: (window.model.started_ms || 0) + 1 });
  });
  await page.evaluate(() => import('/js/screens/chat/tools.js').then((m) => m.setCaps({ model: instanceFixture.name, tools: { supported: true, why: 'chat_template' } })));
  await u.done();
  await page.waitForTimeout(100);
  await u.browser.close();
}

for (const l of ['zh-CN', 'en']) await runLang(l);
console.log(`PASS: ${checks} checks, screenshots in ${out}`);
