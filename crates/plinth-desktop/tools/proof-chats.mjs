// The saved conversations of the chat page in a real browser: screenshots, keyboard, the drawer, scrolling and speed.
//   node tools/proof-chats.mjs <output directory> [--shots] [browser channel, default msedge]
// `--shots` stops after the screenshots. How the page is served, and what fails the run by itself: ui-in-edge.mjs.
// The rules (what is sent, which event goes where) are in tools/test-chats.mjs.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { openUi } from './ui-in-edge.mjs';

const args = process.argv.slice(2).filter((a) => a !== '--shots');
const out = resolve(args[0] || 'tmp/chats');
mkdirSync(out, { recursive: true });
const channel = args[1] || 'msedge';

const WORDS = {
  en: {
    pinned: ['Packing list for the mountains', 'Notes on the reading group'],
    today: ['Rename photos by date', 'A letter to the landlord', 'What is a hash?'],
    earlier: ['Bread with less salt', 'Regex for phone numbers', 'Compare two text files', 'Names for a grey cat', 'Fix the garden pump', 'A week in Lisbon', 'Python virtual environments', 'Why is the sky blue?', 'Budget for March', 'Explain compound interest'],
    ask: 'How do I rename my photos by the date they were taken?',
    answer: 'The date is in the **EXIF** data of each picture. This renames every `.jpg` in a folder:\n\n```python\nfrom pathlib import Path\nfrom PIL import Image\n\nfor p in Path("photos").glob("*.jpg"):\n    taken = Image.open(p).getexif().get(306)  # DateTime\n    if taken:\n        p.rename(p.with_name(taken.replace(":", "-") + ".jpg"))\n```\n\nA picture without a date keeps its name.',
    more: 'And if two were taken in the same second?', moreAnswer: 'Then the second one would replace the first. Add a number: `2026-05-01 10-00-00 (2).jpg`.',
    third: 'Can it undo the change?', thirdAnswer: 'Write the old and new names to a list first. With it, the names can be put back in one go.',
    query: 'number', temporary: 'What should I give my sister?', temporaryAnswer: 'Something small that she uses every day, and a note.',
    notes: 'The person renames photos by the EXIF date with a Python script. Pictures without a date keep their name. Two pictures from the same second get a number.',
  },
  'zh-CN': {
    pinned: ['进山要带的东西', '读书会笔记'],
    today: ['按日期给照片改名', '写给房东的一封信', '哈希是什么'],
    earlier: ['少放盐的面包', '匹配手机号码的正则', '比较两个文本文件', '给灰猫起名字', '修花园的水泵', '里斯本一周', 'Python 虚拟环境', '天空为什么是蓝的', '三月的预算', '讲讲复利'],
    ask: '怎么按拍摄日期给照片改名？',
    answer: '日期在每张照片的 **EXIF** 信息里。下面的脚本给文件夹里所有 `.jpg` 改名：\n\n```python\nfrom pathlib import Path\nfrom PIL import Image\n\nfor p in Path("photos").glob("*.jpg"):\n    taken = Image.open(p).getexif().get(306)  # 拍摄时间\n    if taken:\n        p.rename(p.with_name(taken.replace(":", "-") + ".jpg"))\n```\n\n没有日期的照片保持原名。',
    more: '同一秒拍了两张怎么办？', moreAnswer: '那样第二张会盖掉第一张。加一个编号就行：`2026-05-01 10-00-00 (2).jpg`。',
    third: '改完还能改回去吗？', thirdAnswer: '先把旧名字和新名字写进一份清单，需要时照着清单一次改回来。',
    query: '日期', temporary: '送妹妹什么礼物好？', temporaryAnswer: '送一件她每天都用得到的小东西，再写张卡片。',
    notes: '用户用 Python 脚本按 EXIF 日期给照片改名。没有日期的照片保持原名。同一秒的两张照片加编号。',
  },
};

