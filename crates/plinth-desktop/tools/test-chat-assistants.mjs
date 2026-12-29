// The assistants and the phrases: what a conversation gets from one, that a save which fails changes nothing and loses nothing, and when a
// slash opens the phrases. The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. Looks, the keyboard and the pictures:
// tools/proof-chat-assistants.mjs.
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import { chatPage, gate } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act } = h;
const assistants = await h.load('screens/chat/assistants.js'), targets = await h.load('screens/chat/targets.js'), piComp = await h.load('pi-component.js');
const TRANSLATE = { id: 't', name: 'Translate', system_prompt: 'Translate {text} to English.', params: { temperature: 0.3 }, cover: 'tide' };
const CODE = { id: 'c', name: 'Code', system_prompt: 'Write code.', params: { thinking: true }, cover: 'orbit' };
const PLAIN = { id: 'plain', name: '', system_prompt: '', params: {}, cover: 'dawn' };
beforeEach(async () => {
  fake.reset();
  piComp.reset();
  fake.library = { default: 'plain', assistants: structuredClone([PLAIN, TRANSLATE, CODE]), snippets: [{ id: 's', title: 'Short', text: 'Be brief, {name}.' }] };
  S.settings = {};
  await assistants.again();
  chats.start();
  Object.assign(S.chat, { draft: '', attachments: [], pick: null });
  chats.dropSettings(S.chat);
  await settle();
});
const button = (id) => ({ dataset: { id } });
const dialog = () => $('#dlg-assistants') ?? h.root.querySelector('#dlg-assistants');
const type = (id, value) => { const n = dialog().querySelector(id); n.value = value; chat.onInput({ target: n }); };

test('a new conversation begins with the default one, or with the one that is chosen, and has a copy', async () => {
  await h.say('one');
  assert.deepEqual(h.calls('chats_create')[0].settings, { params: {}, assistant: { id: 'plain', name: '' } });
  fake.end(S.chat.cid);
  await act('chats-new');
  await act('assistant-use', button('t'));
  assert.ok($('#chat-part-head').textContent.includes('Has a system prompt'));
  await h.say('two');
  const cid = S.chat.cid, want = { system_prompt: 'Translate {text} to English.', params: { temperature: 0.3 }, assistant: { id: 't', name: 'Translate' } };
  assert.deepEqual(h.calls('chats_create')[1].settings, want);
  fake.end(cid);
  await assistants.save((all) => { Object.assign(all.assistants[1], { system_prompt: 'New.', name: 'Other' }); });
  await settle();
  assert.deepEqual(fake.conversations.get(cid).settings, want, 'a change of the assistant changes no conversation');
  await act('assistant-again');
  assert.equal(fake.conversations.get(cid).settings.system_prompt, 'New.', 'until it is taken once more');
  await assistants.save((all) => { all.default = 'c'; });
  await act('chats-new');
  assert.equal(chats.settingsOf(S.chat).assistant.id, 'c');
  assert.deepEqual(assistants.recent().map((a) => a.id), ['t'], 'chosen by hand, not by default');
});

test('another assistant in the middle replaces everything, and a prompt that was typed can be brought back', async () => {
  const mine = { system_prompt: 'Typed by hand.', params: { top_k: 5 } }, c = await h.open([['q', 'a']], { settings: mine });
  await act('assistant-use', button('c'));
  assert.deepEqual(c.settings, { system_prompt: 'Write code.', params: { thinking: true }, assistant: { id: 'c', name: 'Code' } });
  assert.match($('#chat-undos').textContent, /Changed to 'Code'/);
  await chats.undos.at(-1).undo();
  assert.deepEqual(c.settings, mine);
  await act('assistant-use', button('c'));
  await chats.undos.at(-1).undo();
  const n = chats.undos.length;
  await h.open([['q', 'a']], { settings: assistants.templateOf(TRANSLATE) });
  await act('assistant-use', button('c'));
  assert.equal(chats.undos.length, n, 'nothing is lost when it was the prompt of an assistant');
});

