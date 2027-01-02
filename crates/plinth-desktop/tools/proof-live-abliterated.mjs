// Live model choice proof: the real ui/ in Edge with the demo backend (no app, engine, model or network).
//   node tools/proof-live-abliterated.mjs [outDir] [browser channel, default msedge]
// Checks the small framed Original/Abliterated choice in the model settings (zh text, pressed state,
// remembered selection, unchanged labels) and writes zh dark/light screenshots.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';
import { avatarProofSeed } from './avatar-proof-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-abliterated'));
const channel = process.argv[3] || 'msedge';
mkdirSync(out, { recursive: true });

async function open(lang, theme) {
  const u = await openUi({
    channel,
    viewport: { width: 1280, height: 900 },
    hash: '#/live',
    seed: avatarProofSeed,
    seedArg: { status: 'ready', history: 'empty', fakeMic: true },
    args: ['--disable-gpu'],
  });
  await u.lang(lang);
  await u.theme(theme);
  await u.page.waitForSelector('#live-stage');
  await u.page.click('[data-action="live-open-settings"]');
  await u.page.waitForSelector('#dlg-live-settings[open]');
  await u.page.waitForSelector('[data-action="live-model-variant"]');
  await u.page.waitForTimeout(180);
  return u;
}

async function showModelRow(page) {
  await page.locator('#live-status [data-row="model"]').scrollIntoViewIfNeeded();
  await page.waitForTimeout(120);
}

async function assertCentered(page, expectedLabels, context) {
  const metrics = await page.evaluate(() => [...document.querySelectorAll('.live-model-option')].map((b) => {
    const r = b.getBoundingClientRect();
    const cs = getComputedStyle(b);
    const range = document.createRange();
    range.selectNodeContents(b);
    const text = range.getBoundingClientRect();
    const lines = [...range.getClientRects()].filter((x) => x.width > 0 && x.height > 0);
    const frameX = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight) + parseFloat(cs.borderLeftWidth) + parseFloat(cs.borderRightWidth);
    return {
      variant: b.dataset.variant,
      label: b.textContent.trim(),
      width: r.width,
      height: r.height,
      dx: Math.abs((text.left + text.right) / 2 - (r.left + r.right) / 2),
      dy: Math.abs((text.top + text.bottom) / 2 - (r.top + r.bottom) / 2),
      textWidth: text.width,
      availableTextWidth: r.width - frameX,
      lineRects: lines.length,
      textAlign: cs.textAlign,
      whiteSpace: cs.whiteSpace,
      alignItems: cs.alignItems,
      justifyContent: cs.justifyContent,
      overflowX: b.scrollWidth - b.clientWidth,
      overflowY: b.scrollHeight - b.clientHeight,
    };
  }));
  assert.deepEqual(metrics.map((x) => x.label), expectedLabels, `${context}: short labels`);
  for (const m of metrics) {
    assert.equal(m.whiteSpace, 'nowrap', `${context}: ${m.variant} never wraps`);
    assert.equal(m.textAlign, 'center', `${context}: ${m.variant} text centered`);
    assert.equal(m.alignItems, 'center', `${context}: ${m.variant} vertically centered`);
    assert.equal(m.justifyContent, 'center', `${context}: ${m.variant} horizontally centered`);
    assert.ok(m.dx <= 1.01, `${context}: ${m.variant} centered horizontally (dx ${m.dx.toFixed(2)})`);
    assert.ok(m.dy <= 1.01, `${context}: ${m.variant} centered vertically (dy ${m.dy.toFixed(2)})`);
    assert.equal(m.lineRects, 1, `${context}: ${m.variant} stays on one line`);
    assert.ok(m.textWidth <= m.availableTextWidth + 0.5, `${context}: ${m.variant} label ${m.textWidth.toFixed(1)}px fits inside ${m.availableTextWidth.toFixed(1)}px without squeezing`);
    assert.ok(m.overflowX <= 1 && m.overflowY <= 1, `${context}: ${m.variant} no overflow`);
    assert.ok(m.height >= 28 && m.height <= 40, `${context}: ${m.variant} keeps its small framed height`);
  }
  assert.ok(Math.abs(metrics[0].width - metrics[1].width) <= 1, `${context}: both framed options keep equal width`);
}