/** Fills the stand-in backend with a list like a person's. Runs in the page. */
function seedList(w) {
  const f = window.fake, now = Date.now(), minute = 60_000, day = 86_400_000;
  const target = { kind: 'local', model: window.instanceFixture.library_id, instance_alias: window.instanceFixture.alias };
  const stats = { usage: { ttft_ms: 84.2, total_tokens: 512, prefill_tps: 940, decode_tps: 61.3, completion_tokens: 431 } };
  w.earlier.forEach((title, i) => f.seed({ title, target, updated_at: now - (i + 1.2) * day, turns: [[title, w.thirdAnswer]] }));
  w.today.slice(1).forEach((title, i) => f.seed({ title, target, updated_at: Math.max(now - (i + 2) * 7 * minute, new Date(now).setHours(0, 0, 0, i)), turns: [[title, w.thirdAnswer]] }));
  w.pinned.forEach((title, i) => f.seed({ title, target, pinned: true, updated_at: now - (i + 3) * day, turns: [[title, w.thirdAnswer]] }));
  return f.seed({ title: w.today[0], target, updated_at: now, turns: [[w.ask, w.answer, stats], [w.more, w.moreAnswer, stats], [w.third, w.thirdAnswer, stats]] }).id;
}

/* ---------- screenshots ---------- */
for (const l of ['zh-CN', 'en']) {
  const w = WORDS[l];
  for (const v of ['light', 'dark']) {
    const u = await openUi({ channel });
    const { page } = u;
    await page.evaluate(({ v, l }) => { window.__plinth.S.settings.theme = v; }, { v, l });
    await u.lang(l);
    await u.theme(v);
    const id = await page.evaluate(seedList, w);
    const again = () => page.evaluate(async () => { const c = await import('/js/screens/chat/chats.js'); c.list.items.length = 0; c.list.loaded = false; c.list.next = null; await c.more(); });
    await again();
    const shot = async (name) => { await u.frame(); await page.waitForTimeout(350); await page.screenshot({ path: resolve(out, `chats-${name}-${l}-${v}.png`) }); };
    const open = (cid) => page.evaluate((cid) => import('/js/screens/chat/chats.js').then((c) => c.open(cid)), cid);

    await open(id);
    await page.evaluate(() => { document.querySelector('#chat-list').scrollTop = 0; });
    await shot('1-conversation');

    await page.setViewportSize({ width: 640, height: 900 });
    await shot('1b-figures-narrow');
    await page.setViewportSize({ width: 1280, height: 900 });
    // the same conversation with more than half of the context used
    await page.evaluate(async (id) => {
      const last = [...fake.conversations.get(id).messages.values()].at(-1), before = last.usage;
      last.usage = { ...before, total_tokens: 19450 };
      await (await import('/js/screens/chat/chats.js')).load(window.__plinth.S.chat);
      last.usage = before;
      const l = document.querySelector('#chat-list'); l.scrollTop = l.scrollHeight;
    }, id);
    await shot('1c-half-full');

    await page.fill('#chat-search', w.query);
    await page.waitForFunction(() => document.querySelectorAll('#chat-rows mark').length > 0);
    await page.click('#chat-rows .chat-row-main');
    await shot('2-search');
    await page.fill('#chat-search', '');

    await page.hover('#chat-rows .chat-row >> nth=5');
    await page.click('#chat-rows .chat-row >> nth=5 >> .icon-btn');
    await page.click('#chat-menu [data-action="chats-delete"]');
    await page.waitForSelector('.chat-undo');
    await shot('3-delete-undo');
    await page.click('.chat-undo button');

    await open(id);
    await page.click('#chat-title-menu');
    await page.click('#chat-menu [data-action="chat-compact"]');
    await page.evaluate(({ id, notes }) => { fake.compactStep(id, 1, 1, 1); fake.compactEnd(id, { content: notes }); }, { id, notes: w.notes });
    await page.waitForSelector('.chat-cut');
    await page.click('.chat-cut summary');
    await page.waitForTimeout(400);
    await page.evaluate(() => { const l = document.querySelector('#chat-list'); l.scrollTop += document.querySelector('.chat-cut').getBoundingClientRect().top - l.getBoundingClientRect().top - 170; });
    await shot('4-summary');

    // one message: its versions, its menu, the editor, and what a delete says
    const versions = await page.evaluate(({ w }) => {
      const usage = { completion_tokens: 96, decode_tps: 61.3 };
      const c = fake.seed({ title: w.today[0], target: { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias }, turns: [[w.ask, w.thirdAnswer, { usage }]] });
      fake.add(c, Math.min(...c.messages.keys()), 'assistant', w.moreAnswer, { usage });
      const [, , shown] = [...c.messages.values()];
      fake.add(c, shown.id, 'user', w.more);
      fake.add(c, c.current_leaf, 'assistant', w.thirdAnswer, { usage });
      return c.id;
    }, { w });
    await open(versions);
    await page.hover('.ask-block >> nth=0');
    await page.mouse.move(700, 300);
    await shot('10-versions');
    await page.hover('.reply-block >> nth=0');
    await page.click('.reply-block >> nth=0 >> [data-action="chats-message-menu"]');
    await shot('11-message-menu');
    await page.keyboard.press('Escape');
    await page.hover('.ask-block >> nth=1');
    await page.click('.ask-block >> nth=1 >> [data-action="chats-edit"]');
    await shot('12-edit');
    await page.keyboard.press('Escape');
    await page.click('.ask-block >> nth=1 >> [data-action="chats-message-menu"]');
    await page.click('#chat-menu [data-action="chats-delete-message"]');
    await page.waitForSelector('.chat-undo');
    await shot('13-delete-message');
    await page.click('.chat-undo button');
    await page.waitForFunction(() => document.querySelectorAll('.ask-block').length === 2);
    await page.evaluate(() => { fake.fail.chats_import = { code: 'chat_import_not_plinth', params: { detail: 'the import is not a Plinth chat export' } }; });
    await page.click('[data-action="chats-import"]');
    await page.waitForSelector('[data-note="import"]');
    await shot('14-import-failed');
    await page.click('[data-note="import"]');

    await page.click('[data-action="chats-new-temporary"]');
    await page.fill('#chat-in', w.temporary);
    await page.press('#chat-in', 'Enter');
    await page.waitForFunction(() => fake.running.size === 1);
    await page.evaluate((text) => { const [c] = fake.running.keys(); fake.delta(c, text); }, w.temporaryAnswer);
    await shot('5-temporary');
    await page.evaluate(() => { const [c] = fake.running.keys(); fake.end(c); });

    await open(id);
    await page.evaluate(() => setModel({ state: 'stopped' }));
    await page.waitForSelector('#chat-why');
    await shot('6-no-model');
    await page.evaluate(() => setModel({ ...instanceFixture, name: 'Gemma-4-12B', library_id: 'google/gemma-4-12b/gemma.gguf', alias: 'gemma' }));
    await page.waitForSelector('#chat-why [data-action="chat-pick-running"]');
    await shot('7-other-model');
    await page.click('#chat-why [data-action="chat-pick-running"]');

    await page.setViewportSize({ width: 760, height: 620 });
    await shot('8-narrow');
    await page.click('#chat-drawer');
    await shot('9-narrow-drawer');
    u.done();
    await u.browser.close();
  }
}
if (process.argv.includes('--shots')) { console.log(`ok: screenshots in ${out}`); process.exit(0); }

