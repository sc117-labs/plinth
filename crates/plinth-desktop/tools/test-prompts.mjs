// The prompt picker and its editor dialog on the small DOM: the shared selector beside Pi mode controls, the
// view-only Plinth default with Copy, creating/renaming/deleting custom prompts, deletion falling back to the
// default, the selection applying to the mode, and the short over-limit message only when the prompt is too long.
// Run: node --test tools/test-prompts.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { chatPage, TARGET } from './chat-harness.mjs';

const desktop = path.join(path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1')), '..');
const en = JSON.parse(readFileSync(path.join(desktop, 'ui/i18n/en.json'), 'utf8'));
const zh = JSON.parse(readFileSync(path.join(desktop, 'ui/i18n/zh-CN.json'), 'utf8'));
const css = readFileSync(path.join(desktop, 'ui/css/chat.css'), 'utf8');

function makeBackend() {
  const D = {
    max: 4000,
    defaults: {
      live: { id: 'plinth:live', prompt: 'Default Live Plinth Pilot persona.' },
      pi: { id: 'plinth:pi', prompt: 'Default Pi Agent Plinth persona.' },
    },
    custom: [{ id: 'pirate', name: 'Pirate', prompt: 'Talk like a pirate.' }],
    selected: { live: 'plinth:live', pi: 'pirate' },
  };
  let n = 1;
  const clone = () => structuredClone(D);
  return {
    D,
    handlers: {
      prompts_get: () => clone(),
      prompts_select: (req) => {
        assert.ok(['live', 'pi'].includes(req.mode));
        const known = req.id === D.defaults[req.mode].id || D.custom.some((c) => c.id === req.id);
        if (!known) throw JSON.stringify({ code: 'chat_not_found', params: {} });
        D.selected[req.mode] = req.id;
        return clone();
      },
      prompts_save: (req) => {
        const name = String(req.name || '').trim();
        const prompt = String(req.prompt || '');
        if (!name || !prompt.trim()) throw JSON.stringify({ code: 'chat_prompt_invalid', params: {} });
        if ([...prompt].length > D.max) throw JSON.stringify({ code: 'chat_prompt_too_long', params: { max: D.max } });
        const existing = req.id ? D.custom.find((c) => c.id === req.id) : null;
        if (req.id && !existing) throw JSON.stringify({ code: 'chat_not_found', params: {} });
        let id = req.id;
        if (!id) {
          id = `prompt-${n++}`;
          D.custom.push({ id, name, prompt });
        } else {
          existing.name = name;
          existing.prompt = prompt;
        }
        return { ...clone(), saved_id: id };
      },
      prompts_delete: (req) => {
        const at = D.custom.findIndex((c) => c.id === req.id);
        if (at < 0) throw JSON.stringify({ code: 'chat_not_found', params: {} });
        D.custom.splice(at, 1);
        for (const mode of ['live', 'pi']) if (D.selected[mode] === req.id) delete D.selected[mode];
        if (!D.selected.live) D.selected.live = D.defaults.live.id;
        if (!D.selected.pi) D.selected.pi = D.defaults.pi.id;
        return clone();
      },
    },
  };
}

const input = (dialog, id, value) => {
  const field = dialog.querySelector(id);
  assert.ok(field, `field ${id}`);
  field.value = value;
  dialog.dispatchEvent({ type: 'input', target: field });
};

test('prompt picker markup, default/custom selection and the small editor dialog', async () => {
  const h = await chatPage();
  const backend = makeBackend();
  Object.assign(h.commands, backend.handlers);
  // The real prompts_save/prompts_delete mutate the same assistants file chat_assistants reads.
  const realSave = backend.handlers.prompts_save;
  h.commands.prompts_save = (req) => {
    const out = realSave(req);
    const item = out.custom.find((x) => x.id === out.saved_id);
    const at = h.fake.library.assistants.findIndex((a) => a.id === item.id);
    const saved = { id: item.id, name: item.name, system_prompt: item.prompt, params: {}, cover: 'dawn' };
    if (at >= 0) h.fake.library.assistants[at] = saved; else h.fake.library.assistants.push(saved);
    return out;
  };
  const realDelete = backend.handlers.prompts_delete;
  h.commands.prompts_delete = (req) => {
    const out = realDelete(req);
    h.fake.library.assistants = h.fake.library.assistants.filter((a) => a.id !== req.id);
    return out;
  };
  const prompts = await h.load('prompts.js');
  const assistants = await h.load('screens/chat/assistants.js');
  h.fake.piInstalled = true;
  const c = await h.open([['q', 'a']], { target: TARGET });
  const piRadio = h.$('#chat-part-pi input[data-pi-mode="pi"]');
  assert.ok(piRadio, 'Pi mode switch is on the chat page');
  piRadio.checked = true;
  h.chat.onChange({ target: piRadio });
  await h.settle();
  await prompts.ensure();
  await h.settle();

  // One framed select + pencil beside the Pi mode controls, with the mode's own default and New prompt.
  const sel = () => h.$('#chat-part-pi #prompt-select-pi');
  assert.ok(sel(), 'Pi selector is rendered in the mode bar');
  assert.ok(sel().closest('.prompt-frame'), 'the select and pencil share one framed control');
  assert.ok(h.$('#chat-part-pi [data-action="prompt-edit"][data-mode="pi"]'), 'pencil opens the editor');
  const values = () => sel().querySelectorAll('option').map((o) => [o.value, o.textContent]);
  assert.deepEqual(values(), [['plinth:pi', 'Plinth default'], ['pirate', 'Pirate'], ['__new__', 'New prompt…']]);
  assert.equal(sel().value, 'pirate', 'the selected custom prompt is shown');
  assert.ok(sel().querySelectorAll('option').some((o) => o.getAttribute('selected') !== null && o.value === 'pirate'));

  // Live's picker now lives in the Personalize sheet; Live settings no longer carries it.
  const liveSettings = readFileSync(path.join(desktop, 'ui/js/live/settings.js'), 'utf8');
  const livePersonalize = readFileSync(path.join(desktop, 'ui/js/live/personalize.js'), 'utf8');
  assert.ok(!liveSettings.includes('promptPickerHtml') && !liveSettings.includes('live-prompt-section'), 'the Live settings sheet has no prompt picker');
  assert.ok(liveSettings.includes('export function settingsBody') && !liveSettings.slice(liveSettings.indexOf('export function settingsBody')).includes('live-avatar-setting'));
  assert.ok(livePersonalize.includes("promptPickerHtml('live')"), 'the Live prompt picker sits in Personalize');
  assert.ok(livePersonalize.includes('id="live-prompt-section"'));
  assert.ok(livePersonalize.indexOf('live-appearance-section') < livePersonalize.indexOf('live-prompt-section'), 'appearance comes before the prompt picker');
  assert.ok(css.includes('.prompt-frame') && /.prompt-frame {[^}]*border:/.test(css));
  // The pencil has a visible surface at rest and the select matches the 36px controls beside it (Edge geometry).
  assert.match(css, /\.prompt-edit \{[^}]*background: var\(--color-chip\)/);
  assert.match(css, /\.prompt-select \{[^}]*height: var\(--layout-control-h-sm\)[^}]*align-self: center/);

  // Selecting another option saves the mode's selection; __new__ opens the blank editor without changing it.
  sel().value = 'plinth:pi';
  prompts.onChange({ target: sel() });
  await h.settle();
  assert.equal(backend.D.selected.pi, 'plinth:pi');
  assert.equal(sel().value, 'plinth:pi');

  sel().value = '__new__';
  prompts.onChange({ target: sel() });
  await h.settle();
  assert.equal(sel().value, 'plinth:pi', 'the select is restored while the new-prompt dialog is open');
  let dlg = globalThis.document.querySelector('#dlg-prompt');
  assert.ok(dlg?.open, 'the editor dialog opens');
  assert.equal(dlg.querySelector('#prompt-dialog-title').textContent, 'New prompt');
  assert.equal(dlg.querySelector('#prompt-name').hasAttribute('readonly'), false);
  assert.equal(dlg.querySelector('#prompt-prompt').hasAttribute('readonly'), false);
  assert.equal(dlg.querySelector('[data-action="prompt-delete"]'), null, 'a new prompt has nothing to delete');
  assert.equal(dlg.querySelector('#prompt-too-long').hidden, true, 'no length message while within bounds');
  assert.equal(dlg.querySelector('#prompt-too-long').textContent.trim(), '', 'no standing length hint');

  input(dlg, '#prompt-name', 'Captain');
  input(dlg, '#prompt-prompt', 'Talk like a calm captain.');
  await prompts.actions['prompt-save']();
  await h.settle();
  assert.equal(dlg.open, false, 'saving closes the dialog');
  const saved = backend.D.custom.find((x) => x.name === 'Captain');
  assert.ok(saved && saved.prompt === 'Talk like a calm captain.');
  assert.equal(backend.D.selected.pi, saved.id, 'the new custom prompt becomes this mode’s selection');
  assert.equal(sel().value, saved.id);

  // Pencil opens the selected custom prompt for rename/edit/delete.
  await prompts.actions['prompt-edit']({ dataset: { mode: 'pi' } });
  await h.settle();
  dlg = globalThis.document.querySelector('#dlg-prompt');
  assert.equal(dlg.querySelector('#prompt-dialog-title').textContent, 'Edit prompt');
  assert.equal(dlg.querySelector('#prompt-name').value, 'Captain');
  assert.equal(dlg.querySelector('#prompt-prompt').value, 'Talk like a calm captain.');
  assert.ok(dlg.querySelector('[data-action="prompt-delete"]'), 'custom prompt can be deleted');
  input(dlg, '#prompt-name', 'Admiral');
  input(dlg, '#prompt-prompt', 'Talk like an admiral.');
  await prompts.actions['prompt-save']();
  await h.settle();
  assert.equal(backend.D.custom.find((x) => x.id === saved.id).name, 'Admiral');
  assert.equal(sel().querySelectorAll('option').find((o) => o.value === saved.id).textContent, 'Admiral');

  // Over the limit: a short message appears only when over, and Save is disabled; exactly the limit is fine.
  sel().value = '__new__';
  prompts.onChange({ target: sel() });
  await h.settle();
  dlg = globalThis.document.querySelector('#dlg-prompt');
  input(dlg, '#prompt-name', 'Long');
  input(dlg, '#prompt-prompt', 'x'.repeat(4001));
  assert.equal(dlg.querySelector('#prompt-too-long').hidden, false);
  assert.equal(dlg.querySelector('#prompt-too-long').textContent, 'Up to 4000 characters');
  assert.equal(dlg.querySelector('#prompt-save').disabled, true);
  input(dlg, '#prompt-prompt', 'x'.repeat(4000));
  assert.equal(dlg.querySelector('#prompt-too-long').hidden, true);
  assert.equal(dlg.querySelector('#prompt-too-long').textContent, '');
  assert.equal(dlg.querySelector('#prompt-save').disabled, false);
  await prompts.actions['prompt-close']();
  await h.settle();
  assert.equal(dlg.open, false);

  // Deleting the selected prompt falls back to that mode's Plinth default.
  await prompts.actions['prompt-edit']({ dataset: { mode: 'pi' } });
  await h.settle();
  await prompts.actions['prompt-delete']();
  await h.settle();
  assert.equal(backend.D.custom.some((x) => x.id === saved.id), false);
  assert.equal(assistants.lib.assistants.some((a) => a.id === saved.id), false, 'the Chat assistants cache is refreshed after deleting');
  assert.equal(backend.D.selected.pi, 'plinth:pi');
  assert.equal(sel().value, 'plinth:pi');
  assert.equal(globalThis.document.querySelector('#dlg-prompt').open, false);

  // The Plinth default is view-only and can be copied into a new custom prompt.
  await prompts.actions['prompt-edit']({ dataset: { mode: 'pi' } });
  await h.settle();
  dlg = globalThis.document.querySelector('#dlg-prompt');
  assert.equal(dlg.querySelector('#prompt-dialog-title').textContent, 'Plinth default prompt');
  assert.equal(dlg.querySelector('#prompt-name').hasAttribute('readonly'), true);
  assert.equal(dlg.querySelector('#prompt-prompt').hasAttribute('readonly'), true);
  assert.equal(dlg.querySelector('#prompt-name').value, 'Plinth default');
  assert.equal(dlg.querySelector('#prompt-prompt').value, 'Default Pi Agent Plinth persona.');
  assert.equal(dlg.querySelector('[data-action="prompt-delete"]'), null, 'the built-in default has no delete');
  assert.equal(dlg.querySelector('[data-action="prompt-save"]'), null, 'the built-in default has no save');
  assert.ok(dlg.querySelector('[data-action="prompt-copy"]'), 'copy action is offered');
  await prompts.actions['prompt-copy']();
  assert.equal(dlg.querySelector('#prompt-dialog-title').textContent, 'New prompt');
  assert.equal(dlg.querySelector('#prompt-name').hasAttribute('readonly'), false);
  assert.equal(dlg.querySelector('#prompt-prompt').hasAttribute('readonly'), false);
  assert.equal(dlg.querySelector('#prompt-name').value, 'Plinth default copy');
  assert.equal(dlg.querySelector('#prompt-prompt').value, 'Default Pi Agent Plinth persona.');
  input(dlg, '#prompt-name', 'My Pi');
  await prompts.actions['prompt-save']();
  await h.settle();
  assert.equal(backend.D.selected.pi, backend.D.custom.find((x) => x.name === 'My Pi').id);

  // Safari IME order: the final input is still composing; compositionend must commit the visible field values.
  sel().value = '__new__';
  prompts.onChange({ target: sel() });
  await h.settle();
  dlg = globalThis.document.querySelector('#dlg-prompt');
  const nameField = dlg.querySelector('#prompt-name');
  const promptField = dlg.querySelector('#prompt-prompt');
  nameField.value = '汉字名字';
  promptField.value = '用中文回答，保持简短。';
  dlg.dispatchEvent({ type: 'input', target: promptField, isComposing: true });
  assert.equal(prompts.dialogState().prompt, '', 'a composing input is not committed yet');
  dlg.dispatchEvent({ type: 'compositionend', target: promptField });
  assert.equal(prompts.dialogState().name, '汉字名字');
  assert.equal(prompts.dialogState().prompt, '用中文回答，保持简短。');
  await prompts.actions['prompt-save']();
  await h.settle();
  const ime = backend.D.custom.find((x) => x.name === '汉字名字');
  assert.ok(ime && ime.prompt === '用中文回答，保持简短。', 'Save submits the composed text');
});

