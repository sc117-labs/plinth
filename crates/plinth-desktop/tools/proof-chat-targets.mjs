// Choosing where a conversation goes, in a real browser: screenshots, the keyboard, the focus, a narrow window and a touch screen.
//   node tools/proof-chat-targets.mjs <output directory> [--shots] [browser channel, default msedge]
// `--shots` stops after the screenshots. The rules are in tools/test-chat-targets.mjs; how the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const args = process.argv.slice(2).filter((a) => a !== '--shots');
const out = resolve(args[0] || 'tmp/chat-targets');
mkdirSync(out, { recursive: true });
const channel = args[1] || 'msedge';

const WORDS = {
  en: { title: 'Rename photos by date', ask: 'How do I rename my photos by the date they were taken?', answer: 'Read the date from each file first, then build the new name from it.', draft: 'And if two were taken in the same second?' },
  'zh-CN': { title: '按日期给照片改名', ask: '怎么按拍摄日期给照片改名？', answer: '先读出每个文件的拍摄日期，再用它组成新名字。', draft: '同一秒拍了两张怎么办？' },
};

/** Runs in the page: a library, a service, and an instance that is started by hand (`finish`). */
async function scene() {
  const { S } = window.__plinth, chats = await import('/js/screens/chat/chats.js'), targets = await import('/js/screens/chat/targets.js');
  const model = (repo, file, gb) => ({ id: `${repo}@main`, repo, name: repo.split('/')[1], source: 'download', path: 'D:/models', size_gb: gb, files: [{ name: file, size_gb: gb, id: `${repo}/main/${file}`, kind: 'model', gguf_arch: 'qwen3' }] });
  const library = [model('google/gemma-4-12b-it-GGUF', 'gemma-4-12b-it-Q4_K_M.gguf', 7.3), model('Qwen/Qwen3.5-27B-GGUF', 'Qwen3.5-27B-Q5_K_M.gguf', 19.1), model('Qwen/Qwen3.5-9B-GGUF', 'qwen3.5-9b-q4.gguf', 5.4), model('ibm-granite/granite-4.0-h-small-GGUF', 'granite-4.0-h-small-Q4_K_M.gguf', 18.2)];
  const runs = (l) => ({ ...window.instanceFixture, name: l.name.replace(/-GGUF$/, ''), repo: l.repo, file: l.files[0].name, library_id: l.files[0].id, alias: l.name });
  Object.assign(S, { library, libraryIndexing: false });
  window.setModel(runs(library[2]));
  const core = window.__TAURI__.core, invoke = core.invoke.bind(core);
  core.invoke = async (cmd, a) => {
    if (cmd === 'instance_switch') {
      const l = library.find((x) => x.repo === a.req.repo);
      window.setModel({ ...runs(l), state: 'starting' });
      return new Promise((ok, no) => { window.finish = (code) => { if (code) { window.setModel({ ...runs(l), state: 'error' }); no(JSON.stringify({ code, params: {} })); } else { window.setModel(runs(l)); ok(null); } }; });
    }
    if (cmd === 'hub_call') return { status: 404, body: {} };
    return invoke(cmd, a);
  };
  window.t = {
    chats, targets, library, S,
    local: (i) => ({ kind: 'local', model: library[i].files[0].id, instance_alias: library[i].name }),
    cloud: { kind: 'service', service_id: 'ref-a', model: 'gpt-5-mini', instance_alias: null, host: 'api.example.com' },
    service: async (s, error = null) => { window.fake.service = s; window.fake.serviceError = error; await targets.readService(); },
    open: async (w, target) => { const c = window.fake.seed({ title: w.title, target, turns: [[w.ask, w.answer]] }); await chats.open(c.id); return c.id; },
    stop: () => window.setModel({ state: 'stopped' }), run: (i) => window.setModel(runs(library[i])),
  };
  window.SAVED = { baseUrl: 'https://api.example.com/v1', model: 'gpt-5-mini', keyRef: 'ref-a' };
  window.fake.serviceModels = ['gpt-5', 'gpt-5-mini', 'gpt-5-nano', 'o4-mini', 'text-large-2'];
  await t.service({ ...window.SAVED });
}
const start = async (o = {}) => { const u = await openUi({ channel, ...o }); await u.page.evaluate(scene); return u; };

