// Desktop pet checks: prefs defaults, the transparent pet page and its no-rAF idle scheduling, the
// Live page / tray toggle wiring, the backend commands and native context menu, and the isolation
// from the main capture session. Run: node --test tools/test-pet.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.join(here, '..');
const ui = path.join(desktop, 'ui');
const read = (f) => readFileSync(path.join(desktop, f), 'utf8');
const readUi = (f) => readFileSync(path.join(ui, f), 'utf8');
const en = JSON.parse(readUi('i18n/en.json'));
const zh = JSON.parse(readUi('i18n/zh-CN.json'));

test('desktop pet labels exist in both languages and the default labels match the owner choice', () => {
  const keys = [
    'tray.pet_show', 'tray.pet_hide', 'pet.title', 'pet.start_call', 'pet.end_call', 'pet.mute', 'pet.unmute',
    'pet.size', 'pet.size_small', 'pet.size_medium', 'pet.size_large', 'pet.show_plinth', 'pet.hide', 'pet.captions',
    'live.pet_toggle', 'live.pet_show', 'live.pet_hide', 'pet.attention',
  ];
  for (const key of keys) assert.ok(en[key] && zh[key], `${key} in both catalogs`);
  assert.equal(en['live.avatar_orb'], 'Orb');
  assert.equal(en['live.avatar_117'], '117-chan');
  assert.equal(zh['live.avatar_orb'], '光球');
  assert.equal(zh['live.avatar_117'], '117酱');
  assert.equal(en['pet.start_call'], 'Start call');
  assert.equal(en['pet.end_call'], 'End call');
  assert.equal(en['pet.hide'], 'Hide pet');
  assert.equal(zh['pet.hide'], '隐藏桌宠');
assert.equal(en['pet.attention'], 'Needs attention');
  assert.equal(zh['pet.attention'], '需要处理');
  assert.equal(en['pet.captions'], 'Show captions');
  assert.equal(zh['pet.captions'], '显示字幕');
  for (const v of Object.values(zh)) if (typeof v === 'string') assert.doesNotMatch(v, /\u3002/, 'zh text has no full stop');
});

test('pet window is allowed core events in the capability and is transparent, frameless and pixelated', () => {
  const cap = JSON.parse(read('capabilities/default.json'));
  assert.ok(cap.windows.includes('main') && cap.windows.includes('pet') && cap.windows.includes('pet-captions'), 'pet and caption windows in capabilities');
  assert.ok(cap.permissions.includes('core:default'));
  const html = readUi('pet.html');
  assert.match(html, /<canvas id="pet-canvas" class="pet-canvas"/);
  assert.match(html, /id="pet-orb"/);
  assert.match(html, /type="module" src="js\/pet\.js"/);
  assert.match(html, /id="pet-root"[^>]*role="button"[^>]*tabindex="0"/, 'the pet is a focusable keyboard button');
  const css = readUi('css/pet.css');
  assert.match(css, /html, body \{[^}]*background: transparent/);
  assert.match(css, /\.pet-canvas \{[^}]*image-rendering: pixelated/);
  assert.match(css, /\.pet-canvas \{[^}]*position: relative; z-index: 1/);
  assert.match(css, /\.pet-avatar > \* \{ grid-area: 1 \/ 1; \}/);
  assert.match(css, /\.pet-root\[data-avatar="chan"\] :is\(\.pet-orb-core, \.pet-orb-ripple, \.pet-orb-ring\) \{ display: none; \}/, '117-chan uses her canvas floor ripple and no CSS orb/ring layer');
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)/);
  assert.match(css, /\.pet-root \{[^}]*touch-action: none/);
  assert.match(css, /\.pet-root:focus-visible \{[^}]*outline:/, 'keyboard focus ring');
  // No inline style/script (the app CSP allows only self).
  assert.doesNotMatch(html, /<script(?![^>]*\bsrc=)/);
  assert.doesNotMatch(html, /\sstyle="/);
});

