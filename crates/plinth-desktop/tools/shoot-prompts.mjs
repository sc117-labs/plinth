// Real-window screenshots and interaction check of the Live / Pi Agent prompt picker and editor dialog: the built app
// (custom-protocol) with its own Tauri window and real Rust commands, an isolated profile with a throw-away library and
// credential prefix, update_mode=remind and no pending update. The owner's profile, library and credentials are never touched.
//   cargo build -p plinth-desktop --features custom-protocol
//   PLINTH_PLAYWRIGHT_FROM=<path to a package.json next to node_modules/playwright-core> \
//     node tools/shoot-prompts.mjs <output directory>
import assert from 'node:assert/strict';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || path.join(WORK, 'tmp/prompts-shots');
mkdirSync(out, { recursive: true });
const base = path.join(WORK, 'tmp/prompts-shot');
const win = (p) => p.replaceAll('/', String.fromCharCode(92));

const WORDS = {
  en: {
    name: 'Sea Captain',
    prompt: 'You are a warm, concise sea captain. Keep answers short and practical.',
    defaultTitle: 'Plinth default prompt',
    editTitle: 'Edit prompt',
    newTitle: 'New prompt',
    copy: 'Copy as new prompt',
    tooLong: 'Up to 4000 characters',
  },
  'zh-CN': {
    name: '海盗船长',
    prompt: '你是温暖、简洁的海盗船长，回答要短而实用',
    defaultTitle: 'Plinth 默认提示词',
    editTitle: '编辑提示词',
    newTitle: '新建提示词',
    copy: '复制为新提示词',
    tooLong: '最多 4000 个字符',
  },
};

const shots = [];
let checks = 0;
const ok = (cond, msg) => { assert.ok(cond, msg); checks += 1; };
const eq = (a, b, msg) => { assert.equal(a, b, msg); checks += 1; };

