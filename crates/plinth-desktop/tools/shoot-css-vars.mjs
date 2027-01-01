// The spots an undefined custom property quietly emptied, shot in the real page: the composer's voice status strip
// (css/chat.css, .chat-voice-row), the Live web-search sources (css/live.css, .live-source-link and
// .live-source-title), and the Live setup stage at a short window (css/live.css, .live-stage-main and
// .live-setup-panel). Run it once against the tree you want shot and once against the tree before the fix:
//   node tools/shoot-css-vars.mjs <outDir>
//
// playwright-core comes from PLINTH_PLAYWRIGHT_FROM (a package.json next to it), as in drive.mjs. Every file is
// served from this checkout by tools/ui-in-edge.mjs, so there is no app process, no build, no user profile, no model
// and no backend: nothing here can read or write the installed Plinth. The two states are reached through the real
// code paths — the voice strip by pressing the real microphone button with the voice-pack download stubbed, the
// sources by opening the real conversation log and expanding a saved conversation whose tool result carries sources.
//
// Each shot is the affected element with its neighbours, and the computed padding and font of each spot are printed,
// so a fix that changes no pixels can be shown to change none.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '../screenshots/css-vars'));
mkdirSync(out, { recursive: true });

// The stub in tools/ui-in-edge.mjs answers a command with the *value* stored under its name, not with a call to it,
// so every fixture below is a plain value.

/** The composer's voice strip while the voice pack downloads: the real strip the real microphone button draws. */
const voiceSeed = () => {
  window.capAnswers.asr_dictation_start = {
    id: 'asr-shot', lang: 'en', prep: { state: 'downloading', done_bytes: 8400000, total_bytes: 75300000 },
  };
};

/**
 * What the Live page asks for before it draws anything: without `live_status` the page stops at its error block and
 * never reaches the log button. The shape is the demo backend's own (src/mock_audio.rs), trimmed to what the shell
 * reads; `session: null` keeps the page idle, which is the state the log button is drawn in.
 */
const LIVE_STATUS = {
  engine: {
    component: { installed: false, supported: true, state: 'not_installed', pinned_version: 'o5.5-93d02467', version: null, exe: null, dir: null, source: 'none', platform: 'windows-x64', download_bytes: 0, asset: null },
    running: false, port: 0, pid: 0, params: null, model: '',
  },
  model: { installed: false, source: 'none', dir: null, missing: ['MiniCPM-o-5_5-Q4_K_M.gguf'] },
  voices: { selected: 'default', default: 'default', repo: 'SC117/Plinth-Live-Voices', items: [{ id: 'default', builtin: true, installed: true, bytes: 0 }] },
  session: null,
  defaults: { mode: 'full_gpu', full_gpu: true, n_cpu_moe: 0, no_mmap: false, ngl: 99, threads: 8, context: 32768, max_spoken_tokens: 24, threshold_gib: 27.5, vram_free_gb: 24.0, gpu: { index: 0, name: 'NVIDIA GeForce RTX 5070 Ti', uuid: null, free_gib: 24.0 }, notes: [] },
  confirm_generation: 0, downloads: [],
  privacy: { loopback_only: true, audio_saved: false, frames_saved: false, logs_media: false },
};

/**
 * The Live page's saved conversations: one whose `web_search` result carries sources, so the real log draws the real
 * source list. `addInitScript` hands the seed a single argument, so all of it travels in that one object.
 */
const setupSeed = (S) => {
  window.capAnswers.live_status = S;
  window.capAnswers.live_agents = { folder: null, agents: [] };
};
const sourcesSeed = ({ status, list, get }) => {
  window.capAnswers.live_status = status;
  window.capAnswers.live_agents = { folder: null, agents: [] };
  window.capAnswers.live_history_list = list;
  window.capAnswers.live_history_get = get;
};

// A fixed clock, so the pair of shots differs only in what the fix changes and not in the time on the record.
const THEN = Date.UTC(2027, 0, 1, 12, 0, 0);