const u = await openUi({ channel });
const { page, frame } = u;
await page.evaluate(seedList, WORDS.en);
await page.evaluate(async () => { const c = await import('/js/screens/chat/chats.js'); c.list.loaded = false; await c.more(); });
await frame();

/* ---------- keyboard ---------- */
const at = () => page.evaluate(() => { const e = document.activeElement; return { what: e.dataset.action || e.id || e.tagName, key: e.closest('.chat-row')?.dataset.key || null, ring: getComputedStyle(e).outlineStyle, shown: getComputedStyle(e).opacity === '1' }; });
const press = async (...keys) => { for (const k of keys) { await page.keyboard.press(k); await frame(); } return at(); };
await page.focus('[data-action="chats-new"]');
const stops = [];
for (let i = 0; i < 8; i++) { await press('Tab'); await page.waitForTimeout(250); stops.push(await at()); }
assert.deepEqual(stops.map((s) => s.what), ['chats-new-temporary', 'chat-search', 'chats-open', 'chats-menu', 'chats-import', 'chat-models', 'chat-options', 'assistant-use'], 'the list is one stop, with its menu');
assert(stops.every((s) => s.ring === 'solid' && s.shown), `every stop is seen: ${JSON.stringify(stops)}`);
await page.focus('#chat-search');
const first = await press('ArrowDown'), second = await press('ArrowDown');
assert.notEqual(first.key, second.key);
assert.equal((await press('Shift+Tab', 'Tab')).key, second.key, 'Tab comes back to the row it left');
assert.equal((await press('Enter')).what, 'chats-open');
assert.equal(await page.evaluate(() => document.querySelector('.chat-row.on').dataset.key), second.key);
// the menu: open, move, close, and back to where it was
assert.equal((await press('Tab', 'Enter')).what, 'chats-rename');
assert.equal((await press('ArrowDown')).what, 'chats-pin');
assert.equal((await press('Escape')).what, 'chats-menu');
await press('Enter', 'Enter');
await page.keyboard.type('Named by keyboard');
await press('Enter');
await page.waitForFunction(() => document.querySelector('#h-chat').textContent.endsWith('Named by keyboard'));
await press('Tab', 'Enter', 'End');
assert.equal((await press('Enter')).what, 'chats-undo', 'after a delete the focus is on Undo');
await press('Enter');
await page.waitForFunction(() => document.querySelector('#h-chat').textContent.endsWith('Named by keyboard'));