for (const lang of ['zh-CN', 'en']) {
  const w = WORDS[lang];
  const profile = path.join(base, `${lang}/profile`);
  const lib = path.join(base, `${lang}/library`);
  rmSync(path.join(base, lang), { recursive: true, force: true });
  mkdirSync(profile, { recursive: true });
  mkdirSync(lib, { recursive: true });
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
    schema: 1, library_roots: [win(lib)], active_library: win(lib),
    endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17879, language: lang, telemetry: false,
  }));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    theme: 'light', ui_language: lang, update_mode: 'remind', update_last_check_ms: Date.now(), hf_update_check: false,
    onboarding: { done: true, step: 8, choices: {} },
  }));

  const app = await launch({
    data: profile, port: lang === 'en' ? 9361 : 9362,
    env: { PLINTH_CRED_TARGET: `Plinth/test-prompts-${lang}`, PLINTH_ENGINE_SCAN: win(lib), PLINTH_CHECK_DELAY_SECS: '99999' },
  });
  const { page } = app;
  const shot = async (name) => {
    await page.mouse.move(2, 2);
    await page.waitForTimeout(240);
    const file = path.join(out, `${name}-${lang}.png`);
    await page.screenshot({ path: file });
    shots.push(file);
  };
  const theme = async (value) => {
    await page.evaluate((v) => { document.documentElement.dataset.theme = v; }, value);
    await page.waitForTimeout(260);
  };
  const invoke = (cmd, req) => page.evaluate(([c, r]) => window.__TAURI__.core.invoke(c, { req: r }), [cmd, req]);
  const promptState = () => invoke('prompts_get', {});
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.waitForTimeout(3000);
    // The throw-away profile starts with update_mode=remind and no pending update.
    const prefs = await page.evaluate(() => window.__TAURI__.core.invoke('settings_get'));
    ok(prefs.update_mode === 'remind', `update_mode is remind: ${prefs.update_mode}`);
    ok(!prefs.update_pending && !prefs.update_ready, 'no pending update');
    await theme('light');

    // ---------- Live side panel: prompt picker ----------
    await page.evaluate(() => { location.hash = '#/live'; });
    await page.waitForSelector('[data-action="live-open-personalize"]', { timeout: 30000 });
    await page.evaluate(() => document.querySelector('#live-stage')?.setAttribute('data-ready', ''));
    await page.waitForTimeout(700);
    await page.click('[data-action="live-open-personalize"]');
    await page.waitForFunction(() => document.querySelector('#dlg-live-personalize')?.open);
    await page.waitForSelector('#dlg-live-personalize #live-prompt-box #prompt-select-live');
    await page.waitForFunction(() => !document.querySelector('#live-prompt-box #prompt-select-live')?.disabled);
    const pickerInfo = await page.evaluate(() => {
      const box = document.querySelector('#live-prompt-box');
      const select = box?.querySelector('#prompt-select-live');
      const frame = select?.closest('.prompt-frame');
      const style = frame ? getComputedStyle(frame) : null;
      return {
        section: document.querySelector('#live-prompt-section')?.innerText.trim(),
        value: select?.value,
        options: [...(select?.options || [])].map((o) => [o.value, o.textContent]),
        frameBorder: style?.borderTopWidth || '',
        edit: !!box?.querySelector('[data-action="prompt-edit"][data-mode="live"]'),
      };
    });
    ok(pickerInfo.section && !/explain|说明/i.test(pickerInfo.section), 'the Live side panel has no standing explanation text');
    eq(pickerInfo.value, 'plinth:live', 'the Live default is selected first');
    ok(pickerInfo.options.some(([v, t]) => v === 'plinth:live' && t === (lang === 'en' ? 'Plinth default' : 'Plinth 默认')), 'the Plinth default is always listed');
    ok(pickerInfo.options.some(([v, t]) => v === '__new__'), 'New prompt is listed');
    ok(pickerInfo.edit, 'the pencil button is in the framed control');
    ok(pickerInfo.frameBorder !== '0px', 'the prompt selector has a frame');

    // The Plinth default is view-only and can be copied into a new custom prompt.
    await page.click('#live-prompt-box [data-action="prompt-edit"]');
    await page.waitForFunction(() => document.querySelector('#dlg-prompt')?.open);
    await page.waitForSelector('#dlg-prompt #prompt-prompt');
    let dlg = await page.evaluate(() => {
      const d = document.querySelector('#dlg-prompt');
      return {
        title: d.querySelector('#prompt-dialog-title')?.textContent,
        name: d.querySelector('#prompt-name')?.value,
        nameReadonly: d.querySelector('#prompt-name')?.readOnly,
        prompt: d.querySelector('#prompt-prompt')?.value,
        promptReadonly: d.querySelector('#prompt-prompt')?.readOnly,
        copy: d.querySelector('[data-action="prompt-copy"]')?.innerText.trim(),
        save: !!d.querySelector('[data-action="prompt-save"]'),
        del: !!d.querySelector('[data-action="prompt-delete"]'),
        tooLongHidden: !!d.querySelector('#prompt-too-long')?.hidden,
      };
    });
    eq(dlg.title, w.defaultTitle, 'default dialog title');
    ok(dlg.nameReadonly && dlg.promptReadonly, 'the built-in default fields are read-only');
    ok(dlg.prompt.length > 50, 'the default prompt text is shown');
    ok(!dlg.save && !dlg.del, 'the built-in default has no save or delete');
    eq(dlg.copy, w.copy, 'the built-in default offers Copy as new prompt');
    ok(dlg.tooLongHidden && (await page.evaluate(() => document.querySelector('#prompt-too-long')?.textContent.trim()) === ''), 'no standing length hint');
    await shot('prompt-live-default-dialog-light');
    await theme('dark');
    await shot('prompt-live-default-dialog-dark');
    await theme('light');

    // Copy -> editable new prompt; over the limit shows only the short message and disables Save.
    await page.click('#dlg-prompt [data-action="prompt-copy"]');
    await page.waitForFunction((title) => document.querySelector('#prompt-dialog-title')?.textContent === title, w.newTitle);
    dlg = await page.evaluate(() => {
      const d = document.querySelector('#dlg-prompt');
      return { name: d.querySelector('#prompt-name')?.value, prompt: d.querySelector('#prompt-prompt')?.value, nameRO: d.querySelector('#prompt-name')?.readOnly, promptRO: d.querySelector('#prompt-prompt')?.readOnly };
    });
    ok(!dlg.nameRO && !dlg.promptRO, 'the copy is editable');
    ok(dlg.name.length > 0 && dlg.prompt === (await page.evaluate(() => document.querySelector('#dlg-prompt #prompt-prompt').value)), 'the copy starts with the default text');
    await page.fill('#dlg-prompt #prompt-prompt', 'x'.repeat(4001));
    await page.waitForSelector('#dlg-prompt #prompt-save[disabled]');
    const over = await page.evaluate(() => ({
      shown: !document.querySelector('#prompt-too-long')?.hidden,
      text: document.querySelector('#prompt-too-long')?.textContent,
      saveDisabled: document.querySelector('#prompt-save')?.disabled,
    }));
    ok(over.shown && over.text === w.tooLong && over.saveDisabled, `over-limit message and Save disabled: ${JSON.stringify(over)}`);
    await page.fill('#dlg-prompt #prompt-name', w.name);
    await page.fill('#dlg-prompt #prompt-prompt', w.prompt);
    await page.waitForFunction(() => !document.querySelector('#prompt-save')?.disabled && document.querySelector('#prompt-too-long')?.hidden);
    await page.click('#dlg-prompt [data-action="prompt-save"]');
    await page.waitForFunction(() => !document.querySelector('#dlg-prompt')?.open);
    await page.waitForFunction((name) => document.querySelector('#prompt-select-live')?.selectedOptions?.[0]?.textContent === name, w.name);
    const st1 = await promptState();
    const custom = st1.custom.find((c) => c.name === w.name);
    ok(custom && custom.prompt === w.prompt, 'the custom prompt is saved with its name and text');
    eq(st1.selected.live, custom.id, 'the new custom prompt is selected for Live');
    ok((await invoke('chats_assistants', {})).assistants.some((a) => a.id === custom.id), 'the prompt is shared with the Chat assistants library');

    // Live selector screenshots with the custom prompt selected.
    await shot('prompt-live-picker-light');
    await theme('dark');
    await shot('prompt-live-picker-dark');
    await theme('light');

    // Select the default again to photograph the view-only dialog, then back to the custom prompt.
    await page.selectOption('#prompt-select-live', 'plinth:live');
    await page.waitForFunction(() => document.querySelector('#prompt-select-live')?.value === 'plinth:live');
    await page.waitForTimeout(300);
    eq((await promptState()).selected.live, 'plinth:live', 'selecting the default is saved');
    await page.selectOption('#prompt-select-live', custom.id);
    await page.waitForFunction((id) => document.querySelector('#prompt-select-live')?.value === id, custom.id);
    await page.waitForTimeout(250);
    eq((await promptState()).selected.live, custom.id, 'selecting the custom prompt is saved');

    // Close the Live sheet and open the Pi picker beside the mode controls.
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !document.querySelector('#dlg-live-personalize')?.open);
    await page.evaluate(() => { location.hash = '#/chat'; });
    await page.waitForSelector('#chat-part-pi input[data-pi-mode="pi"]', { timeout: 30000 });
    await page.evaluate(() => {
      const radio = document.querySelector('input[data-pi-mode="pi"]');
      radio.checked = true;
      radio.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await page.waitForSelector('#chat-part-pi #prompt-select-pi');
    await page.waitForFunction(() => !document.querySelector('#prompt-select-pi')?.disabled);
    await page.selectOption('#prompt-select-pi', custom.id);
    await page.waitForFunction((id) => document.querySelector('#prompt-select-pi')?.value === id, custom.id);
    await page.waitForTimeout(350);
    eq((await promptState()).selected.pi, custom.id, 'Pi has its own saved selection');
    const piLayout = await page.evaluate(() => {
      const sel = document.querySelector('#chat-part-pi #prompt-select-pi');
      const mode = document.querySelector('#chat-part-pi .chat-pi-mode');
      const r = sel?.closest('.prompt-picker-inline')?.getBoundingClientRect();
      const m = mode?.getBoundingClientRect();
      return { inline: !!sel?.closest('.chat-pi-mode .prompt-picker-inline'), sameRow: !!r && !!m && r.left >= m.left && r.top < m.bottom, text: document.querySelector('#chat-part-pi')?.innerText };
    });
    ok(piLayout.inline, 'the Pi prompt selector is beside the Pi mode controls');
    ok(piLayout.text.includes(lang === 'en' ? 'Prompt' : '提示词') && piLayout.text.includes(w.name), 'the Pi bar shows the prompt label and selected custom prompt');
    await shot('prompt-pi-picker-light');
    await theme('dark');
    await shot('prompt-pi-picker-dark');
    await theme('light');

    // The custom editor dialog opened from the Pi pencil: rename/edit/delete.
    await page.click('#chat-part-pi [data-action="prompt-edit"][data-mode="pi"]');
    await page.waitForFunction(() => document.querySelector('#dlg-prompt')?.open);
    dlg = await page.evaluate(() => {
      const d = document.querySelector('#dlg-prompt');
      return { title: d.querySelector('#prompt-dialog-title')?.textContent, name: d.querySelector('#prompt-name')?.value, prompt: d.querySelector('#prompt-prompt')?.value, del: !!d.querySelector('[data-action="prompt-delete"]'), save: !!d.querySelector('[data-action="prompt-save"]') };
    });
    eq(dlg.title, w.editTitle, 'custom dialog title');
    eq(dlg.name, w.name);
    eq(dlg.prompt, w.prompt);
    ok(dlg.del && dlg.save, 'a custom prompt can be saved or deleted');
    await shot('prompt-pi-edit-dialog-light');
    await theme('dark');
    await shot('prompt-pi-edit-dialog-dark');
    await theme('light');

    // Rename and edit, then delete the selected prompt: both modes fall back to their Plinth default.
    await page.fill('#dlg-prompt #prompt-name', `${w.name} 2`.slice(0, 100));
    await page.fill('#dlg-prompt #prompt-prompt', `${w.prompt} Edited.`);
    await page.click('#dlg-prompt [data-action="prompt-save"]');
    await page.waitForFunction(() => !document.querySelector('#dlg-prompt')?.open);
    await page.waitForFunction((name) => document.querySelector('#prompt-select-pi')?.selectedOptions?.[0]?.textContent === name, `${w.name} 2`.slice(0, 100));
    const edited = (await promptState()).custom.find((c) => c.id === custom.id);
    ok(edited && edited.name === `${w.name} 2`.slice(0, 100) && edited.prompt === `${w.prompt} Edited.`, 'rename and edit saved');
    await page.click('#chat-part-pi [data-action="prompt-edit"][data-mode="pi"]');
    await page.waitForFunction(() => document.querySelector('#dlg-prompt')?.open);
    await page.click('#dlg-prompt [data-action="prompt-delete"]');
    await page.waitForFunction(() => !document.querySelector('#dlg-prompt')?.open);
    await page.waitForFunction(() => document.querySelector('#prompt-select-pi')?.value === 'plinth:pi');
    const after = await promptState();
    eq(after.custom.length, 0, 'the custom prompt is deleted');
    eq(after.selected.pi, 'plinth:pi', 'Pi falls back to its Plinth default');
    eq(after.selected.live, 'plinth:live', 'Live also falls back to its Plinth default');

    const logs = app.logs.filter((l) => /\[pageerror\]|\[error\]/.test(l));
    ok(logs.length === 0, `no page errors: ${logs.join('\n')}`);
    console.log(JSON.stringify({ lang, checks, shots: ['live-picker', 'live-default-dialog', 'pi-picker', 'pi-edit-dialog'] }));
  } finally {
    await app.close();
  }
}
console.log(`ok: ${checks} checks, ${shots.length} screenshots in ${out}`);