const liveSeedArg = () => ({
  status: LIVE_STATUS,
  list: [{ id: 'shot-conv', updated_ms: THEN, count: 2, title: 'Basalt release date' }],
  get: { entries: [
    { kind: 'user', at_ms: THEN - 30000, text: 'When does Basalt ship?' },
    { kind: 'tool', at_ms: THEN - 20000, tool: 'web_search', text: JSON.stringify({ sources: [
      { title: 'Basalt 1.0 release notes and migration guide', url: 'https://example.com/basalt/release', snippet: 'The 1.0 line moves the engine folder under the library root and keeps the old path for one more release.' },
      { title: 'Basalt download mirrors', url: 'https://example.com/basalt/mirrors', snippet: 'Regional mirrors carry the same signed manifests as the primary host.' },
    ] }) },
  ] },
});

/**
 * Screenshot `selectors` (their union, padded) so the shot is the spot with what sits around it. Scrolling first
 * keeps the clip inside the viewport, which a clip outside it would fail on.
 */
async function shot(page, selectors, file, pad = 40) {
  await page.evaluate((sels) => {
    for (const s of sels) document.querySelector(s)?.scrollIntoView({ block: 'center' });
  }, selectors);
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const clip = await page.evaluate(({ sels, pad }) => {
    // A `.chat-part` wrapper has no box of its own, and a box at the origin would widen the clip to the whole page.
    const boxes = sels.map((s) => document.querySelector(s)?.getBoundingClientRect()).filter((b) => b && b.width > 0 && b.height > 0);
    if (!boxes.length) return null;
    const left = Math.min(...boxes.map((b) => b.left)) - pad;
    const top = Math.min(...boxes.map((b) => b.top)) - pad;
    const right = Math.max(...boxes.map((b) => b.right)) + pad;
    const bottom = Math.max(...boxes.map((b) => b.bottom)) + pad;
    return {
      x: Math.max(0, Math.round(left)), y: Math.max(0, Math.round(top)),
      width: Math.round(Math.min(right, innerWidth) - Math.max(0, left)),
      height: Math.round(Math.min(bottom, innerHeight) - Math.max(0, top)),
    };
  }, { sels: selectors, pad });
  assert.ok(clip && clip.width > 0 && clip.height > 0, `nothing to shoot for ${selectors.join(', ')}`);
  await page.screenshot({ path: path.join(out, file), clip });
  return clip;
}

/**
 * Switching the theme starts colour transitions across the whole page — about ninety of them, settling in about half
 * a second — so a shot taken right after it is a mid-transition grey instead of the theme. Wait those out. The
 * strip's spinner is a keyframe animation that loops forever, so only transitions (`transitionProperty` set) block.
 */
async function settled(ui) {
  await ui.page.waitForFunction(
    () => document.getAnimations().filter((a) => a.transitionProperty !== undefined && a.playState === 'running').length === 0,
    undefined,
    { timeout: 8000 },
  );
  await ui.frame();
}

/** What the browser really computed for the source title: a fix has to be shown to move none of these by accident. */
const sourceType = (page) => page.evaluate(() => {
  const el = document.querySelector('.live-source-link') || document.querySelector('.live-source-title');
  if (!el) return null;
  const cs = getComputedStyle(el);
  return { fontSize: cs.fontSize, fontWeight: cs.fontWeight, lineHeight: cs.lineHeight, fontFamily: cs.fontFamily.split(',')[0] };
});

/**
 * What the short-window Live stage really computed: both gaps, and whether the stage still fits the window. The two
 * rules this spot covers only apply at `max-height: 500px`, so the window has to be shorter than that.
 */
const stageGaps = (page) => page.evaluate(() => {
  const gap = (sel) => {
    const el = document.querySelector(sel);
    return el ? getComputedStyle(el).rowGap : null;
  };
  const room = document.querySelector('.live-room');
  return {
    stage: gap('.live-stage-main'),
    panel: gap('.live-setup-panel'),
    mode: document.querySelector('.live-setup-panel')?.dataset.mode ?? null,
    height: Math.round(document.querySelector('.live-stage-main')?.getBoundingClientRect().height || 0),
    fits: room ? room.scrollHeight <= room.clientHeight + 1 : null,
    viewport: [innerWidth, innerHeight],
  };
});