// a click elsewhere ends the renaming, and the focus is where the click was
await page.click('#chat-title-menu');
await page.click('#chat-menu [data-action="chats-rename"]');
await page.keyboard.type('Named by a click');
await page.click('#chat-in');
await page.waitForFunction(() => document.querySelector('#h-chat').textContent.endsWith('Named by a click'));
assert.equal((await at()).what, 'chat-in');

/* ---------- a narrow window: the list is a drawer ---------- */
await page.setViewportSize({ width: 760, height: 620 });
await frame();
const inside = () => page.evaluate(() => !!document.activeElement.closest('#chat-side'));
await page.focus('#chat-drawer');
for (let i = 0; i < 12; i++) { await page.keyboard.press('Tab'); assert.equal(await inside(), false, 'the closed drawer has no stop'); }
await page.focus('#chat-drawer');
assert.equal((await press('Enter')).what, 'chat-search');
for (let i = 0; i < 20; i++) { await page.keyboard.press('Tab'); assert.equal(await page.evaluate(() => !!document.activeElement.closest('#chat-card')), false, 'nothing behind the open drawer'); }
await page.focus('#chat-search');
assert.equal((await press('Escape')).what, 'chats-drawer');
await press('Enter');
await page.setViewportSize({ width: 1280, height: 900 });
await frame();
assert.equal(await page.evaluate(() => document.querySelector('#chat-card').hasAttribute('inert')), false, 'a window made wide again is whole');
for (const width of [720, 899, 900, 1000, 1280]) {
  await page.setViewportSize({ width, height: 400 + (width % 3) * 100 });
  await frame();
  assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll('.chat-head, .composer, #chat-list, #chat-rows, .chat-side-head')].filter((n) => n.offsetParent && n.scrollWidth > n.clientWidth + 1).map((n) => n.className || n.id)), [], `nothing is cut off at ${width} px`);
}
await page.setViewportSize({ width: 1280, height: 900 });