/* ---------- screenshots ---------- */
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  for (const v of ['light', 'dark']) {
    const u = await start(), { page } = u;
    await u.lang(l);
    await page.evaluate((v) => { t.S.settings.theme = v; }, v);
    await u.theme(v);
    const shot = async (name) => { await page.waitForTimeout(350); await page.screenshot({ path: `${out}/targets-${name}-${l}-${v}.png` }); };
    const open = (target) => page.evaluate(({ w, target }) => t.open(w, typeof target === 'number' ? t.local(target) : target === 'cloud' ? t.cloud : target), { w, target });

    await open(2);
    await page.click('#chat-model');
    await shot('1-panel');
    await page.click('[data-action="chat-models-list"]');
    await page.waitForSelector('.chat-model-list');
    await page.evaluate(() => { const b = document.querySelector('#chat-models'); b.scrollTop = b.scrollHeight; });
    await shot('2-model-list');
    await page.keyboard.press('Escape');

    await page.fill('#chat-in', w.draft);
    await page.click('#chat-model');
    await page.click('[data-action="chat-start"] >> nth=0');
    await page.waitForFunction(() => window.finish);
    await page.evaluate(async () => { t.S.mon.model = { state: 'loading', loading_progress: 0.42, loading_stage: 'loading_weights' }; (await import('/js/store.js')).notify('mstate'); });
    await shot('3-starting');
    await page.click('#chat-model');
    await shot('4-starting-panel');
    await page.keyboard.press('Escape');
    await page.evaluate(() => { t.S.mon.model = null; window.finish('start_out_of_memory'); });
    await page.waitForFunction(() => document.querySelector('#chat-why [data-action="chat-start"]'));
    await shot('5-not-started');

    await page.evaluate(() => t.run(2));
    await open('cloud');
    await shot('6-cloud');
    await page.evaluate(async () => { t.S.chat.attachments = ['photo-1.jpg', 'notes.txt'].map((name) => ({ kind: 'text', name, size: 1200, mime: 'text/plain', url: 'data:text/plain;base64,YQ==' })); await t.service({ ...SAVED, baseUrl: 'http://192.168.1.5:8000/v1' }); await t.targets.pickService(t.S.chat); });
    await page.click('.chat-cloud summary');
    await shot('7-cloud-files-open-line');

    await page.evaluate(() => t.service({ ...SAVED }));
    // what a service said about a reply, and one that said nothing
    await page.evaluate(async (w) => {
      const c = window.fake.seed({ title: w.title, target: t.cloud, turns: [[w.ask, w.answer, { usage: { ttft_ms: 812.402, total_tokens: 90, completion_tokens: 40, tokens: 40, tok_s: 25.4 } }], [w.draft, w.answer, { usage: { ttft_ms: 640.118, elapsed_ms: 2000 } }], [w.draft, w.answer]] });
      await t.chats.open(c.id);
    }, w);
    await shot('16-cloud-figures');
    await open(1);
    await shot('8-other-model');
    await page.evaluate(() => t.stop());
    await shot('9-model-off');
    await page.evaluate(() => { t.run(2); return t.service({ ...SAVED, keyRef: 'ref-b' }); });
    await open('cloud');
    await shot('10-service-changed');
    await page.evaluate(() => t.service(null));
    await shot('11-service-gone');
    await page.evaluate(() => t.service(null, 'byok_unavailable'));
    await shot('12-linux');
    await page.click('#chat-model');
    await shot('13-linux-panel');
    await page.keyboard.press('Escape');
    await page.evaluate(async () => { await t.service(null); t.stop(); t.S.library = []; t.chats.start(); });
    await shot('14-nothing-at-all');
    await page.evaluate(async () => { t.S.library = t.library; t.run(2); await t.service({ ...SAVED }); });
    await open(2);
    await page.setViewportSize({ width: 760, height: 900 });
    await page.click('#chat-model');
    await shot('15-narrow');
    await page.keyboard.press('Escape');
    await page.click('#chat-settings summary');
    u.done();
    await u.browser.close();
  }
}
if (process.argv.includes('--shots')) { console.log(`screenshots in ${out}`); process.exit(); }

