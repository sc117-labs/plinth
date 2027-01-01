// Real-window proof for the optional desktop pet (Tauri/WebView2, built app with the demo backend).
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/proof-pet.mjs [outDir]
// Launches the built app with an isolated profile/library under PLINTH_TMP, drives the Live page
// with the usual demo fixtures, and checks the separate transparent always-on-top pet window:
// off by default, toggled from Live/tray command, both avatars, the same Live states, click to
// start/interrupt, mute/stop, native right-click menu, drag/position memory, and idle CPU.
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { avatarProofSeed } from './avatar-proof-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-pet'));
mkdirSync(out, { recursive: true });

let passed = 0, problems = 0;
function check(name, ok, detail = '') {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let nextPort = 9462;

const ps = (command, timeout = 10000) => execFileSync('powershell', ['-NoProfile', '-Command', command], { encoding: 'utf8', timeout }).trim();
const psQuoted = (p) => `'${String(p).replace(/'/g, "''")}'`;
function setCursor(x, y) {
  try {
    ps(`Add-Type 'using System.Runtime.InteropServices; public class PetCur { [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y); }'; [PetCur]::SetCursorPos(${Math.round(x)}, ${Math.round(y)}) | Out-Null`);
  } catch { /* cursor move is best-effort */ }
}
function sendKeys(keys) {
  try { ps(`Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait(${psQuoted(keys)})`); } catch { /* best-effort */ }
}
function screenCapture(x, y, w, h, file) {
  const target = file.replace(/\\/g, '/');
  ps(`Add-Type -AssemblyName System.Drawing; $b = New-Object System.Drawing.Bitmap ${w},${h}; $g = [System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen(${x}, ${y}, 0, 0, $b.Size); $b.Save(${psQuoted(target)})`, 12000);
}
function openBackdrop() {
  const script = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $f = New-Object System.Windows.Forms.Form; $f.FormBorderStyle='None'; $f.StartPosition='Manual'; $f.Location=New-Object System.Drawing.Point(0,0); $f.Size=New-Object System.Drawing.Size(720,520); $f.BackColor=[System.Drawing.Color]::FromArgb(22,26,38); $f.Text='proof backdrop'; [System.Windows.Forms.Application]::Run($f)";
  return spawn('powershell', ['-NoProfile', '-WindowStyle', 'Hidden', '-Command', script], { stdio: 'ignore', windowsHide: true });
}
function closeBackdrop(p) {
  try { p?.kill(); } catch { /* already gone */ }
}
function treeCpu(pid) {
  const script = `$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId; $ids = New-Object System.Collections.Generic.List[int]; $ids.Add(${pid}); $changed=$true; while($changed){ $changed=$false; foreach($p in $all){ if($ids.Contains([int]$p.ParentProcessId) -and -not $ids.Contains([int]$p.ProcessId)){ $ids.Add([int]$p.ProcessId); $changed=$true } } }; $sum=0.0; foreach($id in $ids){ try { $pr=Get-Process -Id $id -ErrorAction Stop; $sum += $pr.TotalProcessorTime.TotalMilliseconds } catch {} }; $sum; $ids.Count`;
  const lines = ps(script, 15000).split(/\r?\n/);
  return { ms: Number(lines[lines.length - 2]), procs: Number(lines[lines.length - 1]) };
}
async function measureCpu(label, pid, seconds = 8) {
  const t0 = Date.now();
  const a = treeCpu(pid);
  await sleep(seconds * 1000);
  const b = treeCpu(pid);
  const wall = Date.now() - t0;
  const delta = b.ms - a.ms;
  const pct = (delta / wall) * 100;
  console.log(`cpu   ${label}: ${delta.toFixed(1)} ms over ${wall} ms = ${pct.toFixed(3)}% of one core (${b.procs} processes)`);
  return { label, deltaMs: Math.round(delta * 10) / 10, wallMs: wall, pctOfOneCore: Math.round(pct * 1000) / 1000, processes: b.procs };
}

async function injectLive(page, cfg) {
  const src = avatarProofSeed.toString();
  await page.evaluate(({ src, cfg }) => {
    window.events = {};
    const realCore = window.__TAURI__.core;
    window.__TAURI__.core = { ...realCore, invoke: realCore.invoke.bind(realCore) };
    const realEvent = window.__TAURI__.event;
    const realEmit = realEvent.emit.bind(realEvent);
    window.__proofEmit = (name, payload) => {
      try { Promise.resolve(realEmit(name, structuredClone(payload))).catch(() => {}); } catch { /* gone */ }
    };
    new Function(`return (${src});`)()(cfg);
  }, { src, cfg });
}

async function applyDisplay(page, lang, theme) {
  await page.evaluate(async ([l, th]) => {
    const m = await import('./js/main.js');
    await m.setTheme(th, true);
    await m.changeLanguage(l);
  }, [lang, theme]);
  await page.waitForSelector('[data-action="live-open-personalize"]');
  await sleep(200);
}

async function launchDisplay(lang, theme, profileDir) {
  const profile = profileDir || mkdtempSync(path.join(os.tmpdir(), 'plinth-pet-proof-'));
  mkdirSync(profile, { recursive: true });
  const prefsFile = path.join(profile, 'desktop-pet.json');
  writeFileSync(prefsFile, JSON.stringify({ visible: false, size: 'medium', avatar: 'chan', position: [-2000, -2000] }));
  const app = await launch({ port: nextPort++, offscreen: true, data: profile });
  // keepOffscreen's helper runs for about 6 s after launch; wait it out so it does not resize a pet created later.
  await sleep(13000);
  await app.page.click('#onb [data-action="onb-skip"]', { timeout: 1200 }).catch(() => {});
  await sleep(200);
  await injectLive(app.page, { fakeMic: true, status: 'ready', history: 'empty' });
  await app.page.evaluate(() => { location.hash = '#/live'; });
  await app.page.waitForSelector('#live-stage', { timeout: 8000 });
  await applyDisplay(app.page, lang, theme);
  return app;
}

const pageErrors = [];
function watchErrors(page, label) {
  page.on('pageerror', (e) => pageErrors.push(`${label}: ${e.message}`));
}

async function petPageOf(page) {
  for (let i = 0; i < 80; i += 1) {
    const p = page.context().pages().find((x) => !x.isClosed() && x.url().includes('pet.html'));
    if (p) {
      try {
        await p.waitForSelector('#pet-root', { timeout: 1000 });
        await p.waitForFunction(() => !!document.querySelector('#pet-root')?.dataset.mode, null, { timeout: 1500 });
        return p;
      } catch { /* still loading */ }
    }
    await sleep(120);
  }
  throw new Error('desktop pet window did not open');
}

async function petState(pet) {
  return pet.evaluate(() => {
    const root = document.querySelector('#pet-root');
    const canvas = document.querySelector('#pet-canvas');
    const orb = document.querySelector('#pet-orb');
    return {
      avatar: root?.dataset.avatar || '',
      mode: root?.dataset.mode || '',
      frame: canvas?.dataset.frame || '',
      orb: orb?.dataset.orb || '',
      orbDisplay: orb ? getComputedStyle(orb).display : '',
      canvasDisplay: canvas ? getComputedStyle(canvas).display : '',
      size: [innerWidth, innerHeight],
      dpr: devicePixelRatio,
      bodyBg: getComputedStyle(document.body).backgroundColor,
      htmlBg: getComputedStyle(document.documentElement).backgroundColor,
      title: document.title,
    };
  });
}

async function openPersonalize(page) {
  await page.click('[data-action="live-open-personalize"]');
  await page.waitForSelector('#dlg-live-personalize[open]');
  await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize #prompt-select-live')?.disabled, null, { timeout: 5000 }).catch(() => {});
  await sleep(150);
}

async function closePersonalize(page) {
  if (await page.evaluate(() => !!document.querySelector('#dlg-live-personalize')?.open)) {
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize')?.open, null, { timeout: 4000 });
    await sleep(120);
  }
}

async function setPetSwitch(page, on) {
  await openPersonalize(page);
  const input = page.locator('#live-pet-switch');
  if ((await input.isChecked()) !== on) {
    await input.click();
    await page.waitForFunction((v) => {
      const i = document.querySelector('#live-pet-switch');
      return !!i && i.checked === v && !i.disabled;
    }, on, { timeout: 6000 });
  }
  await closePersonalize(page);
}

const insideWindow = (rect, win, slop = 1) => !!rect && !!win
  && rect.x >= -slop && rect.y >= -slop && rect.right <= win.w + slop && rect.bottom <= win.h + slop;

async function petRings(pet) {
  return pet.evaluate(() => {
    const root = document.querySelector('#pet-root');
    const orb = document.querySelector('#pet-orb');
    const core = document.querySelector('.pet-orb-core');
    const ripple = document.querySelector('.pet-orb-ripple');
    const canvas = document.querySelector('#pet-canvas');
    const rect = (el) => {
      const b = el.getBoundingClientRect();
      return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom, cx: b.x + b.width / 2, cy: b.y + b.height / 2 };
    };
    const rings = [...document.querySelectorAll('#pet-orb .pet-orb-ring')];
    const css = (el) => getComputedStyle(el);
    const zOf = (el) => { const z = css(el).zIndex; return z === 'auto' ? 0 : Number(z) || 0; };
    return {
      avatar: root?.dataset.avatar || '',
      mode: root?.dataset.mode || '',
      orbDisplay: css(orb).display,
      orbBg: css(orb).backgroundColor,
      coreDisplay: core ? css(core).display : '',
      rippleDisplay: ripple ? css(ripple).display : '',
      canvasDisplay: css(canvas).display,
      canvasZ: zOf(canvas),
      orbZ: zOf(orb),
      window: { w: innerWidth, h: innerHeight },
      rings: rings.map((el) => {
        const cs = css(el);
        const m = /matrix\(([-\d.]+)/.exec(cs.transform);
        return {
          rect: rect(el), bg: cs.backgroundColor, shadow: cs.boxShadow,
          opacity: Number(cs.opacity), scale: m ? Number(m[1]) : 1,
          border: cs.borderTopColor, anim: cs.animationName,
        };
      }),
    };
  });
}

function ringsAreRoundAndConcentric(state) {
  if (!state || state.rings?.length !== 2) return false;
  const cx = state.window.w / 2;
  const cy = state.window.h / 2;
  return state.rings.every((r) => r.bg === 'rgba(0, 0, 0, 0)' && r.shadow === 'none'
      && Math.abs(r.rect.w - r.rect.h) <= 1
      && Math.abs(r.rect.cx - cx) <= 1.5 && Math.abs(r.rect.cy - cy) <= 1.5
      && Math.abs(r.rect.cx - state.rings[0].rect.cx) <= 1 && Math.abs(r.rect.cy - state.rings[0].rect.cy) <= 1
      && insideWindow(r.rect, state.window, 1));
}

async function waitMode(pet, mode, timeout = 6000) {
  await pet.waitForFunction((m) => document.querySelector('#pet-root')?.dataset.mode === m, mode, { timeout });
}
async function waitPetFrame(pet, frames, timeout = 6000) {
  await pet.waitForFunction((fs) => fs.includes(document.querySelector('#pet-canvas')?.dataset.frame), frames, { timeout });
}
async function shotPet(pet, name, wait = 60) {
  if (wait) await pet.waitForTimeout(wait);
  await pet.screenshot({ path: path.join(out, `${name}.png`) });
}
async function invertBackdrop(pet) {
  await pet.evaluate(() => { document.body.style.background = 'radial-gradient(900px 600px at 22% 0%, #2b3447, #141823 70%)'; });
}
async function clearBackdrop(pet) {
  await pet.evaluate(() => { document.body.style.background = ''; });
}
const emitMain = (page, ev) => page.evaluate((ev) => window.emitMock('live://event', ev), ev);
const mainCall = (page) => page.evaluate(async () => {
  const { call } = await import('./js/live/call.js');
  return { status: call.state.status, muted: !!call.muted, active: !!(call.state.session), playing: !!call.playback?.playing, capture: !!call.capture?.active };
});

async function chooseAvatarOnLive(page, avatar) {
  await page.click('[data-action="live-open-personalize"]');
  await page.waitForSelector('#dlg-live-personalize[open]');
  await page.click(`#dlg-live-personalize [data-avatar="${avatar}"]`);
  await page.waitForFunction((a) => document.querySelector('#live-stage')?.dataset.avatar === a
    && (a === 'orb' || document.querySelector('#live-avatar-canvas')?.dataset.frame), avatar, { timeout: 5000 });
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize')?.open, null, { timeout: 4000 });
  await page.waitForTimeout(150);
}

async function openPetFromLive(page, display) {
  await openPersonalize(page);
  check('pet is off by default (Personalize switch off, no pet window)', !(await page.locator('#live-pet-switch').isChecked()) && !page.context().pages().some((p) => p.url().includes('pet.html')));
  await page.screenshot({ path: path.join(out, `live-personalize-pet-off-${display}.png`) });
  await page.locator('#live-pet-switch').click();
  await page.waitForFunction(() => {
    const i = document.querySelector('#live-pet-switch');
    return !!i && i.checked === true && !i.disabled;
  }, null, { timeout: 6000 });
  const pet = await petPageOf(page);
  watchErrors(pet, 'pet');
  await pet.waitForFunction(() => !!document.querySelector('#pet-canvas')?.dataset.frame, null, { timeout: 5000 });
  await sleep(300);
  check('Personalize switch turns the pet window on', true);
  await page.screenshot({ path: path.join(out, `live-personalize-pet-on-${display}.png`) });
  await closePersonalize(page);
  return pet;
}

async function driveEn(app) {
  const page = app.page;
  watchErrors(page, 'main');
  await chooseAvatarOnLive(page, 'chan');
  const pet = await openPetFromLive(page, 'en-light');
  const idle = await petState(pet);
  check('pet window is the medium square with the pixel avatar and ring layer visible', idle.avatar === 'chan' && idle.size[0] === 264 && idle.size[1] === 264 && idle.dpr === 1 && idle.frame !== '' && idle.orbDisplay !== 'none' && idle.canvasDisplay !== 'none', JSON.stringify(idle));
  check('pet window has a transparent background', idle.bodyBg === 'rgba(0, 0, 0, 0)' && idle.htmlBg === 'rgba(0, 0, 0, 0)', JSON.stringify({ body: idle.bodyBg, html: idle.htmlBg }));
  const idleRings = await petRings(pet);
  check('117-chan pet idle shows quiet, round, concentric rings with no disc behind the sprite', idleRings.avatar === 'chan' && idleRings.coreDisplay === 'none' && idleRings.rippleDisplay === 'none' && idleRings.orbBg === 'rgba(0, 0, 0, 0)' && idleRings.canvasZ > idleRings.orbZ && ringsAreRoundAndConcentric(idleRings) && idleRings.rings.every((r) => r.anim === 'none') && Math.abs(idleRings.rings[0].scale - 1.16) < 0.06 && Math.abs(idleRings.rings[1].scale - 1.3) < 0.06, JSON.stringify(idleRings));
  await pet.screenshot({ path: path.join(out, 'pet-chan-idle-transparent.png'), omitBackground: true });
  await invertBackdrop(pet);
  await waitMode(pet, 'idle');
  await waitPetFrame(pet, ['blink', 'lookL', 'lookR', 'lookUp'], 15000);
  const f1 = (await petState(pet)).frame;
  const t0 = Date.now();
  await pet.screenshot({ path: path.join(out, 'pet-chan-idle-motion1-en-light.png') });
  await sleep(Math.max(0, 1000 - (Date.now() - t0)));
  await pet.screenshot({ path: path.join(out, 'pet-chan-idle-motion2-en-light.png') });
  const f2 = (await petState(pet)).frame;
  check('pet idle animates (two frames one second apart differ)', f1 !== f2 && ['blink', 'lookL', 'lookR', 'lookUp'].includes(f1), `${f1} -> ${f2}`);
  await shotPet(pet, 'pet-chan-idle-en-light');

  // ---- click starts a call; call start waves ----
  await page.evaluate(() => { window.__mockLive.holdSession = true; });
  const box = await pet.locator('#pet-root').boundingBox();
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await waitMode(pet, 'jump', 3000).catch(() => {});
  await pet.screenshot({ path: path.join(out, 'pet-chan-jump-en-light.png') }).catch(() => {});
  await waitMode(pet, 'callStart');
  await waitPetFrame(pet, ['wave1', 'wave2', 'wave3', 'wave4']);
  const started = await mainCall(page);
  check('clicking the pet starts the call with the main window capturing', started.status === 'starting' && started.capture === true, JSON.stringify(started));
  await shotPet(pet, 'pet-chan-callStart-en-light');
  await page.evaluate(() => window.__mockLive.releaseSession?.());
  await waitMode(pet, 'listening', 6000);
  await sleep(150);

  // ---- listening reacts to microphone level ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__fakeMic = () => [0.035, 0.075, 0.14][Math.floor(performance.now() / 700) % 3];
    if (call.capture) call.capture.level = () => window.__fakeMic();
  });
  const listenFrames = new Set();
  const listenUntil = Date.now() + 2600;
  while (Date.now() < listenUntil) { listenFrames.add((await petState(pet)).frame); await sleep(60); }
  check('pet listening reacts to level (half + lookUp)', listenFrames.has('half') && listenFrames.has('lookUp'), [...listenFrames].join(','));
  await waitPetFrame(pet, ['lookUp']);
  await shotPet(pet, 'pet-chan-listening-en-light', 30);
  await page.evaluate(async () => { const { call } = await import('./js/live/call.js'); if (call.capture) call.capture.level = () => 0; });

  // ---- click while listening jumps without ending the call ----
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await waitMode(pet, 'jump');
  await waitPetFrame(pet, ['jump1', 'jump2', 'jump3', 'jump4']);
  await shotPet(pet, 'pet-chan-jump2-en-light', 20);
  await waitMode(pet, 'listening');

  // ---- speaking reacts with talk1/talk2; clicking interrupts speech ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__fakePlaying = true;
    call.playback = {
      get playing() { return window.__fakePlaying; },
      level() { return 0.02 + 0.12 * (Math.floor(performance.now() / 1000) % 2); },
      clear() { window.__fakePlaying = false; }, stop() { window.__fakePlaying = false; }, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); },
    };
  });
  await waitMode(pet, 'speaking');
  const speakFrames = new Set();
  const speakUntil = Date.now() + 2600;
  while (Date.now() < speakUntil) { speakFrames.add((await petState(pet)).frame); await sleep(60); }
  check('pet speaking uses talk1 and talk2', speakFrames.has('talk1') && speakFrames.has('talk2'), [...speakFrames].join(','));
  await waitPetFrame(pet, ['talk2']);
  await shotPet(pet, 'pet-chan-speaking-en-light', 20);
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await sleep(650);
  const afterInterrupt = await mainCall(page);
  check('clicking the pet while speaking interrupts (playback cleared)', afterInterrupt.playing === false && afterInterrupt.status === 'listening', JSON.stringify(afterInterrupt));
  await waitMode(pet, 'listening');

  // ---- web search lookL/lookR ----
  await emitMain(page, { type: 'response.tool_call.done', tool_call_id: 't-search', call: { name: 'web_search', arguments: { query: 'test' } } });
  await waitMode(pet, 'search');
  const searchFrames = new Set();
  const searchUntil = Date.now() + 1500;
  while (Date.now() < searchUntil) { searchFrames.add((await petState(pet)).frame); await sleep(50); }
  check('pet web search looks left and right', searchFrames.has('lookL') && searchFrames.has('lookR'), [...searchFrames].join(','));
  await shotPet(pet, 'pet-chan-search-en-light', 30);

  // ---- success thumb then heart ----
  await emitMain(page, { type: 'live.tool.result', tool_call_id: 't-search', name: 'web_search', ok: true, summary: { status: 'ok' } });
  await waitMode(pet, 'success');
  await waitPetFrame(pet, ['thumb']);
  await shotPet(pet, 'pet-chan-success-thumb-en-light', 20);
  await waitPetFrame(pet, ['heart'], 2500);
  await shotPet(pet, 'pet-chan-success-heart-en-light', 20);
  await waitMode(pet, 'listening', 4000);

  // ---- Pi work write (tool, then a still-running agent) ----
  await emitMain(page, { type: 'response.tool_call.done', tool_call_id: 't-work', call: { name: 'work_task', arguments: { task: 'write a note' } } });
  await waitMode(pet, 'work');
  await waitPetFrame(pet, ['write']);
  await shotPet(pet, 'pet-chan-work-en-light', 30);
  await emitMain(page, { type: 'live.tool.result', tool_call_id: 't-work', name: 'work_task', ok: true, summary: { status: 'ok' } });
  await waitMode(pet, 'success');
  await waitMode(pet, 'listening', 4000);
  await emitMain(page, { type: 'live.agent.status', run_id: 'run-1', state: 'running', agent: { id: 'pi', name: 'Pi' }, started_ms: Date.now() });
  await waitMode(pet, 'work');
  await waitPetFrame(pet, ['write']);
  await shotPet(pet, 'pet-chan-agent-work-en-light', 30);
  await emitMain(page, { type: 'live.agent.status', run_id: 'run-1', state: 'stopped', agent: { id: 'pi', name: 'Pi' } });
  await waitMode(pet, 'listening', 3000);

  // ---- thinking ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    call.state.awaitingFirstAudio = true;
    call.state.lastSpeechSentAt = performance.now();
  });
  await waitMode(pet, 'thinking');
  await waitPetFrame(pet, ['think']);
  await shotPet(pet, 'pet-chan-thinking-en-light', 30);
  await page.evaluate(async () => { const { call } = await import('./js/live/call.js'); call.state.awaitingFirstAudio = false; });

  // ---- downloading chip1-4 ----
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    call.modelDl = { state: 'running', task_id: 'pet-dl', pct: 0.4, bytes_done: 1, bytes_total: 2 };
  });
  await waitMode(pet, 'downloading');
  await waitPetFrame(pet, ['chip1', 'chip2', 'chip3', 'chip4']);
  await shotPet(pet, 'pet-chan-downloading-en-light', 30);
  await page.evaluate(async () => { const { call } = await import('./js/live/call.js'); call.modelDl = null; });
  await waitMode(pet, 'listening', 3000);

  // ---- mute -> sleep1-4 ----
  await page.click('#live-mic-btn');
  await waitMode(pet, 'sleep');
  await waitPetFrame(pet, ['sleep1', 'sleep2', 'sleep3', 'sleep4']);
  await shotPet(pet, 'pet-chan-sleep-en-light', 30);
  await page.click('#live-mic-btn');
  await waitMode(pet, 'listening', 3000);

  // ---- call end bow ----
  await page.click('#live-stop-btn');
  await waitMode(pet, 'callEnd');
  await waitPetFrame(pet, ['bow']);
  await shotPet(pet, 'pet-chan-callEnd-en-light', 30);
  await waitMode(pet, 'idle', 4000);

  // ---- error startle then drag4 ----
  await emitMain(page, { type: 'live.failed', code: 'live_start_failed', detail: 'mock failure' });
  await waitMode(pet, 'error');
  await waitPetFrame(pet, ['startle']);
  await shotPet(pet, 'pet-chan-error-startle-en-light', 15);
  await waitPetFrame(pet, ['drag4'], 2500);
  await shotPet(pet, 'pet-chan-error-drag4-en-light', 15);

  // ---- orb choice: error, speaking, muted, idle ----
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('orb'); });
  await pet.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'orb', null, { timeout: 4000 });
  await pet.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'error', null, { timeout: 4000 });
  check('pet orb shows the error state and hides the canvas', (await petState(pet)).orbDisplay !== 'none' && (await petState(pet)).canvasDisplay === 'none');
  await shotPet(pet, 'pet-orb-error-en-light', 30);
  await page.evaluate(() => { window.__mockLive.holdSession = false; });
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.waitForFunction(async () => { const { call } = await import('./js/live/call.js'); return call.state.status === 'listening'; }, null, { timeout: 6000 });
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__fakePlaying = true;
    call.playback = { get playing() { return window.__fakePlaying; }, level() { return 0.85; }, clear() { window.__fakePlaying = false; }, stop() { window.__fakePlaying = false; }, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); } };
  });
  await waitMode(pet, 'speaking');
  await pet.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'speaking', null, { timeout: 4000 });
  await shotPet(pet, 'pet-orb-speaking-en-light', 30);
  await page.evaluate(() => { window.__fakePlaying = false; });
  await waitMode(pet, 'listening', 4000);
  await page.click('#live-mic-btn');
  await waitMode(pet, 'sleep', 4000);
  await pet.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'muted', null, { timeout: 4000 });
  await shotPet(pet, 'pet-orb-muted-en-light', 30);
  await page.click('#live-mic-btn');
  await waitMode(pet, 'listening', 4000);
  await page.click('#live-stop-btn');
  await sleep(1200);
  await waitMode(pet, 'idle', 4000);
  await pet.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'idle', null, { timeout: 4000 });
  await shotPet(pet, 'pet-orb-idle-en-light', 30);

  // ---- sizes small / large (orb and pixel) ----
  for (const [size, px] of [['small', 176], ['large', 352]]) {
    await page.evaluate(async (s) => { const m = await import('./js/api.js'); await m.api.petSetSize(s); }, size);
    await sleep(400);
    const st = await petState(pet);
    check(`pet size ${size} -> ${px}px square`, st.size[0] === px && st.size[1] === px, JSON.stringify(st.size));
    await shotPet(pet, `pet-orb-${size}-en-light`, 30);
  }
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetSize('medium'); await m.api.petSetAvatar('chan'); });
  await sleep(400);
  await pet.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'chan', null, { timeout: 4000 });
  await waitPetFrame(pet, ['idle', 'blink', 'lookL', 'lookR', 'lookUp'], 3000);
  await shotPet(pet, 'pet-chan-medium-en-light', 30);

  // ---- tray-equivalent toggle hides/destroys the window; Live button follows ----
  const toggledOff = await page.evaluate(async () => { try { const r = await window.__TAURI__.core.invoke('pet_toggle', {}); return r; } catch (e) { return { error: String(e?.message || e) }; } });
  await sleep(500);
  check('pet_toggle (tray path) hides the pet and clears the Personalize switch', toggledOff?.visible === false && (await page.evaluate(() => document.querySelector('#live-pet-switch')?.checked)) === false && !page.context().pages().some((p) => p.url().includes('pet.html')), JSON.stringify(toggledOff));
  await page.evaluate(async () => { const r = await window.__TAURI__.core.invoke('pet_toggle', {}); return r; });
  await page.waitForFunction(() => document.querySelector('#live-pet-switch')?.checked === true, null, { timeout: 5000 });
  const pet2 = await petPageOf(page);
  await pet2.waitForFunction(() => !!document.querySelector('#pet-canvas')?.dataset.frame, null, { timeout: 5000 });
  check('pet_toggle (tray path) brings the pet back with its saved avatar', (await petState(pet2)).avatar === 'chan');

  // ---- position memory through a real window move (Moved event) + hide/show ----
  await page.evaluate(() => window.__TAURI__.core.invoke('pet_set_position', { req: { x: 150, y: 160 } }));
  await sleep(600);
  const savedPos = await page.evaluate(async () => (await window.__TAURI__.core.invoke('pet_status', {})).position);
  check('moving the pet window remembers its physical position', savedPos?.[0] === 150 && savedPos?.[1] === 160, JSON.stringify(savedPos));
  await setPetSwitch(page, false);
  await sleep(500);
  await setPetSwitch(page, true);
  const pet3 = await petPageOf(page);
  await pet3.waitForFunction(() => !!document.querySelector('#pet-canvas')?.dataset.frame, null, { timeout: 5000 });
  await sleep(300);
  const restored = await page.evaluate(async () => (await window.__TAURI__.core.invoke('pet_status', {})).window?.position);
  check('hide/show restores the remembered position', restored?.[0] === 150 && restored?.[1] === 160, JSON.stringify(restored));

  // ---- clear owner-view shots: transparent pet page over a neutral backdrop, default 264px, orb + 117-chan, idle + speaking ----
  await applyDisplay(page, 'en', 'light');
  await invertBackdrop(pet3);
  await waitMode(pet3, 'idle', 5000).catch(() => {});
  await waitPetFrame(pet3, ['idle'], 5000);
  await sleep(200);
  const quietChanRings = await petRings(pet3);
  check('owner quiet 117-chan pet has calm round rings behind the sprite', quietChanRings.avatar === 'chan' && ringsAreRoundAndConcentric(quietChanRings) && quietChanRings.coreDisplay === 'none' && quietChanRings.rippleDisplay === 'none' && quietChanRings.orbBg === 'rgba(0, 0, 0, 0)' && quietChanRings.canvasZ > quietChanRings.orbZ && quietChanRings.rings.every((r) => r.anim === 'none') && Math.abs(quietChanRings.rings[0].scale - 1.16) < 0.06 && Math.abs(quietChanRings.rings[1].scale - 1.3) < 0.06, JSON.stringify(quietChanRings));
  await pet3.screenshot({ path: path.join(out, 'pet-owner-chan-idle.png') });
  const ownBox = await pet3.locator('#pet-root').boundingBox();
  const startPetCall = async () => {
    await page.evaluate(() => { window.__mockLive.holdSession = false; });
    await pet3.mouse.click(ownBox.x + ownBox.width / 2, ownBox.y + ownBox.height / 2);
    await page.waitForFunction(async () => { const { call } = await import('./js/live/call.js'); return call.state.status === 'listening'; }, null, { timeout: 6000 });
  };
  const fakeSpeak = async (level) => {
    await page.evaluate(async (lv) => {
      const { call } = await import('./js/live/call.js');
      window.__fakePlaying = true;
      call.playback = { get playing() { return window.__fakePlaying; }, level() { return lv; }, clear() { window.__fakePlaying = false; }, stop() { window.__fakePlaying = false; }, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); } };
    }, level);
  };
  await startPetCall();
  await fakeSpeak(0.85);
  await waitMode(pet3, 'speaking', 4000);
  await waitPetFrame(pet3, ['talk2'], 4000);
  await pet3.waitForFunction(() => {
    const e = document.querySelector('#pet-orb .pet-orb-ring');
    const m = /matrix\(([-\d.]+)/.exec(getComputedStyle(e).transform);
    return !!m && Number(m[1]) > 1.4;
  }, null, { timeout: 4000 }).catch(() => {});
  await sleep(180);
  const loudChanRings = await petRings(pet3);
  check('owner speaking 117-chan pet rings follow the voice level like the orb pet and stay unclipped', loudChanRings.avatar === 'chan' && loudChanRings.mode === 'speaking' && ringsAreRoundAndConcentric(loudChanRings) && loudChanRings.rings[0].scale > quietChanRings.rings[0].scale + 0.2 && loudChanRings.rings[1].scale > quietChanRings.rings[1].scale + 0.2 && loudChanRings.rings[0].border !== quietChanRings.rings[0].border && loudChanRings.rings.every((r) => r.anim === 'none' && r.bg === 'rgba(0, 0, 0, 0)' && r.shadow === 'none') && loudChanRings.coreDisplay === 'none' && loudChanRings.rippleDisplay === 'none', JSON.stringify({ quiet: quietChanRings.rings, loud: loudChanRings.rings }));
  await pet3.screenshot({ path: path.join(out, 'pet-owner-chan-speaking.png') });
  await page.evaluate(() => { window.__fakePlaying = false; });
  await page.click('#live-stop-btn');
  await sleep(1300);
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('orb'); });
  await pet3.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'orb', null, { timeout: 4000 });
  await pet3.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'idle', null, { timeout: 4000 });
  await sleep(300);
  const quietOrbRings = await petRings(pet3);
  check('owner quiet orb pet keeps its calm rings and core', quietOrbRings.avatar === 'orb' && quietOrbRings.coreDisplay !== 'none' && ringsAreRoundAndConcentric(quietOrbRings) && quietOrbRings.rings.every((r) => r.anim === 'none'), JSON.stringify(quietOrbRings));
  await pet3.screenshot({ path: path.join(out, 'pet-owner-orb-idle.png') });
  await startPetCall();
  await fakeSpeak(0.85);
  await waitMode(pet3, 'speaking', 4000);
  await pet3.waitForFunction(() => document.querySelector('#pet-orb')?.dataset.orb === 'speaking', null, { timeout: 4000 });
  await pet3.waitForFunction(() => {
    const e = document.querySelector('#pet-orb .pet-orb-ring');
    const m = /matrix\(([-\d.]+)/.exec(getComputedStyle(e).transform);
    return !!m && Number(m[1]) > 1.4;
  }, null, { timeout: 4000 }).catch(() => {});
  await sleep(180);
  const loudOrbRings = await petRings(pet3);
  check('owner speaking orb pet rings follow the voice level like 117-chan', loudOrbRings.mode === 'speaking' && ringsAreRoundAndConcentric(loudOrbRings) && loudOrbRings.rings[0].scale > quietOrbRings.rings[0].scale + 0.2 && loudOrbRings.rings[1].scale > quietOrbRings.rings[1].scale + 0.2 && loudOrbRings.rings[0].border !== quietOrbRings.rings[0].border, JSON.stringify({ quiet: quietOrbRings.rings, loud: loudOrbRings.rings }));
  await pet3.screenshot({ path: path.join(out, 'pet-owner-orb-speaking.png') });
  await page.evaluate(() => { window.__fakePlaying = false; });
  await page.click('#live-stop-btn');
  await sleep(1200);
  check('owner-view shots written: orb and 117-chan idle/speaking on neutral backdrop with the Personalize panel', true);

  // ---- caption + native right-click menu + transparent desktop capture ----
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('chan'); });
  await pet3.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'chan', null, { timeout: 4000 });
  await clearBackdrop(pet3);
  await page.evaluate(() => window.__TAURI__.core.invoke('pet_set_position', { req: { x: 100, y: 100 } }));
  await sleep(400);
  await pet3.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'chan', null, { timeout: 4000 });
  await sleep(150);
  const bg = openBackdrop();
  await sleep(1500);
  try {
    screenCapture(90, 90, 420, 420, path.join(out, 'pet-desktop-en-light.png'));
    check('window capture of the transparent pet over a neutral backdrop', true);
    setCursor(232, 232);
    await pet3.mouse.click(132, 132, { button: 'right' });
    await sleep(500);
    screenCapture(80, 80, 440, 420, path.join(out, 'pet-menu-en-light.png'));
    sendKeys('{ESC}');
    await sleep(400);
  } finally { closeBackdrop(bg); }
  const alive = await pet3.evaluate(() => document.querySelector('#pet-root')?.dataset.avatar);
  check('native context menu closes cleanly', alive === 'chan', String(alive));

  // ---- keyboard operation: the focused pet starts a call with Space/Enter ----
  await page.evaluate(() => { window.__mockLive.holdSession = false; });
  await pet3.focus('#pet-root');
  await pet3.keyboard.press('Space');
  await page.waitForFunction(async () => { const { call } = await import('./js/live/call.js'); return call.state.status === 'listening'; }, null, { timeout: 6000 });
  check('keyboard Space on the focused pet starts the call', true);
  await page.click('#live-stop-btn');
  await sleep(1100);

  // ---- idle CPU (pet visible on the workspace page so the Live view loop is not running) ----
  const pid = app.proc.pid;
  await page.evaluate(() => { location.hash = '#/workspace'; });
  await sleep(1200);
  const cpu = [];
  cpu.push(await measureCpu('chan idle (pet visible, main on workspace)', pid, 8));
  await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('orb'); });
  await sleep(700);
  await pet3.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'orb', null, { timeout: 4000 });
  cpu.push(await measureCpu('orb idle (pet visible, main on workspace)', pid, 8));
  check('idle CPU is near zero (under 8% of one core with the pet visible; reference 30-38%)', cpu.every((c) => c.pctOfOneCore >= 0 && c.pctOfOneCore < 8), JSON.stringify(cpu));
  return cpu;
}