/* ---------- what the reader is doing survives ---------- */
const long = await page.evaluate(() => {
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  return fake.seed({ title: 'Long', target, turns: Array.from({ length: 60 }, (_, i) => [`Question ${i}`, `Answer ${i}. ${'More words. '.repeat(20)}`]) }).id;
});
const go = (id, message) => page.evaluate(({ id, message }) => import('/js/screens/chat/chats.js').then((c) => (message ? c.openHit(id, message) : c.open(id))), { id, message });
await go(long);
await frame();
assert.equal(await page.evaluate(() => { const m = document.querySelector('#main'); return m.scrollHeight - m.clientHeight; }), 0, 'only the parts of the page scroll, never the page');
const place = () => page.evaluate(() => { const l = document.querySelector('#chat-list'); return { top: Math.round(l.scrollTop), gap: Math.round(l.scrollHeight - l.scrollTop - l.clientHeight), n: l.querySelectorAll('.msg').length, first: l.querySelector('.msg p').textContent }; });
assert.deepEqual([(await place()).gap, (await place()).n], [0, 30], 'opened at its end');
await page.setViewportSize({ width: 1280, height: 600 });
await frame();
assert.equal((await place()).gap, 0, 'a smaller window keeps the end in view');
await page.setViewportSize({ width: 1280, height: 900 });
await frame();
// scrolling to the top brings more, and the words under the eye stay where they are
const mark = await page.evaluate(() => { const l = document.querySelector('#chat-list'); window.mark = l.querySelector('.msg'); l.scrollTop = 100; return window.mark.getBoundingClientRect().top; });
await page.waitForFunction(() => document.querySelectorAll('#chat-list .msg').length === 60);
await frame();
assert(Math.abs(await page.evaluate(() => window.mark.getBoundingClientRect().top) - mark) < 2, 'nothing jumped');
// another conversation and back: the same place
const before = await place();
await page.click('#chat-rows .chat-row-main >> nth=4');
await frame();
await go(long);
await frame();
assert.equal((await place()).top, before.top);
// a message far up, from the search
const target = await page.evaluate((id) => [...fake.conversations.get(id).messages.values()][5].id, long);
await go(long, target);
await frame();
assert.match(await page.evaluate(() => document.querySelector('.msg.found').textContent), /Answer 2\./);
assert.equal(await page.evaluate(() => { const l = document.querySelector('#chat-list').getBoundingClientRect(), m = document.querySelector('.msg.found').getBoundingClientRect(); return m.top >= l.top && m.top < l.bottom; }), true);
// it has the focus, for the keyboard, and a tint that goes; no ring stays around it
await page.keyboard.press('Shift');
const tint = () => page.evaluate(() => { const n = document.activeElement, b = n.matches('.msg') ? n : n.querySelector('.msg'); return [getComputedStyle(n).outlineStyle, Number(getComputedStyle(b, '::after').opacity) > 0]; });
await page.waitForTimeout(500);
assert.deepEqual(await tint(), ['none', true]);
await page.waitForTimeout(1900);
assert.deepEqual(await tint(), ['none', false]);
await page.evaluate(() => document.activeElement.classList.add('was-found'));
// a selection, and half a word of an input method, while a reply in another conversation ends and this one is redrawn
await page.evaluate(() => {
  const p = document.querySelector('.was-found .md p'); const r = document.createRange(); r.setStart(p.firstChild, 0); r.setEnd(p.firstChild, 6);
  getSelection().removeAllRanges(); getSelection().addRange(r);
  document.querySelector('#chat-in').value = 'typed'; document.querySelector('#chat-in').dispatchEvent(new InputEvent('input', { bubbles: true }));
  window.field = document.querySelector('#chat-in');
});
await page.evaluate(async () => {
  const { id } = fake.seed({ title: 'Background', target: { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias } });
  await fake.handle('chats_send', { id, parent: null, version: 1, content: 'x', files: [] });
  fake.delta(id, 'words');
  fake.end(id);
});
await frame();
assert.deepEqual(await page.evaluate(() => [String(getSelection()), window.field.isConnected, window.field.value]), ['Answer', true, 'typed']);
/* ---------- a message that something is done to stays where it is ---------- */
const talk = await page.evaluate(() => {
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  const c = fake.seed({ title: 'Talk', target, turns: Array.from({ length: 12 }, (_, i) => [`Question ${i}`, `Answer ${i}. ${'More words. '.repeat(40)}`]) });
  const fifth = [...c.messages.values()][11];
  // a second version of an answer in the middle, with less below it
  c.other = fake.add(c, fifth.parent, 'assistant', `Other answer. ${'Fewer. '.repeat(10)}`).id;
  fake.setLeaf(c, [...c.messages.keys()][23]);
  return c.id;
});
await go(talk);
await frame();
/** Brings the message at `i` near the top, and tells where it is. */
const topOf = (i, scroll) => page.evaluate(([i, scroll]) => {
  const l = document.querySelector('#chat-list'), n = l.querySelectorAll('.ask-block, .reply-block')[i];
  if (scroll) l.scrollTop += n.getBoundingClientRect().top - l.getBoundingClientRect().top - 90;
  return Math.round(n.getBoundingClientRect().top);
}, [i, scroll]);
const stays = async (what, i, run) => {
  const was = await topOf(i, true);
  await frame();
  await run();
  await frame();
  assert(Math.abs(await topOf(i) - was) <= 1, `${what}: from ${was} to ${await topOf(i)}`);
};
const pressIn = async (i, action, item) => {
  const box = page.locator('#chat-list > :is(.ask-block, .reply-block)').nth(i);
  await box.hover();
  await box.locator(`[data-action="${item ? 'chats-message-menu' : action}"]`).first().click();
  if (item) await page.click(`#chat-menu [data-action="${action}"]`);
};
await stays('another version', 11, async () => {
  await page.locator('#chat-list > .reply-block').nth(5).locator('[data-action="chats-version"]').last().click();
  await page.waitForFunction(() => document.querySelectorAll('.ask-block').length === 6);
});
assert.equal((await at()).what, 'chats-version', 'the focus is on the button beside it');
await stays('and back', 11, async () => { await page.keyboard.press('Enter'); await page.waitForFunction(() => document.querySelectorAll('.ask-block').length === 12); });
await stays('deleting', 14, async () => { await pressIn(14, 'chats-delete-message', true); await page.waitForSelector('.chat-undo'); await page.click('.chat-undo button'); await page.waitForFunction(() => document.querySelectorAll('.ask-block').length === 12); });
await stays('editing', 6, () => pressIn(6, 'chats-edit'));
await stays('sending the edit', 6, async () => {
  await page.keyboard.type(' Changed.');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => window.__plinth.S.chat.busy);
  await page.evaluate((id) => { for (let i = 0; i < 60; i++) fake.delta(id, `Line ${i} of the new answer.\n\n`); }, talk);
});
assert((await place()).gap > 200, 'and the answer that is written below does not pull it away');
await page.evaluate((id) => fake.end(id), talk);