/** The strip is drawn twice: once as soon as the phase turns to preparing, then again with the pack's real bytes. */
async function shootVoiceRow(ui, theme, problems) {
  await ui.page.click('#chat-mic', { timeout: 8000 });
  await ui.page.waitForSelector('.chat-voice-row', { timeout: 8000 });
  // 0.0 / 0.0 MB is that first paint, before the pack's bytes land, so wait past it.
  await ui.page.waitForFunction(() => {
    const text = document.querySelector('.chat-voice-row')?.textContent || '';
    return /\d+\.\d \/ \d+\.\d MB/.test(text) && !text.includes('0.0 / 0.0 MB');
  });
  const text = await ui.page.$eval('.chat-voice-row', (el) => el.textContent.trim().replace(/\s+/g, ' '));
  await ui.theme(theme);
  await settled(ui);
  const box = await ui.page.$eval('.chat-voice-row', (el) => {
    const cs = getComputedStyle(el);
    return { padding: cs.padding, height: Math.round(el.getBoundingClientRect().height) };
  });
  console.log(`voice/${theme}: "${text}" padding=${box.padding} height=${box.height}px`);
  if (!/MB/.test(text)) problems.push(`voice/${theme}: the strip did not show a download`);
  await shot(ui.page, ['.chat-voice-row', '.composer'], `chat-voice-row-${theme}.png`);
}

async function shootSources(ui, theme, problems) {
  await ui.page.click('[data-action="live-open-log"]', { timeout: 8000 });
  await ui.page.waitForSelector('.live-conv', { timeout: 8000 });
  await ui.page.click('[data-action="live-view-conv"]', { timeout: 8000 });
  await ui.page.waitForSelector('.live-source-list', { timeout: 8000 });
  await ui.theme(theme);
  await settled(ui);
  const type = await sourceType(ui.page);
  console.log(`sources/${theme}: ${JSON.stringify(type)}`);
  if (!type) problems.push(`sources/${theme}: no source title on the Live page`);
  await shot(ui.page, ['.live-conv'], `live-sources-${theme}.png`);
}

/** The setup panel is drawn whenever the engine or the model is missing, which the stub above says both are. */
async function shootSetup(ui, theme, problems) {
  await ui.page.waitForSelector('.live-stage-main', { timeout: 8000 });
  await ui.page.waitForSelector('.live-setup-panel', { timeout: 8000 });
  await ui.theme(theme);
  await settled(ui);
  const gaps = await stageGaps(ui.page);
  console.log(`setup/${theme}: ${JSON.stringify(gaps)}`);
  if (gaps.stage === 'normal' || gaps.panel === 'normal') problems.push(`setup/${theme}: a gap declaration was dropped`);
  if (!gaps.fits) problems.push(`setup/${theme}: the stage does not fit a ${gaps.viewport[1]}px window`);
  await shot(ui.page, ['.live-stage-main'], `live-setup-short-${theme}.png`);
}

const problems = [];

/**
 * One spot in one theme. The browser is closed whatever happens: `ui.done()` throws when the page reported an error,
 * and closing only after it would leave a browser running behind a failed run instead of a report. Every failure,
 * from the work or from the page check, lands in `problems`, so one broken spot cannot hide the other three.
 */
async function spot(label, open, work) {
  const ui = await open();
  try {
    await work(ui);
  } catch (e) {
    problems.push(`${label}: ${e?.message || e}`);
  } finally {
    try { ui.done(); } catch (e) { problems.push(`${label}: page check: ${e?.message || e}`); }
    await ui.browser.close();
  }
}

for (const theme of ['light', 'dark']) {
  await spot(`voice/${theme}`, () => openUi({ hash: '#/chat', seed: voiceSeed }), (ui) => shootVoiceRow(ui, theme, problems));
  await spot(`sources/${theme}`, () => openUi({ hash: '#/live', seed: sourcesSeed, seedArg: liveSeedArg() }), (ui) => shootSources(ui, theme, problems));
  // Short enough to be inside the `max-height: 500px` block the two gap rules live in.
  await spot(`setup/${theme}`, () => openUi({ hash: '#/live', viewport: { width: 1100, height: 480 }, seed: setupSeed, seedArg: LIVE_STATUS }), (ui) => shootSetup(ui, theme, problems));
}

console.log(problems.length ? `PROBLEMS:\n  ${problems.join('\n  ')}` : `shot ${out}`);
process.exitCode = problems.length ? 1 : 0;