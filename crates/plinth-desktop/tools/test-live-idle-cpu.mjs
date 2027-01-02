// Idle Live orb cost guards: the large idle orb keeps breathing and rippling with the same keyframes,
// but stepped timing cuts continuous compositor work; paused/hidden/off-Live pages pause every orb
// animation. Run: node --test tools/test-live-idle-cpu.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ui = path.join(here, '..', 'ui');
const read = (f) => readFileSync(path.join(ui, f), 'utf8');

test('idle orb stays animated at about 20 updates a second with stepped CSS timing instead of continuous compositor frames', () => {
  const css = read('css/live.css');
  // The owner wants a large animated orb at idle: both the breathing core and the soft ripples stay.
  assert.match(css, /\.live-orb \{ --lvl: 0;[\s\S]*?width: clamp\(9\.5rem, 26vmin, 16rem\)/);
  assert.match(css, /@keyframes live-breathe \{ from \{ scale: 0\.96; \} to \{ scale: 1\.03; \} \}/);
  assert.match(css, /@keyframes live-ripple \{ 0% \{ scale: 1; opacity: 0\.62; \} 100% \{ scale: 1\.8; opacity: 0; \} \}/);
  // 20 updates/s: 3.6s ripple = 72 steps, 4s breathe = 80 steps (smooth enough to read the same, low GPU cost).
  assert.match(css, /\.live-orb-ripple \{[^}]*animation: live-ripple 3\.6s steps\(72, end\) infinite;/);
  assert.match(css, /\.live-room\[data-orb="idle"\] \.live-orb-core \{ animation: live-breathe 4s steps\(80, end\) infinite alternate; \}/);
  // No smooth continuous idle animation may sneak back in.
  assert.doesNotMatch(css, /\.live-orb-ripple \{[^}]*cubic-bezier/);
  assert.match(css, /\.live-room\[data-orb="idle"\] \.live-orb-core \{[^}]*steps\(80, end\)[^}]*infinite alternate/);
  // Reduced motion still switches the orb animations off completely.
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\.live-dot, \.live-orb-core, \.live-orb-ring, \.live-pill-dot \{ animation: none !important; transition: none; \}/);
});

test('hidden windows and pages other than Live pause every orb animation', () => {
  const css = read('css/live.css');
  const screen = read('js/screens/live.js');
  assert.match(css, /\.live-room\.is-paused :is\(\.live-orb-core, \.live-orb-ring, \.live-orb-ripple, \.live-orb-progress, \.live-dot\) \{ animation-play-state: paused !important; \}/);
  assert.match(screen, /function syncPaused\(root = el\(\)\) \{[\s\S]*?const onLive = !!view && !!section && !section\.hidden[\s\S]*?startsWith\('#\/live'\)[\s\S]*?const paused = !!globalThis\.document\?\.hidden \|\| !!view\?\.deckHidden \|\| !onLive;[\s\S]*?stage\.classList\.toggle\('is-paused', paused\);/);
  // Tauri minimize/hide events (#837) and every refresh also sync the pause class.
  assert.match(screen, /async function syncMainWindowHidden\(mine\) \{[\s\S]*?view\.deckHidden = hidden;[\s\S]*?syncPaused\(el\(\)\);[\s\S]*?else if \(was\) \{\s*refresh\(el\(\)\);/);
  // Every refresh syncs the pause class; visibilitychange and pagehide pause immediately; visible refreshes.
  assert.match(screen, /paintOrb\(root\);\s*syncPaused\(root\);\s*ensureLoop\(\);/);
  assert.match(screen, /const onVisibility = \(\) => \{\s*if \(!view\) return;\s*syncPaused\(el\(\)\);\s*if \(globalThis\.document\?\.hidden\) \{/);
  assert.match(screen, /globalThis\.addEventListener\?\.\('pagehide', onPageHide\)/);
  assert.match(screen, /globalThis\.removeEventListener\?\.\('pagehide', onPageHide\)/);
  // Leaving Live pauses the stage before its DOM is replaced.
  assert.match(screen, /function leaveView\(\) \{[\s\S]*?classList\.add\('is-paused'\);[\s\S]*?view = null;/);
  assert.match(screen, /export function destroy\(\) \{\s*leaveView\(\);\s*const root = el\(\);\s*root\?\.querySelector\?\.\('#live-stage'\)\?\.classList\.add\('is-paused'\);\s*root\?\.replaceChildren\(\);/);
  // The JS call loop also stops while the document is hidden.
  assert.match(screen, /function loopNeeded\(\) \{\s*if \(!view \|\| globalThis\.document\?\.hidden \|\| typeof globalThis\.requestAnimationFrame !== 'function'\) return false;/);
});
