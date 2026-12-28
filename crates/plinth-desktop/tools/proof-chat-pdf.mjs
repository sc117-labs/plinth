// The cards of a PDF in the real page with real PDFs: every state as a picture, that the page stays free while a long one is read, the
// keyboard, and a narrow window.   node tools/proof-chat-pdf.mjs <output directory> [a directory with long.pdf, for the long one]
// The rules are in test-chat-pdf.mjs; what is read out of a PDF: proof-pdf.mjs; choosing from a long one: proof-chat-documents.mjs.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const out = resolve(process.argv[2] || 'tmp/chat-pdf'), samples = fileURLToPath(new URL('./pdf-samples/', import.meta.url)), more = process.argv[3];
mkdirSync(out, { recursive: true });
const PDF = (name) => join(samples, name);
for (const l of ['zh-CN', 'en']) for (const v of ['light', 'dark']) {
  const u = await openUi(), { page } = u;
  await u.lang(l);
  await u.theme(v);
  const shot = async (name) => { await page.waitForTimeout(350); await page.screenshot({ path: `${out}/${name}-${l}-${v}.png` }); };
  const add = async (...files) => { await page.setInputFiles('#chat-file', files.map(PDF)); await page.waitForFunction(() => !document.querySelector('[data-doc-bar]') && document.querySelector('#chat-attach-area li, #chat-docs .chat-docs')); };
  const off = () => page.evaluate(() => document.querySelector('#chat-send').disabled);
  const clear = async () => { while (await page.$('#chat-docs [data-action="chat-unattach"], #chat-attach-area [data-action="chat-unattach"], #chat-attach-area [data-action="chat-attach-entry-remove"]')) await page.click('#chat-docs [data-action="chat-unattach"], #chat-attach-area [data-action="chat-unattach"], #chat-attach-area [data-action="chat-attach-entry-remove"]'); };
  await page.fill('#chat-in', l === 'en' ? 'What sold best?' : '哪个卖得最好？');
  // held at a page, as a slow PC or a hard page would
  await page.evaluate(async () => {
    const docs = await import('/js/screens/chat/docs.js'), open = docs.reader.open;
    window.hold = 6;
    docs.reader.open = async (f, o) => { const pdf = await open(f, o); return { ...pdf, page: async (n) => { if (n === window.hold) await new Promise((r, no) => { window.go = r; o.signal.addEventListener('abort', () => no(o.signal.reason)); }); return pdf.page(n); } }; };
  });
  await page.setInputFiles('#chat-file', PDF('part-scan.pdf'));
  await page.waitForFunction(() => document.querySelector('[data-doc-bar]')?.value === 6);
  await shot('1-reading');
  // the button keeps the focus while pages go by
  await page.focus('[data-action="chat-attach-entry-remove"]');
  await page.evaluate(() => { window.hold = 9; window.go(); });
  await page.waitForFunction(() => document.querySelector('[data-doc-bar]')?.value === 9);
  assert.equal(await page.evaluate(() => document.activeElement.dataset.action), 'chat-attach-entry-remove');
  await page.keyboard.press('Enter');
  assert.equal(await page.$('#chat-attach-area li'), null, 'given up');
  await page.evaluate(() => { window.hold = 0; });
  await add('table.pdf');
  assert.equal(await off(), false);
  await shot('2-fits');
  await page.click('[data-action="chat-doc-view"]');
  assert.match(await page.inputValue('#chat-doc-text'), /相机 12,300 15,800/);
  await shot('3-view');
  await page.keyboard.press('Escape');
  await clear();
  await add('part-scan.pdf');
  await shot('4-some-pictures');
  await page.click('[data-action="chat-doc-pictures"]');
  await page.waitForFunction(() => document.querySelectorAll('#chat-attach-area .attach-thumb').length === 6);
  await shot('5-as-pictures');
  await clear();
  await add('password.pdf');
  await shot('6-password');
  await clear();
  await page.setViewportSize({ width: 400, height: 760 });
  await page.evaluate(() => window.setModel({ ...window.model, ctx: 32768 }));
  await add('part-scan.pdf');
  assert(await page.evaluate(() => { const c = document.querySelector('.chat-card').getBoundingClientRect(); return document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('.doc-card, .doc-card button')].every((n) => n.getBoundingClientRect().right <= c.right); }), 'nothing is wider than a narrow window');
  await shot('7-narrow');
  if (more && existsSync(join(more, 'long.pdf'))) {
    await clear();
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.evaluate(() => { window.gaps = []; let last = performance.now(); const step = () => { const n = performance.now(); window.gaps.push(n - last); last = n; window.beat = requestAnimationFrame(step); }; step(); });
    await page.setInputFiles('#chat-file', join(more, 'long.pdf'));
    await page.waitForSelector('.doc-panel');
    const worst = await page.evaluate(() => { cancelAnimationFrame(window.beat); return Math.max(...window.gaps); });
    console.log(`${l} ${v}: the longest pause of the page while 202 pages were read: ${Math.round(worst)} ms`);
    assert(worst < 400, `the page stood still for ${Math.round(worst)} ms`);
    await shot('8-long');
    await page.evaluate(() => document.querySelector('[data-doc-by][value="pick"]').click());
    await page.fill('[data-doc-range]', '41-44, 58');
    await shot('9-pages');
    assert.equal(await off(), false);
  }
  if (l === 'en' && v === 'light') {
    // very much text, as from thousands of full pages: putting it together must not hold the page up either
    await clear();
    await page.evaluate(async () => {
      const docs = await import('/js/screens/chat/docs.js'), open = docs.reader.open, text = 'Rent is due on the first day of the month.\n'.repeat(100);
      docs.reader.open = async () => ({ pages: 4000, close() {}, page: async (n) => { if (n % 50 === 0) await new Promise((r) => setTimeout(r)); return { text, picture: false }; } });
      window.gaps = []; let last = performance.now(); const step = () => { const n = performance.now(); window.gaps.push(n - last); last = n; window.beat = setTimeout(step, 5); }; step();
      window.back = () => { docs.reader.open = open; };
    });
    await page.setInputFiles('#chat-file', PDF('table.pdf'));
    await page.waitForSelector('.doc-panel', { timeout: 60_000 });
    const worst = await page.evaluate(() => { clearTimeout(window.beat); window.back(); return Math.round(Math.max(...window.gaps)); });
    console.log(`the longest pause with 17 MB of text on 4,000 pages: ${worst} ms`);
    assert(worst < 500, `the page stood still for ${worst} ms`);
  }
  u.done();
  await u.browser.close();
}
console.log(`ok: screenshots in ${out}`);