test('a save that fails says so, changes nothing, and keeps the draft, also when the window is closed', async () => {
  await act('assistants-open');
  await act('assistant-edit', button('t'));
  type('#assistant-system_prompt', 'A long new prompt.');
  type('#assistant-temperature', '1');
  fake.fail.chats_save_assistants = 'chat_store_disk_full';
  await act('assistant-save', dialog().querySelector('[data-action="assistant-save"]'));
  assert.match(dialog().textContent, /Not saved\. What was there is unchanged/);
  assert.equal(dialog().querySelector('#assistant-system_prompt').value, 'A long new prompt.');
  assert.deepEqual(fake.library.assistants[1], TRANSLATE);
  assert.deepEqual(assistants.find('t'), TRANSLATE);
  await act('assistants-open');
  assert.match(dialog().textContent, /Unsaved changes/);
  await act('assistant-edit', button('t'));
  assert.equal(dialog().querySelector('#assistant-system_prompt').value, 'A long new prompt.');
  // something else that is saved meanwhile does not take it away
  await assistants.save((all) => { all.default = 'c'; });
  await settle();
  assert.equal(dialog().querySelector('#assistant-temperature').value, '1');
  await act('assistant-save', dialog().querySelector('[data-action="assistant-save"]'));
  assert.deepEqual(fake.library.assistants[1], { ...TRANSLATE, system_prompt: 'A long new prompt.', params: { temperature: 1 } });
  assert.equal(fake.library.default, 'c');
  assert.doesNotMatch(dialog().textContent, /Unsaved changes/);
});

test('what cannot be used is said under its field, and nothing is saved', async () => {
  await act('assistants-open');
  await act('assistant-new');
  type('#assistant-top_k', 'x');
  const n = h.calls('chats_save_assistants').length;
  await act('assistant-save', dialog().querySelector('[data-action="assistant-save"]'));
  assert.equal(h.calls('chats_save_assistants').length, n);
  assert.match(dialog().querySelector('#assistant-wrong-name').textContent, /name/);
  assert.match(dialog().querySelector('#assistant-wrong-top_k').textContent, /number/);
  type('#assistant-name', 'Mine');
  type('#assistant-top_k', '');
  await act('assistant-save', dialog().querySelector('[data-action="assistant-save"]'));
  assert.deepEqual([fake.library.assistants.at(-1).name, fake.library.assistants.at(-1).params], ['Mine', {}]);
});

test('one that is deleted comes back to its place, also as the default; a copy is another one', async () => {
  await assistants.save((all) => { all.default = 't'; });
  await act('assistants-open');
  await act('assistant-delete', button('t'));
  assert.deepEqual([fake.library.default, fake.library.assistants.map((a) => a.id)], ['plain', ['plain', 'c']]);
  await act('assistant-default', button('c'));
  await act('assistant-delete', button('c'));
  await act('library-undo');
  assert.deepEqual([fake.library.default, fake.library.assistants.map((a) => a.id)], ['c', ['plain', 'c']]);
  assert.equal(dialog().querySelector('[data-action="assistant-delete"][data-id="plain"]'), null, 'the plain one stays');
  await act('assistant-copy', button('c'));
  const [, first, second] = fake.library.assistants;
  assert.deepEqual({ ...second, id: 'c', name: 'Code' }, first);
  assert.notEqual(second.id, first.id);
});

test('two saves come one after the other, each with what the one before made', async () => {
  const g = gate();
  fake.hold.chats_save_assistants = g.wait;
  const one = assistants.save((all) => { all.default = 'c'; }), two = assistants.save((all) => { all.snippets.push({ id: 'n', title: '', text: 'x' }); });
  g.open();
  await Promise.all([one, two]);
  assert.deepEqual([fake.library.default, fake.library.snippets.length], ['c', 2]);
});