/* ---------- where the versions are ---------- */
// They are seen also while the buttons are not, so they are at an edge: below the figures of a reply, at the right of a question.
const places = await page.evaluate(async () => {
  const { S } = window.__plinth, chats = await import('/js/screens/chat/chats.js');
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias }, usage = { completion_tokens: 96, decode_tps: 61.3 };
  const c = fake.seed({ title: 'Versions', target, turns: [['one', 'a', { usage }]] });
  const [q, a] = [...c.messages.values()];
  fake.add(c, q.id, 'assistant', 'A', { usage });
  fake.add(c, c.current_leaf, 'user', 'two');
  const [, , A] = [...c.messages.values()];
  fake.add(c, A.id, 'user', 'TWO');
  fake.add(c, c.current_leaf, 'assistant', 'b');
  await chats.open(c.id);
  await new Promise((r) => setTimeout(r, 300));
  const box = (n) => n.getBoundingClientRect(), [reply] = document.querySelectorAll('.reply-block'), ask = document.querySelectorAll('.ask-block')[1];
  const part = (n, s) => box(n.querySelector(s));
  return {
    open: S.chat.cid === c.id,
    reply: part(reply, '.versions').left - box(reply).left,
    below: part(reply, '.versions').top - part(reply, '.reply-stats').bottom,
    replyButtons: box(reply).right - part(reply, '.msg-actions').right,
    ask: part(ask, '.msg').right - part(ask, '.versions').right,
    askButtons: part(ask, '.versions').left - part(ask, '.msg-actions').right,
  };
});
assert(places.open && Math.abs(places.reply) <= 1 && places.below >= 0 && Math.abs(places.replyButtons) <= 1 && Math.abs(places.ask) <= 1 && places.askButtons >= 0 && places.askButtons <= 10, `the versions are at the edge: ${JSON.stringify(places)}`);
/* ---------- the figures of a reply are always there ---------- */
// A rule of the owner: all five, under every reply, on the page itself. This fails when they are folded away, shown only under the
// pointer, cut off, or covered, whatever the markup is then.
await page.mouse.move(5, 5);
await page.evaluate(async () => {
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  const usage = { ttft_ms: 12084.204, total_tokens: 131072, prefill_tps: 12940.04, decode_tps: 161.3, completion_tokens: 32768 };
  const c = fake.seed({ title: 'Figures', target, turns: [['one', 'a', { usage }], ['two', 'b', { usage, status: 'stopped' }], ['three', 'c', { usage }]] });
  await (await import('/js/screens/chat/chats.js')).open(c.id);
  document.activeElement?.blur();
});
for (const width of [1280, 760, 420]) {
  await page.setViewportSize({ width, height: 900 });
  await page.waitForTimeout(300);
  const wrong = await page.evaluate(() => [...document.querySelectorAll('.reply-block')].flatMap((n, i) => {
    const bar = n.querySelector('.reply-stats'), box = bar?.getBoundingClientRect(), out = [];
    if (!bar?.checkVisibility({ opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: false })) return [`${i}: not seen`];
    const values = [...bar.querySelectorAll('strong')];
    if (values.length !== 5) out.push(`${i}: ${values.length} figures`);
    for (const part of bar.children) {
      const r = part.getBoundingClientRect();
      if (r.left < box.left - 1 || r.right > box.right + 1 || r.bottom > box.bottom + 1 || part.scrollWidth > part.clientWidth + 1 && getComputedStyle(part).overflow !== 'visible') out.push(`${i}: ${part.textContent} is cut off`);
    }
    if (bar.scrollWidth > bar.clientWidth + 1 || n.scrollWidth > n.clientWidth + 1) out.push(`${i}: wider than the page`);
    for (const b of n.querySelectorAll('.msg-foot button')) if (b.getBoundingClientRect().top < box.bottom - 1) out.push(`${i}: a button covers it`);
    bar.scrollIntoView({ block: 'center', behavior: 'instant' });
    const mid = values[0].getBoundingClientRect();
    if (!bar.contains(document.elementFromPoint(mid.left + 2, mid.top + mid.height / 2))) out.push(`${i}: something is in front of it`);
    return out;
  }));
  assert.deepEqual(wrong, [], `${width} px`);
}
await page.setViewportSize({ width: 1280, height: 900 });
// while a reply is written, the line keeps its height, and a reader further up is not moved
const grew = await page.evaluate(async () => {
  const { S } = window.__plinth, wait = () => new Promise((r) => setTimeout(r, 40)), list = document.querySelector('#chat-list');
  void (await import('/js/screens/chat/chats.js')).send(S.chat, 'go');
  await wait();
  const id = S.chat.cid, bar = () => list.querySelector('.reply-block:last-child .reply-stats').getBoundingClientRect().height, heights = new Set([Math.round(bar())]);
  for (let i = 0; i < 30; i++) { fake.delta(id, `Line ${i}\n\n`, { tokens: 7 ** (i % 5) + i, tok_s: 3.14 * 5 ** (i % 4) }); await wait(); heights.add(Math.round(bar())); }
  list.scrollTop = 0;
  await wait();
  const top = () => Math.round(list.querySelector('.ask-block').getBoundingClientRect().top), before = top();
  for (let i = 0; i < 10; i++) { fake.delta(id, 'more ', { tokens: 10 ** (i % 5), tok_s: 10 ** (i % 4) }); await wait(); }
  fake.end(id, 'done', { decode_tps: 99.5, completion_tokens: 1234 });
  await wait(); await wait();
  heights.add(Math.round(bar()));
  return { heights: [...heights], moved: top() - before };
});
assert.deepEqual([grew.heights.length, grew.moved], [1, 0], `the figures move nothing: ${JSON.stringify(grew)}`);