test('Chat library saves merge with the shared file and refresh the Live/Pi pickers', async () => {
  const h = await chatPage();
  const stateFromFake = () => ({
    max: 4000,
    defaults: {
      live: { id: 'plinth:live', prompt: 'Default Live.' },
      pi: { id: 'plinth:pi', prompt: 'Default Pi.' },
    },
    custom: h.fake.library.assistants.filter((a) => a.id !== 'plain' && (a.system_prompt || '').trim()).map((a) => ({ id: a.id, name: a.name, prompt: a.system_prompt })),
    selected: { live: 'plinth:live', pi: 'plinth:pi' },
  });
  let gets = 0;
  h.commands.prompts_get = () => { gets += 1; return stateFromFake(); };
  h.commands.prompts_select = stateFromFake;
  const prompts = await h.load('prompts.js');
  const assistants = await h.load('screens/chat/assistants.js');
  await assistants.again();
  await prompts.ensure();
  await h.settle();
  assert.equal(prompts.P.custom.length, 0);

  // A prompt written elsewhere after Chat loaded its whole-library cache. Chat's cache is stale; its save must read the
  // current file first, keep the new prompt, and then refresh the prompt pickers with the saved result.
  h.fake.library.assistants.push({ id: 'ext', name: 'Written elsewhere', system_prompt: 'Keep me.', params: {}, cover: 'dawn' });
  assert.equal(assistants.lib.assistants.some((a) => a.id === 'ext'), false, 'the Chat cache is stale before the save');
  const getsBefore = gets;
  await assistants.save((all) => { all.snippets.push({ id: 'n', title: 'Hi', text: 'Hello' }); });
  await h.settle();
  assert.ok(h.fake.library.assistants.some((a) => a.id === 'ext' && a.system_prompt === 'Keep me.'), 'the fresh merge keeps the externally written prompt');
  assert.ok(h.fake.library.snippets.some((sn) => sn.id === 'n'), 'and applies the Chat save');
  assert.ok(gets > getsBefore, 'the picker state is refreshed after the Chat save');
  assert.equal(prompts.P.custom.find((c) => c.id === 'ext')?.prompt, 'Keep me.');

  // Editing that prompt through the Chat library refreshes the picker text too.
  await assistants.save((all) => {
    const a = all.assistants.find((x) => x.id === 'ext');
    a.name = 'Renamed in Chat';
    a.system_prompt = 'Edited in Chat.';
  });
  await h.settle();
  assert.equal(prompts.P.custom.find((c) => c.id === 'ext')?.name, 'Renamed in Chat');
  assert.equal(prompts.P.custom.find((c) => c.id === 'ext')?.prompt, 'Edited in Chat.');
});