test('a slash opens the phrases at the beginning or after a space only', () => {
  const at = (text) => assistants.slashAt(text, text.length);
  assert.deepEqual(at('/'), { from: 0, word: '' });
  assert.deepEqual(at('hello /br'), { from: 6, word: 'br' });
  assert.deepEqual(at('a\n/x'), { from: 2, word: 'x' });
  for (const text of ['https://', 'https://a.b/c', '1/2', 'and/or', '/a b', '/etc/', '//', '']) assert.equal(at(text), null, text);
  assert.deepEqual(assistants.slashAt('/ab cd', 2), { from: 0, word: 'a' }, 'what counts is before the cursor');
  assert.deepEqual(assistants.matching('BRIEF').map((s) => s.id), ['s']);
  assistants.lib.snippets.push({ id: 'x', title: 'Brief', text: '' }, { id: 'y', title: 'Not brief', text: '' });
  assert.deepEqual(assistants.matching('brief').map((s) => s.id), ['x', 'y', 's'], 'the title before the text');
});

test('the first page shows the assistant that is chosen, and the examples only without one', async () => {
  const page = () => $('.chat-empty').textContent;
  assert.match(page(), /Say something.*Introduce yourself/s);
  await assistants.save((all) => { all.assistants[1].system_prompt = 'First line.\nSecond line.'; });
  await act('assistant-use', button('t'));
  assert.match(page(), /Translate\s*First line\./);
  assert.doesNotMatch(page(), /Second line|Say something|Introduce yourself|Enter sends/);
  await act('assistant-use', button('plain'));
  assert.match(page(), /Introduce yourself/);
});

test('a conversation keeps its model when that of the assistant does not run, and it is said; nothing is started', async () => {
  const c = await h.open([['q', 'a']]), before = structuredClone(c.target);
  const said = () => document.querySelector('#toasts').textContent;
  await assistants.save((all) => { all.assistants[1].model = { kind: 'local', model: 'org/Other-9B' }; all.assistants[2].model = { kind: 'local', model: before.model }; });
  await act('assistant-use', button('c'));
  assert.doesNotMatch(said(), /is not running/, 'the one it has');
  await act('assistant-use', button('t'));
  assert.match(said(), /Other-9B, meant for 'Translate', is not running\. The current model stays/);
  assert.deepEqual([c.target, c.settings.assistant.id, h.calls('instance_start').length + h.calls('prepare_run').length], [before, 't', 0]);
});

test('the way back after another assistant is gone once the options were saved again', async () => {
  const c = await h.open([['q', 'a']], { settings: { system_prompt: 'Typed by hand.', params: {} } });
  await act('assistant-use', button('c'));
  const entry = chats.undos.at(-1);
  assert.match($('#chat-undos').textContent, /Changed to 'Code'/);
  await chats.configure(S.chat, { ...chats.settingsOf(S.chat), params: { temperature: 0.8 } });
  await settle();
  assert.equal(chats.undos.includes(entry), false);
  assert.doesNotMatch($('#chat-undos').textContent, /Changed to 'Code'/);
  assert.deepEqual(c.settings.params, { temperature: 0.8 });
});

test('it stays while the options could not be saved', async () => {
  const c = await h.open([['q', 'a']], { settings: { system_prompt: 'Typed by hand.', params: {} } });
  await act('assistant-use', button('c'));
  const entry = chats.undos.at(-1);
  fake.fail.chats_set_settings = 'chat_store_disk_full';
  await chats.configure(S.chat, { ...chats.settingsOf(S.chat), params: { temperature: 0.8 } });
  await settle();
  assert.ok(S.chat.settingsError && chats.undos.includes(entry));
  await entry.undo();
  assert.deepEqual([c.settings, S.chat.settingsError], [{ system_prompt: 'Typed by hand.', params: {} }, null]);
});