await go(talk);
await frame();

/* ---------- the buttons of a message without a pointer that hovers ---------- */
const shownIn = (i) => page.evaluate((i) => { const n = document.querySelectorAll('#chat-list > :is(.ask-block, .reply-block)')[i], a = n.querySelector('.msg-actions'); return [getComputedStyle(a).opacity === '1', [...a.querySelectorAll('button')].filter((b) => b.offsetParent).length]; }, i);
await page.mouse.move(5, 5);
await page.evaluate(() => document.activeElement.blur());
await page.waitForTimeout(400);
assert.deepEqual(await shownIn(1), [false, 3], 'quiet');
assert.deepEqual(await shownIn(7), [true, 3], 'the last reply has its buttons');
await page.locator('#chat-list > .reply-block').nth(0).locator('.msg-actions button').first().focus();
await page.waitForTimeout(400);
assert.deepEqual(await shownIn(1), [true, 3], 'they come with the focus');
assert.deepEqual([(await at()).what, (await press('Tab')).what, (await press('Tab')).what], ['chat-copy', 'chats-regenerate', 'chats-message-menu'], 'the keyboard reaches each of them');
assert.equal((await press('Enter')).what, 'chats-fork', 'so the menu does not have them again');
assert.equal((await press('Escape')).what, 'chats-message-menu');
await page.evaluate(() => document.activeElement.blur());
await page.emulateMedia({ reducedMotion: 'reduce' });
assert.equal(await page.evaluate(() => document.querySelector('.chat-app').getAnimations({ subtree: true }).filter((a) => a.effect.getKeyframes().some((k) => k.transform && k.transform !== 'none')).length), 0);
await page.emulateMedia({ reducedMotion: 'no-preference' });
u.done();
await u.browser.close();