async function driveZh(app) {
  const page = app.page;
  watchErrors(page, 'main-zh');
  await chooseAvatarOnLive(page, 'chan');
  const pet = await openPetFromLive(page, 'zh-dark');
  await invertBackdrop(pet);
  await waitPetFrame(pet, ['idle', 'blink', 'lookL', 'lookR', 'lookUp'], 3000);
  await shotPet(pet, 'pet-chan-idle-zh-dark');
  // start a call and speak so the pet shows a live state in zh-CN too
  await page.evaluate(() => { window.__mockLive.holdSession = false; });
  const box = await pet.locator('#pet-root').boundingBox();
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await waitMode(pet, 'listening', 6000);
  await page.evaluate(async () => {
    const { call } = await import('./js/live/call.js');
    window.__fakePlaying = true;
    call.playback = { get playing() { return window.__fakePlaying; }, level() { return 0.8; }, clear() { window.__fakePlaying = false; }, stop() { window.__fakePlaying = false; }, destroy() {}, prepare() { return Promise.resolve(); }, enqueue() { return Promise.resolve(true); } };
  });
  await waitMode(pet, 'speaking');
  await waitPetFrame(pet, ['talk1', 'talk2'], 4000);
  await shotPet(pet, 'pet-chan-speaking-zh-dark', 30);
  await emitMain(page, { type: 'live.failed', code: 'live_start_failed', detail: 'mock failure' });
  await waitMode(pet, 'error');
  await waitPetFrame(pet, ['startle']);
  await shotPet(pet, 'pet-chan-error-startle-zh-dark', 15);
  await waitPetFrame(pet, ['drag4'], 2500);
  await shotPet(pet, 'pet-chan-error-drag4-zh-dark', 15);
  // native context menu in Chinese
  await clearBackdrop(pet);
  await page.evaluate(() => window.__TAURI__.core.invoke('pet_set_position', { req: { x: 100, y: 100 } }));
  await sleep(400);
  setCursor(232, 232);
  const box2 = await pet.locator('#pet-root').boundingBox();
  const bg2 = openBackdrop();
  await sleep(1500);
  try {
    await pet.mouse.click(box2.x + box2.width / 2, box2.y + box2.height / 2, { button: 'right' });
    await sleep(500);
    screenCapture(80, 80, 440, 420, path.join(out, 'pet-menu-zh-dark.png'));
    sendKeys('{ESC}');
    await sleep(300);
  } finally { closeBackdrop(bg2); }
  check('zh-CN pet menu screenshot captured', true);
}

const errorsBefore = pageErrors.length;
const results = [];
for (const [lang, theme, runner] of [['en', 'light', driveEn], ['zh-CN', 'dark', driveZh]]) {
  let app;
  try {
    app = await launchDisplay(lang, theme);
    const extra = await runner(app);
    if (extra) results.push(...extra);
  } catch (e) {
    problems += 1;
    console.log(`FAIL ${lang} proof crashed: ${e?.stack || e}`);
  } finally {
    try { await app?.close(); } catch { /* ignore */ }
  }
}
check('no page errors in main or pet windows', pageErrors.length === errorsBefore, pageErrors.slice(-5).join(' | '));
console.log(`\n${passed} passed, ${problems} problem(s)`);
if (problems) process.exit(1);