test('deleting one that is gone deletes no other, and the place is looked up when it is saved', async () => {
  const ids = () => [fake.library.default, ...fake.library.assistants.map((a) => a.id)];
  await act('assistants-open');
  const n = h.calls('chats_save_assistants').length;
  await act('assistant-delete', button('nobody'));
  await act('phrase-delete', button('nobody'));
  assert.deepEqual([ids(), fake.library.snippets.length, h.calls('chats_save_assistants').length], [['plain', 'plain', 't', 'c'], 1, n]);
  // another save is on its way and moves everything
  const g = gate();
  fake.hold.chats_save_assistants = g.wait;
  const first = assistants.save((all) => { all.assistants.splice(1, 0, { ...CODE, id: 'new' }); });
  const second = chat.actions['assistant-delete'](button('t'));
  g.open();
  await Promise.all([first, second]);
  await settle();
  assert.deepEqual(ids(), ['plain', 'plain', 'new', 'c']);
  await act('library-undo');
  assert.deepEqual(ids(), ['plain', 'plain', 'new', 't', 'c']);
});

test('a default that was deleted and comes back does not replace one that was chosen since', async () => {
  await assistants.save((all) => { all.default = 't'; });
  await act('assistants-open');
  await act('assistant-delete', button('t'));
  await act('assistant-default', button('c'));
  await act('library-undo');
  assert.deepEqual([fake.library.default, fake.library.assistants.map((a) => a.id)], ['c', ['plain', 't', 'c']]);
});

/** What the last message really went out with: the model, the assistant, the prompt and the parameters. */
function wentOut() {
  const sent = h.calls('chats_send').at(-1), made = h.calls('chats_create').at(-1), c = fake.conversations.get(sent.id);
  assert.deepEqual(c.settings, made.settings);
  return [c.target.model, c.settings.assistant.id, c.settings.system_prompt, c.settings.params];
}
const T = ['r/m.gguf', 't', TRANSLATE.system_prompt, TRANSLATE.params], C = ['cloud-code', 'c', CODE.system_prompt, CODE.params];
const FILE = { name: 'a.txt', mime: 'text/plain', size: 2, kind: 'text', url: 'data:text/plain;base64,aGk=' };
/** Translate runs on this PC and is the default; Code is for the service. */
const twoModels = async () => {
  fake.service = { baseUrl: 'https://h.example/v1', model: 'gpt', keyRef: 'k' };
  await targets.readService();
  await assistants.save((all) => { all.assistants[1].model = { kind: 'local', model: 'r/m.gguf' }; all.assistants[2].model = { kind: 'service', host: 'h.example', model: 'cloud-code' }; all.default = 't'; });
  await settle();
  assert.equal(targets.targetOf(S.chat).model, 'r/m.gguf');
};
const otherDefault = async () => { await assistants.save((all) => { all.default = 'c'; }); await settle(); };
const press = async () => { void chat.actions['chat-send']($('#chat-send')); await settle(); };

test('a draft with words goes out as it was begun, also when another assistant becomes the default', async () => {
  await twoModels();
  h.type('hello');
  await otherDefault();
  assert.equal(chats.settingsOf(S.chat).assistant.id, 't', 'the page shows it too');
  await press();
  assert.deepEqual(wentOut(), T);
});

test('so does a draft with only a file', async () => {
  await twoModels();
  S.chat.attachments = [FILE];
  chats.changed();
  await settle();
  await otherDefault();
  await press();
  assert.deepEqual(wentOut(), T);
});

test('a new conversation that nobody has touched takes all of the new default, its model too', async () => {
  await twoModels();
  await otherDefault();
  assert.deepEqual([chats.settingsOf(S.chat).assistant.id, targets.targetOf(S.chat).model], ['c', 'cloud-code']);
  await h.say('hello');
  assert.deepEqual(wentOut(), C);
  // a draft that was emptied follows again
  await act('chats-new');
  h.type('x');
  h.type('');
  await assistants.save((all) => { all.default = 't'; });
  await h.say('hello');
  assert.deepEqual(wentOut(), T);
});