/* ---------- a touch screen ---------- */
const finger = await openUi({ channel, touch: true });
await finger.page.evaluate(() => {
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias };
  const { id } = fake.seed({ title: 'Touched', target, turns: [['one', 'a'], ['two', 'b']] });
  return import('/js/screens/chat/chats.js').then(async (c) => { c.list.loaded = false; await c.more(); await c.open(id); });
});
await finger.frame();
assert.deepEqual(await finger.page.evaluate(() => [...document.querySelectorAll('.msg-actions')].map((a) => getComputedStyle(a).opacity === '1' && [...a.querySelectorAll('button')].filter((b) => b.offsetParent).length)), [1, 1, 1, 3], 'the menu of every message is there, and the last reply has its buttons');
await finger.page.tap('.reply-block [data-action="chats-message-menu"]');
assert.deepEqual(await finger.page.evaluate(() => [...document.querySelectorAll('#chat-menu button')].map((b) => b.dataset.action)), ['chat-copy', 'chats-regenerate', 'chats-fork', 'chats-delete-message'], 'and has everything');
await finger.page.tap('#chat-menu [data-action="chats-fork"]');
await finger.page.waitForFunction(() => document.querySelector('#h-chat').textContent === 'Touched (branch)');
await finger.page.tap('#chat-rows .chat-row >> nth=1 >> .icon-btn');
await finger.page.waitForSelector('#chat-menu [data-action="chats-export"]');
finger.done();
await finger.browser.close();

/* ---------- speed ---------- */
// The stand-in backend runs on the same thread, so its own work is measured first and taken off.
const s = await openUi({ channel, hash: '#/help', seed: () => {
  const target = { kind: 'local', model: instanceFixture.library_id, instance_alias: instanceFixture.alias }, now = Date.now();
  for (let i = 0; i < 5000; i++) fake.seed({ title: `Conversation ${i} about something`, target, updated_at: now - i * 600_000, turns: [[`Question ${i}`, 'Short answer.']] });
  const answer = 'Here is **how**:\n\n1. one\n2. two with `code`\n\n```js\nconst a = 1; // comment\nfunction f(x) { return x + a; }\n```\n\n| a | b |\n|---|---|\n| 1 | $x^2$ |\n\nAnd a few more words to end with.';
  for (const [title, n] of [['Six hundred messages', 300], ['Another long one', 300]]) window[`id${title[0]}`] = fake.seed({ title, target, updated_at: now + 1000, turns: Array.from({ length: n }, (_, i) => [`Question number ${i} of a long talk`, answer]) }).id;
} });
const cost = (cmd, req) => s.page.evaluate(async ([cmd, req]) => { const t = performance.now(); for (let i = 0; i < 5; i++) await fake.handle(cmd, req); return (performance.now() - t) / 5; }, [cmd, req]);
const ids = await s.page.evaluate(() => ({ a: window.idS, b: window.idA }));
const backend = { list: await cost('chats_list', { limit: 50 }), get: await cost('chats_get', { id: ids.a }) };
/** The time from a click until the next frame is on the screen, without the backend's part. */
const timed = async (name, off, run, arg) => {
  const ms = await s.page.evaluate(async ([source, arg]) => {
    const t = performance.now();
    await (0, eval)(`(${source})`)(arg);
    document.querySelector('.chat-app')?.getBoundingClientRect();
    await new Promise((r) => requestAnimationFrame(() => { const c = new MessageChannel(); c.port1.onmessage = r; c.port2.postMessage(0); }));
    return performance.now() - t;
  }, [String(run), arg]);
  console.log(`speed ${name}: ${(ms - off).toFixed(0)} ms`);
};
const openIt = (id) => import('/js/screens/chat/chats.js').then((c) => c.open(id));
await timed('open the chat page, 5000 conversations', backend.list, async () => { location.hash = '#/chat'; const { list } = await import('/js/screens/chat/chats.js'); while (!list.loaded) await new Promise((r) => setTimeout(r)); });
await timed('open a conversation of 600 messages', backend.get, openIt, ids.a);
await timed('switch to another of 600 messages', backend.get, openIt, ids.b);
await timed('switch back to the first', 0, openIt, ids.a);
await timed('show 30 earlier messages', 0, () => { document.querySelector('[data-action="chats-earlier"]').click(); });
await timed('the next page of the list', backend.list, async () => { await (await import('/js/screens/chat/chats.js')).more(); });
await s.page.evaluate(async () => { const c = await import('/js/screens/chat/chats.js'); while (c.list.next) await c.more(); });
await timed('redraw with all 5000 rows in the list', 0, () => import('/js/screens/chat.js').then((c) => c.render()));
await timed('open a conversation with all 5000 rows in the list', backend.get, openIt, ids.b);
s.done();
console.log(`ok: ${s.browser.version()}, screenshots in ${out}`);
await s.browser.close();