/* ---------- keyboard ---------- */
const u = await start(), { page } = u;
await page.evaluate((w) => t.open(w, t.local(2)), WORDS.en);
const at = () => page.evaluate(() => { const e = document.activeElement; return { what: e.id || e.dataset.action || e.tagName, seen: getComputedStyle(e).outlineStyle !== 'none' }; });
const press = async (...keys) => { for (const k of keys) { await page.keyboard.press(k); await u.frame(); } return at(); };
await page.focus('#chat-model');
await press('Enter');
assert(await page.evaluate(() => document.querySelector('#chat-models').matches(':popover-open')));
const stops = [];
for (let i = 0; i < 8; i++) stops.push(await press('Tab'));
assert.deepEqual(stops.map((s) => s.what), ['chat-pick-running', 'chat-start', 'chat-start', 'chat-start', 'chat-pick-service', 'chat-model-name', 'chat-model-use', 'chat-models-list'], 'every choice is a stop');
assert(stops.every((s) => s.seen), 'and is seen to be one');
assert.equal((await press('ArrowUp', 'ArrowUp')).what, 'chat-model-name');
assert.equal((await press('Escape')).what, 'chat-model', 'Escape closes it and gives the focus back');
await press('Enter');
for (let i = 0; i < 6; i++) await press('Tab');
await page.keyboard.type('typed/model');
await press('Enter');
await page.waitForFunction(() => document.querySelector('#chat-model').textContent.includes('typed/model'));
assert.equal((await at()).what, 'chat-model');
assert(await page.evaluate(() => document.querySelector('#chat-part-cloud').textContent.includes('api.example.com')));

/* ---------- the panel follows, and leaves what is typed alone ---------- */
await page.click('#chat-model');
await page.fill('#chat-model-name', 'gpt');
await page.focus('#chat-model-name');
await page.evaluate(() => t.targets.listModels(t.S.chat));
await page.waitForSelector('.chat-model-list');
assert.deepEqual([await page.inputValue('#chat-model-name'), (await at()).what], ['gpt', 'chat-model-name']);
assert.equal(await page.locator('.chat-model-list .chat-model').count(), 3, 'what is typed is looked for in the list');
await page.keyboard.press('Escape');

/* ---------- a start takes nobody away ---------- */
await page.click('#chat-model');
await page.click('[data-action="chat-start"] >> nth=0');
await page.waitForFunction(() => window.finish);
await page.click('#chat-in');
await page.keyboard.type('written meanwhile');
await page.evaluate(() => window.finish());
await page.waitForFunction(() => !document.querySelector('#chat-why'));
assert.deepEqual([(await at()).what, await page.inputValue('#chat-in')], ['chat-in', 'written meanwhile']);

/* ---------- its place, also in a narrow and a low window ---------- */
for (const size of [{ width: 1280, height: 900 }, { width: 760, height: 900 }, { width: 420, height: 560 }]) {
  await page.setViewportSize(size);
  await page.click('#chat-model');
  await page.click('[data-action="chat-models-list"]');
  await page.waitForTimeout(200);
  const b = await page.evaluate(() => { const r = document.querySelector('#chat-models').getBoundingClientRect(), n = document.querySelector('#chat-models'); return { left: r.left, right: innerWidth - r.right, top: r.top, bottom: innerHeight - r.bottom, share: r.height / innerHeight, sideways: n.scrollWidth - n.clientWidth }; });
  assert(b.left >= 0 && b.right >= 0 && b.top >= 0 && b.bottom >= 0 && b.share <= 0.71 && b.sideways === 0, `${size.width}: ${JSON.stringify(b)}`);
  const cut = await page.evaluate(() => [...document.querySelectorAll('.chat-model-do > span')].filter((n) => n.scrollWidth > n.clientWidth).map((n) => n.textContent));
  assert.deepEqual(cut, [], 'what a press stops can be read whole');
  await page.keyboard.press('Escape');
}
u.done();
await u.browser.close();
console.log(`ok: screenshots in ${out}`);