test('a save or delete finishing late never closes a replacement editor or its draft', async () => {
  const h = await chatPage();
  const backend = makeBackend();
  Object.assign(h.commands, backend.handlers);
  const prompts = await h.load('prompts.js');
  await prompts.ensure();
  const dlg = globalThis.document.querySelector('dialog')?.id === 'dlg-prompt' ? globalThis.document.querySelector('#dlg-prompt') : null;
  let release;
  let wait = new Promise((r) => { release = r; });
  const baseSave = backend.handlers.prompts_save;
  let delay = true;
  h.commands.prompts_save = async (req) => {
    if (delay) { delay = false; await wait; }
    return baseSave(req);
  };
  await prompts.openEditor('pi', { kind: 'new' });
  let editor = globalThis.document.querySelector('#dlg-prompt');
  assert.ok(editor.open);
  input(editor, '#prompt-name', 'First');
  input(editor, '#prompt-prompt', 'First prompt.');
  const saving = prompts.actions['prompt-save']();
  await new Promise((r) => setImmediate(r));
  assert.equal(prompts.dialogState().busy, true, 'the first save is pending');
  // Dismiss and start a different prompt while the save is still in flight.
  prompts.actions['prompt-close']();
  await prompts.openEditor('pi', { kind: 'new' });
  editor = globalThis.document.querySelector('#dlg-prompt');
  assert.ok(editor.open);
  input(editor, '#prompt-name', 'Second');
  input(editor, '#prompt-prompt', 'Second prompt.');
  release();
  await saving;
  await h.settle();
  assert.equal(editor.open, true, 'the replacement editor stays open');
  assert.equal(editor.querySelector('#prompt-dialog-title').textContent, 'New prompt');
  assert.equal(editor.querySelector('#prompt-name').value, 'Second');
  assert.equal(editor.querySelector('#prompt-prompt').value, 'Second prompt.');
  assert.ok(backend.D.custom.some((x) => x.name === 'First'), 'the completed save still landed');
  assert.equal(backend.D.selected.pi, 'pirate', 'a late save does not hijack the selection');

  // Same for a pending delete: a replacement editor is not closed when the delete finishes late.
  const first = backend.D.custom.find((x) => x.name === 'First');
  const baseDelete = backend.handlers.prompts_delete;
  wait = new Promise((r) => { release = r; });
  delay = true;
  h.commands.prompts_delete = async (req) => {
    if (delay) { delay = false; await wait; }
    return baseDelete(req);
  };
  prompts.actions['prompt-close']();
  await prompts.openEditor('pi', { kind: 'edit', id: first.id });
  editor = globalThis.document.querySelector('#dlg-prompt');
  const deleting = prompts.actions['prompt-delete']();
  await new Promise((r) => setImmediate(r));
  prompts.actions['prompt-close']();
  await prompts.openEditor('pi', { kind: 'new' });
  input(editor, '#prompt-name', 'Third');
  input(editor, '#prompt-prompt', 'Third prompt.');
  release();
  await deleting;
  await h.settle();
  assert.equal(editor.open, true, 'the replacement editor stays open after the late delete');
  assert.equal(editor.querySelector('#prompt-name').value, 'Third');
  assert.equal(editor.querySelector('#prompt-prompt').value, 'Third prompt.');
  assert.equal(backend.D.custom.some((x) => x.id === first.id), false, 'the delete landed');
});