for (const [lang, theme] of [['zh-CN', 'dark'], ['zh-CN', 'light'], ['en', 'dark'], ['en', 'light']]) {
  const zh = lang === 'zh-CN';
  const labels = zh ? ['原版', 'Abliterated'] : ['Original', 'Abliterated'];
  const u = await open(lang, theme);
  const page = u.page;
  const initial = await page.evaluate(() => [...document.querySelectorAll('[data-action="live-model-variant"]')].map((b) => ({
    variant: b.dataset.variant,
    label: b.textContent.trim(),
    pressed: b.getAttribute('aria-pressed'),
    hasParagraph: !!b.querySelector('p'),
    height: Math.round(b.getBoundingClientRect().height),
  })));
  assert.deepEqual(initial.map((x) => x.label), labels);
  assert.deepEqual(initial.map((x) => x.pressed), ['true', 'false']);
  assert.ok(initial.every((x) => !x.hasParagraph), 'only short labels, no explanatory paragraph');
  assert.ok(initial.every((x) => x.height >= 28 && x.height <= 40), `small framed options: ${JSON.stringify(initial)}`);
  const group = await page.evaluate(() => {
    const g = document.querySelector('.live-model-choice');
    return {
      role: g?.getAttribute('role'),
      aria: g?.getAttribute('aria-label'),
      options: g?.querySelectorAll('.live-model-option').length,
      border: document.querySelector('.live-model-option') ? getComputedStyle(document.querySelector('.live-model-option')).borderStyle : '',
    };
  });
  assert.equal(group.role, 'group');
  assert.equal(group.options, 2);
  assert.notEqual(group.border, 'none');
  await assertCentered(page, labels, `${lang} ${theme} original`);
  await showModelRow(page);
  if (zh) await page.screenshot({ path: path.join(out, `live-model-choice-zh-${theme}.png`) });

  await page.click('[data-action="live-model-variant"][data-variant="abliterated"]');
  await page.waitForFunction(() => document.querySelector('[data-action="live-model-variant"][data-variant="abliterated"]')?.getAttribute('aria-pressed') === 'true');
  const selected = await page.evaluate(() => ({
    pressed: [...document.querySelectorAll('[data-action="live-model-variant"]')].map((b) => [b.dataset.variant, b.getAttribute('aria-pressed')]),
    mockVariant: window.__mockLive?.variant,
    originalStillThere: !!document.querySelector('#live-status'),
  }));
  assert.deepEqual(selected.pressed, [['original', 'false'], ['abliterated', 'true']]);
  assert.equal(selected.mockVariant, 'abliterated');
  assert.ok(selected.originalStillThere);
  // Switching keeps the dialog open and the tier picker present for the chosen model.
  assert.equal(await page.locator('#live-model-tier').count(), 1);
  await assertCentered(page, labels, `${lang} ${theme} abliterated`);
  await showModelRow(page);
  if (zh) await page.screenshot({ path: path.join(out, `live-model-choice-abliterated-zh-${theme}.png`) });

  // A narrow panel keeps both labels centered on one line without squeezing or overflow.
  await page.setViewportSize({ width: 320, height: 700 });
  await page.waitForTimeout(160);
  await assertCentered(page, labels, `${lang} ${theme} narrow abliterated`);
  // Back to the default model: the choice is explicit and does not remove either state.
  await page.click('[data-action="live-model-variant"][data-variant="original"]');
  await page.waitForFunction(() => document.querySelector('[data-action="live-model-variant"][data-variant="original"]')?.getAttribute('aria-pressed') === 'true');
  assert.equal(await page.evaluate(() => window.__mockLive?.variant), 'original');
  await assertCentered(page, labels, `${lang} ${theme} narrow original`);
  u.done();
  await u.browser.close();
  console.log(`ok ${lang} ${theme}: ${out}`);
}
console.log('live model choice proof ok');
