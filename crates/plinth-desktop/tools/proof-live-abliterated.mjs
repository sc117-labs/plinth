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

for (const theme of ['dark', 'light']) {
  const u = await open('zh-CN', theme);
  const page = u.page;
  const initial = await page.evaluate(() => [...document.querySelectorAll('[data-action="live-model-variant"]')].map((b) => ({
    variant: b.dataset.variant,
    label: b.textContent.trim(),
    pressed: b.getAttribute('aria-pressed'),
    hasParagraph: !!b.querySelector('p'),
    height: Math.round(b.getBoundingClientRect().height),
  })));
  assert.deepEqual(initial.map((x) => x.label), ['原版', 'Abliterated']);
  assert.deepEqual(initial.map((x) => x.pressed), ['true', 'false']);
  assert.ok(initial.every((x) => !x.hasParagraph), 'only short labels, no explanatory paragraph');
  assert.ok(initial.every((x) => x.height >= 28 && x.height <= 40), `small framed options: ${JSON.stringify(initial)}`);
  const group = await page.evaluate(() => {
    const g = document.querySelector('.live-model-choice');
    const style = g ? getComputedStyle(g) : null;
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
  await showModelRow(page);
  await page.screenshot({ path: path.join(out, `live-model-choice-zh-${theme}.png`) });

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
  await showModelRow(page);
  await page.screenshot({ path: path.join(out, `live-model-choice-abliterated-zh-${theme}.png`) });

  // Back to the default model: the choice is explicit and does not remove either state.
  await page.click('[data-action="live-model-variant"][data-variant="original"]');
  await page.waitForFunction(() => document.querySelector('[data-action="live-model-variant"][data-variant="original"]')?.getAttribute('aria-pressed') === 'true');
  assert.equal(await page.evaluate(() => window.__mockLive?.variant), 'original');
  u.done();
  await u.browser.close();
  console.log(`ok ${theme}: ${out}`);
}
console.log('live model choice proof ok');