test('pet page uses the shared state mapping, schedules only changes (no rAF loop), and sends commands', () => {
  const js = readUi('js/pet.js');
  assert.match(js, /liveAvatarBaseMode/);
  assert.match(js, /liveAvatarInput/);
  assert.match(js, /avatarPose/);
  assert.match(js, /createAvatarRenderer/);
  assert.match(js, /LONG_IDLE_MS/);
  assert.match(js, /TRANSIENT_MS/);
  assert.match(js, /api\.petStatus\(\)/);
  assert.match(js, /api\.petReady\(\)/);
  assert.match(js, /api\.petMenu\(\)/);
  assert.match(js, /api\.petDrag\(\)/);
  assert.match(js, /api\.petCommand\('start'\)/);
  assert.match(js, /api\.petCommand\('interrupt'\)/);
  assert.match(js, /listen\('pet:\/\/state'/);
  assert.match(js, /listen\('pet:\/\/changed'/);
  assert.match(js, /contextmenu/);
  assert.match(js, /if \(!moved && e\?\.type !== 'pointercancel'\) clickAction\(\)/,"a canceled press never triggers a call");
  assert.match(js, /keydown[\s\S]*?Enter[\s\S]*?clickAction\(\)[\s\S]*?ContextMenu[\s\S]*?petMenu\(\)/,"keyboard Enter/Space and menu key work");
  assert.match(js, /setTimeout\(/);
  assert.doesNotMatch(js, /requestAnimationFrame/, 'pet idle must not spin a rAF loop');
  assert.match(js, /root\.dataset\.avatar/);
  assert.match(js, /orb\.dataset\.orb/);
  assert.match(js, /orb\.dataset\.orb = orbVisualMode\(\);[\s\S]*?orb\.style\.setProperty\('--lvl'[\s\S]*?if \(choice === 'chan'\)/, 'both avatars drive the same ring layer');
  assert.match(js, /snap\.reducedMotion/);
});

test('pet-sync mirrors state only while visible, owns no capture, and handles click/menu commands', () => {
  const js = readUi('js/pet-sync.js');
  assert.match(js, /import \* as session from '\.\/live\/call\.js'/);
  assert.match(js, /api\.petPublish\(/);
  assert.match(js, /listen\('pet:\/\/command'/);
  assert.match(js, /listen\('pet:\/\/ready'/);
  assert.match(js, /listen\('pet:\/\/changed'/);
  assert.match(js, /if \(!inTauri \|\| !visible\) return;/);
  assert.match(js, /st\.avatar_set === true && \(st\.avatar === 'orb' \|\| st\.avatar === 'chan'\)[\s\S]*?api\.petSetAvatar\(readAvatarChoice\(\)\)/,"missing pet prefs seed from the Live choice instead of resetting it");
  assert.match(js, /session\.start\(\{\}\)\.catch/);
  assert.match(js, /session\.stop\(\)\.catch/);
  assert.match(js, /session\.setMuted\(!call\.muted\)/);
  assert.match(js, /session\.bargeIn\(\)\.catch/);
  assert.match(js, /function needsLoop\(\)[\s\S]*?visible && \(session\.isActive\(\)/);
  assert.doesNotMatch(js, /new LiveCapture|getUserMedia\(|createLivePlayback/, 'main window keeps owning audio/capture');
  assert.match(js, /setupView\(/);
  assert.match(js, /agentRun: session\.visibleRun\(\)/);
  assert.match(readUi('js/main.js'), /import \* as petSync from '\.\/pet-sync\.js'/);
  assert.match(readUi('js/main.js'), /void petSync\.init\(\)/);
});

test('Live Personalize panel has the pet switch (no top chip), remembers the avatar choice, and updates from pet events', () => {
  const live = readUi('js/screens/live.js');
  const personalize = readUi('js/live/personalize.js');
  const liveCss = readUi('css/live.css');
  assert.match(personalize, /id="live-pet-switch"/);
  assert.match(personalize, /live-pet-switch[\s\S]*?live\.pet_toggle/);
  assert.doesNotMatch(live, /live-pet-btn/, 'the permanent top chip is gone');
  assert.doesNotMatch(live, /class="live-top-btn[^"]*"[^>]*live-pet/, 'no pet button in the top actions');
  assert.match(live, /paintPetSwitch\(root\)/);
  assert.match(live, /function setPetVisible\(next, root\)[\s\S]*?api\.petSetVisible/);
  assert.match(live, /'live-open-personalize': \(\) => \{[\s\S]*?syncPet\(root, generation\)/);
  assert.match(live, /e\.target\.id === 'live-pet-switch'[\s\S]*?setPetVisible\(e\.target\.checked, root\)/);
  assert.match(live, /listen\('pet:\/\/changed'/);
  assert.match(live, /api\.petSetAvatar\(b\.dataset\.avatar\)/);
  // Leaving Live keeps every previous cleanup: audio, info, avatar/pet listener, resize handlers.
  assert.equal((live.match(/view\.off = \(\) => \{/g) || []).length, 1, 'one combined cleanup');
  assert.match(live, /view\.off = \(\) => \{[\s\S]*?offInfos\(\);[\s\S]*?removeEventListener\('click', onDocClick\);[\s\S]*?removeEventListener\('keydown', onDocKey, true\);[\s\S]*?removeEventListener\?\.\('resize', onResize\);[\s\S]*?offPet\?\.\(\)[\s\S]*?\};/);
  const api = readUi('js/api.js');
  for (const [m, cmd] of [['petStatus', 'pet_status'], ['petSetVisible', 'pet_set_visible'], ['petToggle', 'pet_toggle'], ['petSetAvatar', 'pet_set_avatar'], ['petSetSize', 'pet_set_size'], ['petPublish', 'pet_publish'], ['petReady', 'pet_ready'], ['petCommand', 'pet_command'], ['petDrag', 'pet_drag'], ['petShowMain', 'pet_show_main'], ['petMenu', 'pet_menu']]) {
    assert.match(api, new RegExp(`${m}: \\([^)]*\\) => call\\('${cmd}'`), m);
  }
  assert.match(liveCss, /\.live-pet-switch \{[^}]*width: fit-content/);
  assert.doesNotMatch(liveCss, /\.live-top-btn\[aria-pressed="true"\]/);
});

test('Rust backend: default off, persisted prefs/position, lazy window, tray toggle, native menu and shared commands', () => {
  const pet = read('src/pet.rs');
  assert.match(pet, /"visible": false/);
  assert.match(pet, /const FILE: &str = "desktop-pet\.json"/);
  assert.match(pet, /WebviewUrl::App\("pet\.html"\.into\(\)\)/);
  assert.match(pet, /\.transparent\(true\)/);
  assert.match(pet, /\.always_on_top\(true\)/);
  assert.match(pet, /\.decorations\(false\)/);
  assert.match(pet, /\.skip_taskbar\(true\)/);
  assert.match(pet, /\.shadow\(false\)/);
  assert.match(pet, /start_dragging\(\)/);
  assert.match(pet, /lock_prefs\(\)/,"prefs updates are serialized");
  assert.match(pet, /available_monitors\(\).*work_area\(\)/s,"saved positions are checked against monitor work areas");
  assert.match(pet, /fn position_visible\(/);
  assert.match(pet, /avatar_set/);
  assert.match(pet, /remember_position\(/);
  assert.match(pet, /pub fn restore_on_startup/);
  assert.match(pet, /pub fn toggle_from_tray/);
  assert.match(pet, /pet:start/);
  assert.match(pet, /pet:stop/);
  assert.match(pet, /pet:mute/);
  assert.match(pet, /pet:size:small/);
  assert.match(pet, /pet:size:medium/);
  assert.match(pet, /pet:size:large/);
  assert.match(pet, /pet:show_main/);
  assert.match(pet, /pet:hide/);
  assert.match(pet, /pub async fn pet_menu/);
  assert.match(pet, /pub (?:async )?fn pet_publish/);
  assert.match(pet, /app\.emit\("pet:\/\/state"/);
  assert.match(pet, /app\.emit\("pet:\/\/command"/);
  assert.match(pet, /app\.emit\("pet:\/\/ready"/);
  assert.match(pet, /app\.emit\("pet:\/\/changed"/);
  assert.match(pet, /w\.destroy\(\)/, 'hiding destroys the pet window so a hidden pet cannot keep animating');
  const lib = read('src/lib.rs');
  const real = read('src/real/mod.rs');
  for (const src of [lib, real]) {
    for (const cmd of ['pet_status', 'pet_set_visible', 'pet_toggle', 'pet_set_avatar', 'pet_set_captions', 'pet_captions_state', 'pet_set_size', 'pet_set_position', 'pet_publish', 'pet_ready', 'pet_command', 'pet_drag', 'pet_show_main', 'pet_menu']) {
      assert.match(src, new RegExp(`crate::pet::${cmd}`), cmd);
    }
    assert.match(src, /pet::handle_menu_event/);
    assert.match(src, /pet::restore_on_startup/);
    assert.match(src, /pet::remember_position/);
    assert.match(src, /pet::hide_from_window/);
  }
  assert.match(lib, /"pet" => crate::pet::toggle_from_tray/);
  assert.match(lib, /tray\.pet_hide/);
  assert.match(lib, /tray\.pet_show/);
  assert.match(real, /crate::build_tray/);
});

test('ending a call from the pet uses the safe default and stops running tasks with no choice dialog', () => {
  const sync = readUi('js/pet-sync.js');
  const pet = readUi('js/pet.js');
  const call = readUi('js/live/call.js');
  const api = readUi('js/api.js');
  const onCommand = sync.slice(sync.indexOf('function onCommand'), sync.indexOf('/** Called once at boot'));
  assert.match(onCommand, /action === 'stop'[\s\S]*?if \(session\.canStop\(\)\) void session\.stop\(\)\.catch/, 'the pet ends the call with the default stop choice');
  assert.doesNotMatch(onCommand, /session\.stop\(true\)|keepTasks|liveStopChoice/, 'the pet never keeps tasks or opens the page choice');
  assert.doesNotMatch(sync + pet, /confirmDialog|end_tasks_title|end_tasks_keep/, 'the pet has no keep/stop choice dialog');
  assert.match(call, /export async function stop\(keepTasks = false\)/);
  assert.match(call, /api\.liveStopChoice\(!!keepTasks\)/, 'default false asks the backend to stop running tasks');
  assert.match(api, /liveStopChoice: \(keep_tasks\) => call\('live_stop_choice', \{ keep_tasks: !!keep_tasks \}\)/);
  const cmds = read('src/real/live/cmds.rs');
  assert.match(cmds, /pub async fn live_stop_choice[\s\S]*?stop_with_choice\(app\.inner\(\), &handle, req\.keep_tasks\)/);
  assert.match(read('src/pet.rs'), /pub fn pet_command[\s\S]*?!\["start", "stop", "mute", "interrupt"\]\.contains\(&action\)/);
  assert.doesNotMatch(sync + pet, /liveConfirm|live_confirm|answer_confirm/, 'nothing can be approved from the pet');
});

test('pet attention badge opens Plinth on the top-priority approval or failed task, and hidden main windows show no card', () => {
  const html = readUi('pet.html');
  const css = readUi('css/pet.css');
  const pet = readUi('js/pet.js');
  const sync = readUi('js/pet-sync.js');
  const live = readUi('js/screens/live.js');
  const call = readUi('js/live/call.js');
  const api = readUi('js/api.js');
  assert.match(html, /<button[^>]*id="pet-attention"[^>]*hidden/, 'small badge starts hidden');
  assert.match(css, /\.pet-attention\s*\{[^}]*position: fixed[^}]*border-radius: 999px/);
  assert.match(css, /\.pet-attention\[hidden\] \{ display: none; \}/);
  assert.match(css, /\.pet-attention\[data-kind="failed"\]/);
  assert.match(pet, /snap\.needsAttention/);
  assert.match(pet, /attentionEl\.hidden = !needsAttention/);
  assert.match(pet, /api\.petShowMain\(snap\.attentionKey \|\| null\)/);
  assert.match(pet, /attentionEl\?\.addEventListener\('click'[\s\S]*?openAttention\(\)/);
  assert.match(pet, /if \(snap\.needsAttention\) \{ openAttention\(\); return; \}/, 'clicking the pet while attention is needed opens the card instead of starting/interrupting');
  assert.match(sync, /import \{ taskDeckEntries, orderTaskDeck \} from '\.\/live\/taskdeck\.js'/);
  const attention = sync.slice(sync.indexOf('function attentionTarget'), sync.indexOf('function computeSnapshot'));
  assert.match(attention, /taskDeckEntries\(/);
  assert.match(attention, /orderTaskDeck\(entries, \{ resultSeen: call\.resultSeen \}\)\.find\(\(e\) => e\.cls === 1 \|\| e\.cls === 2\)/, 'badge follows deck priority: waiting approval before failed task');
  assert.match(sync, /needsAttention: !!attention/);
  assert.match(sync, /attentionKey: attention\?\.key \|\| ''/);
  assert.match(sync, /attentionKind: attention\?\.kind \|\| ''/);
  assert.match(sync, /listen\('pet:\/\/show-card'[\s\S]*?session\.focusTaskCard\(String\(card\)\)[\s\S]*?location\.hash = '#\/live'/);
  assert.match(call, /focusCard: null/);
  assert.match(call, /export function focusTaskCard\(key\)/);
  assert.match(live, /const focusKey = call\.focusCard \|\| null;/);
  assert.match(live, /selected: focusEntry \? focusEntry\.key : prevSelected/);
  assert.match(api, /petShowMain: \(card = null\) => call\('pet_show_main', card \? \{ card \} : undefined\)/);
  assert.match(read('src/pet.rs'), /pub async fn pet_show_main\(app: AppHandle, req: Option<Value>\)[\s\S]*?app\.emit\("pet:\/\/show-card", json!\(\{ "card": card \}\)\)/);
  assert.doesNotMatch(pet + sync, /liveConfirm|live_confirm|answer_confirm/, 'the pet only shows the card, it can never answer it');
  // Hidden/minimized main window counts as no card shown for the voice rule.
  assert.match(live, /if \(view\.deckHidden \|\| modalCoversCard\(\)\) \{ clearShownReport\(\); return; \}/, 'no shown id is reported while hidden or covered by a modal');
  assert.match(live, /w\.isMinimized\(\)\) \|\| !\(await w\.isVisible\(\)\)/, 'minimized or hidden main window clears the shown report');
  assert.match(live, /appWin\.onResized\(onWindowMaybeHidden\)/);
  assert.match(live, /appWin\.onFocusChanged\(onWindowMaybeHidden\)/);
  assert.match(live, /if \(globalThis\.document\?\.hidden\) \{\s*view\.deckHidden = true;[\s\S]*?clearShownReport\(\);/);
  const cmds = read('src/real/live/cmds.rs');
  assert.match(cmds, /pub async fn live_confirm_shown\(handle: AppHandle[\s\S]*?w\.is_visible\(\)\.unwrap_or\(false\) && !w\.is_minimized\(\)\.unwrap_or\(false\)[\s\S]*?let shown = if visible \{ id \} else \{ None \};/);
  assert.match(read('src/real/live/mod.rs'), /stop_for_window_hide[\s\S]*?app\.live\.voice\.page_hidden\(\)/);
  assert.match(read('src/real/mod.rs'), /WindowEvent::Resized\(_\)[\s\S]*?w\.is_minimized\(\)\.unwrap_or\(false\) \|\| !w\.is_visible\(\)\.unwrap_or\(false\)[\s\S]*?page_hidden\(\)/);
});

test('pet caption bubbles reuse the Live caption helper and stay click-through, bounded and quiet', () => {
  const html = readUi('pet-captions.html');
  assert.match(html, /id="pet-captions"[^>]*data-placement="above"/);
  assert.match(html, /id="pet-bubble-user-wrap"/);
  assert.match(html, /id="pet-bubble-user-text"/);
  assert.match(html, /id="pet-bubble-model-wrap"/);
  assert.match(html, /class="pet-bubble-tail"/);
  assert.match(html, /type="module" src="js\/pet-captions\.js"/);
  assert.doesNotMatch(html, /<script(?![^>]*\bsrc=)/);
  assert.doesNotMatch(html, /\sstyle="/);
  const css = readUi('css/pet-captions.css');
  assert.match(css, /html, body \{[^}]*background: transparent/);
  assert.match(css, /\.pet-bubbles \{[^}]*padding: 20px 26px 30px/, 'bubble container leaves room for the whole shadow');
  assert.match(css, /\.pet-bubble \{[^}]*padding:[^}]*border-radius: 16px[^}]*font: 500 14px\/1\.35/);
  assert.match(css, /\.pet-bubble \{[^}]*box-shadow:/);
  assert.match(css, /\.pet-bubble-user \{[^}]*background: var\(--pet-caption-user\)[^}]*color: var\(--pet-caption-user-ink\)/);
  assert.match(css, /\.pet-bubble-model \{[^}]*background: var\(--color-pebble\)[^}]*color: var\(--color-ink\)/);
  assert.match(css, /--pet-caption-user: #[0-9A-Fa-f]{6}/);
  assert.match(css, /\.pet-bubble-user-wrap \{[^}]*align-self: flex-end/);
  assert.match(css, /\.pet-bubble-model-wrap \{[^}]*align-self: flex-start/);
  assert.match(css, /\.pet-bubble-tail \{[^}]*clip-path: polygon\(0 0, 100% 0, 50% 100%\)/);
  assert.match(css, /\[data-placement="below"\] \.pet-bubbles \{ flex-direction: column; justify-content: flex-start; \}/, 'below-pet bubbles keep chat order and anchor to the top');
  assert.match(css, /\[data-placement="below"\] \.pet-bubble-tail \{ display: none; \}/, 'the tail is dropped below so it cannot cross the other bubble');
  assert.match(css, /\.pet-bubble-text \{[^}]*--live-caption-lines: 3[^}]*max-height: calc\(var\(--live-caption-lines\) \* 1\.35em\)[^}]*overflow: hidden/);
  assert.match(css, /\.pet-captions\.is-leaving \.pet-bubbles \{ opacity: 0; \}/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)/);
  assert.match(css, /\.pet-captions\[data-reduced="true"\] \.pet-bubbles \{ transition: none !important; \}/);
  const js = readUi('js/pet-captions.js');
  assert.match(js, /import \{ createCaptionView \} from '\.\/live\/captions\.js'/);
  assert.match(js, /listen\('pet:\/\/captions', apply\)/);
  assert.match(js, /api\.petCaptionsState\(\)/);
  assert.match(js, /api\.petSetCaptionHoles\(rects\)/);
  assert.match(js, /function reportHoles\(\)/);
  assert.match(js, /reducedMotion/);
  assert.match(js, /dataset\.placement/);
  assert.match(js, /tailFraction = tailX/);
  assert.match(js, /--pet-tail-left/);
  assert.match(js, /window\.addEventListener\('resize', relayoutBubbles\)/);
  assert.match(css, /--pet-tail-left/);
  assert.match(js, /classList\.toggle\('is-leaving'/);
  assert.doesNotMatch(js, /setInterval|requestAnimationFrame|setTimeout/, 'the caption page owns no timers; the shared view stops its rAF when idle');
  assert.doesNotMatch(js, /splitCaptionGraphemes|REVEAL_MS/, 'the page reuses the Live caption view instead of a second reveal helper');
  const captions = readUi('js/live/captions.js');
  assert.match(captions, /export function createCaptionView/);
});

test('pet captions flow through pet-sync and the Rust pet backend with clear/mute/toggle behavior', () => {
  const sync = readUi('js/pet-sync.js');
  assert.match(sync, /const CAPTION_HOLD_MS = 6000;/);
  assert.match(sync, /const CAPTION_LEAVE_MS = 220;/);
  assert.match(sync, /function updateCaptionState\(/);
  assert.match(sync, /captions,/);
  assert.match(sync, /state\.userPartial/);
  assert.match(sync, /state\.currentText/);
  assert.match(sync, /entry\.kind === 'assistant'/);
  assert.match(sync, /!visible \|\| !captionsEnabled \|\| !active \|\| muted/);
  assert.match(sync, /state\.turnHasReply === true/, 'late ASR finals keep the model caption');
  assert.match(sync, /captionTurn !== null && turn !== captionTurn/, 'a new protocol turn clears the previous user caption');
  assert.match(sync, /visible && !was/, 'showing the pet primes hidden-turn transcripts');
  assert.match(sync, /payload\.captions !== false/);
  assert.match(sync, /if \(visible\) void publish\(true\)/);
  assert.doesNotMatch(sync, /writeFile|localStorage/, 'caption text is never written to disk');

  const api = readUi('js/api.js');
  assert.match(api, /petSetCaptions: \(captions\) => call\('pet_set_captions'/);
  assert.match(api, /petCaptionsState: \(\) => call\('pet_captions_state'/);
  assert.match(api, /petSetCaptionHoles: \(rects\) => call\('pet_set_caption_holes'/);

  const pet = read('src/pet.rs');
  assert.match(pet, /pub const CAPTIONS_LABEL: &str = "pet-captions";/);
  assert.match(pet, /WebviewUrl::App\("pet-captions\.html"\.into\(\)\)/);
  assert.match(pet, /set_ignore_cursor_events\(true\)/);
  assert.match(pet, /\.focusable\(false\)/);
  assert.match(pet, /\.focused\(false\)/);
  assert.match(pet, /\.skip_taskbar\(true\)/);
  assert.match(pet, /fn caption_placement\(/);
  assert.match(pet, /"tailX"/);
  assert.match(pet, /tail_x/);
  assert.match(pet, /WS_EX_TOOLWINDOW/);
  assert.match(pet, /WS_EX_NOACTIVATE/);
  assert.match(pet, /WS_EX_APPWINDOW/);
  assert.match(pet, /work_area\(\)/);
  assert.match(pet, /pub fn reposition_captions\(/);
  assert.match(pet, /fn pet_set_caption_holes\(/);
  assert.match(pet, /SetWindowRgn/);
  assert.match(pet, /apply_pet_caption_region/);
  assert.match(pet, /pub fn refresh_caption_region/);
  assert.match(pet, /reset_pet_caption_region_state/);
  assert.match(pet, /pub fn pet_set_avatar[\s\S]*?reposition_captions\(&app\)[\s\S]*?emit_changed\(&app\)/, 'avatar changes reposition held captions');
  assert.match(pet, /set_size\(LogicalSize::new\(px, px\)\)[\s\S]*?refresh_pet_caption_holes/);
  assert.match(pet, /CAPTION_EXTRA_WIDTH/);
  assert.match(pet, /CHAN_PLATFORM_BOTTOM_ROW/);
  assert.match(pet, /CheckMenuItem::with_id\(&app, "pet:captions"/);
  assert.match(pet, /"pet:captions" =>/);
  assert.match(pet, /toggle_captions\(&?app\)/);
  assert.match(pet, /"captions": captions/);
  assert.match(pet, /pet_set_captions/);
  assert.match(pet, /pet_captions_state/);
  assert.match(pet, /destroy_captions_window\(app\)/);
  assert.doesNotMatch(pet, /captions.*save_prefs|save_prefs.*caption/i, 'the prefs file stores only the boolean toggle, never caption text');
  const lib = read('src/lib.rs');
  const real = read('src/real/mod.rs');
  for (const src of [lib, real]) {
    assert.match(src, /crate::pet::pet_set_captions/);
    assert.match(src, /crate::pet::pet_captions_state/);
    assert.match(src, /crate::pet::reposition_captions\(w\.app_handle\(\)\)/);
    assert.match(src, /crate::pet::pet_set_caption_holes/);
  }
  const cap = JSON.parse(read('capabilities/default.json'));
  assert.ok(cap.windows.includes('pet-captions'));
});