test('a model or an assistant that was picked by hand stays, whatever becomes the default', async () => {
  await twoModels();
  targets.pickService(S.chat, 'by-hand');
  await settle();
  await otherDefault();
  await h.say('hello');
  assert.deepEqual(wentOut(), ['by-hand', ...T.slice(1)]);
  // an assistant without a model of its own keeps the one that was shown
  await assistants.save((all) => { all.default = 't'; delete all.assistants[2].model; });
  await act('chats-new');
  assert.equal(targets.targetOf(S.chat).model, 'r/m.gguf');
  await act('assistant-use', button('c'));
  await assistants.save((all) => { all.default = 'plain'; all.assistants[0].model = { kind: 'service', host: 'h.example', model: 'cloud-plain' }; });
  await settle();
  await h.say('hello');
  assert.deepEqual(wentOut(), ['r/m.gguf', ...C.slice(1)]);
});


test('two assistant choices keep Pi mode and workspace, and ordinary chat gets neither field', async () => {
  const pi = await h.open([['q', 'a']], { settings: { params: {}, assistant: { id: 'plain', name: '' }, mode: 'pi', workspace: 'C:/synthetic/ws' } });
  await act('assistant-use', button('t'));
  await settle();
  assert.deepEqual([pi.settings.mode, pi.settings.workspace, pi.settings.assistant.id], ['pi', 'C:/synthetic/ws', 't']);
  await act('assistant-use', button('c'));
  await settle();
  assert.deepEqual([pi.settings.mode, pi.settings.workspace, pi.settings.assistant.id], ['pi', 'C:/synthetic/ws', 'c'], 'the second choice keeps mode/workspace too');
  assert.deepEqual([fake.conversations.get(pi.id).settings.mode, fake.conversations.get(pi.id).settings.workspace], ['pi', 'C:/synthetic/ws']);

  const ordinary = await h.open([['q', 'a']], { settings: { params: {}, assistant: { id: 'plain', name: '' } } });
  await act('assistant-use', button('t'));
  await settle();
  for (const settings of [ordinary.settings, fake.conversations.get(ordinary.id).settings, chats.settingsOf(S.chat)]) {
    assert.equal(Object.hasOwn(settings, 'mode'), false, JSON.stringify(settings));
    assert.equal(Object.hasOwn(settings, 'workspace'), false, JSON.stringify(settings));
  }
  assert.equal(ordinary.settings.assistant.id, 't');
});

test('a conversation not created yet keeps mode and workspace chosen before two assistant choices', async () => {
  fake.piInstalled = true;
  S.instance = { ...S.instance, ctx: 8192 };
  await act('chats-new');
  await chats.configure(S.chat, { ...chats.settingsOf(S.chat), mode: 'pi', workspace: 'C:/synthetic/ws' });
  await settle();
  await act('assistant-use', button('t'));
  await act('assistant-use', button('c'));
  assert.deepEqual([S.chat.settings.mode, S.chat.settings.workspace, S.chat.settings.assistant.id], ['pi', 'C:/synthetic/ws', 'c']);
  await h.say('hello');
  const created = h.calls('chats_create').at(-1).settings;
  assert.deepEqual([created.mode, created.workspace, created.assistant.id], ['pi', 'C:/synthetic/ws', 'c']);
  fake.end(S.chat.cid);
});

test('a new ordinary conversation choosing an assistant does not grow mode or workspace', async () => {
  await act('chats-new');
  await act('assistant-use', button('t'));
  assert.equal(Object.hasOwn(S.chat.settings, 'mode'), false, JSON.stringify(S.chat.settings));
  assert.equal(Object.hasOwn(S.chat.settings, 'workspace'), false, JSON.stringify(S.chat.settings));
  await h.say('hello');
  const created = h.calls('chats_create').at(-1).settings;
  assert.equal(Object.hasOwn(created, 'mode'), false, JSON.stringify(created));
  assert.equal(Object.hasOwn(created, 'workspace'), false, JSON.stringify(created));
  fake.end(S.chat.cid);
});