test('the prompt strings exist in both languages and the Chinese over-limit line has no full stop', () => {
  for (const key of [
    'chats.prompt', 'chats.prompt_default', 'chats.prompt_new_option', 'chats.prompt_edit', 'chats.prompt_new_title',
    'chats.prompt_default_title', 'chats.prompt_name', 'chats.prompt_name_placeholder', 'chats.prompt_text',
    'chats.prompt_text_placeholder', 'chats.prompt_too_long', 'chats.prompt_copy_default', 'chats.prompt_copy_name',
    'live.prompt_title', 'live.personalize', 'live.personalize_title', 'live.appearance_title', 'msg.chat_prompt_too_long.what', 'msg.chat_prompt_too_long.why',
    'msg.chat_prompt_invalid.what', 'msg.chat_prompt_invalid.why', 'msg.chat_prompt_builtin.what', 'msg.chat_prompt_builtin.why',
  ]) {
    assert.ok(en[key] && zh[key], `both languages have ${key}`);
  }
  assert.ok(!zh['chats.prompt_too_long'].endsWith('。'));
  assert.match(en['chats.prompt_too_long'], /\{max\}/);
  assert.match(zh['chats.prompt_too_long'], /\{max\}/);
  assert.ok(!('_' in en) || en._locale === 'en');
});
