// The options of a conversation: what is in the panel, when it is saved, and that nothing goes out with other options than the page shows.
// The real chat page on mini-dom.mjs with the backend of fake-chats.mjs. Looks and the keyboard: tools/proof-chat-options.mjs.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { beforeEach, test } from 'node:test';
import { chatPage, gate } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, fake, $, settle, act } = h;
beforeEach(async () => { fake.reset(); S.settings = {}; chats.start(); chats.dropSettings(S.chat); await settle(); });

const panel = () => act('chat-options', $('#chat-settings'));
const field = (name) => $('#chat-options').querySelector(`#chat-option-${name}`);
const put = async (name, text) => { field(name).value = text; chat.onChange({ target: field(name) }); await settle(); };
const think = async (value) => { const all = $('#chat-options').querySelectorAll('[data-option="thinking"]'), f = all.find((x) => (x.getAttribute('value') ?? '') === value); all.forEach((x) => { x.checked = x === f; }); Object.assign(f, { value, type: 'radio' }); chat.onChange({ target: f }); await settle(); };
const saved = () => h.calls('chats_set_settings').map((r) => r.settings);
const why = () => $('#chat-why')?.textContent ?? '';

test('what is filled in is saved as it is left, an emptied field is gone, and what else is in there stays', async () => {
  const c = await h.open([['q', 'a']], { settings: { params: {}, assistant: { id: 'x', name: 'X' } } });
  await panel();
  assert.deepEqual(['system_prompt', 'temperature', 'top_p', 'top_k', 'min_p', 'max_tokens'].map((n) => field(n).value ?? ''), ['', '', '', '', '', '']);
  assert.equal(field('temperature').getAttribute('placeholder'), 'Default');
  await put('system_prompt', 'Say {name} in {{braces}}.\n');
  await put('temperature', '0,7');
  await put('top_k', '40');
  await put('max_tokens', '2000000');
  await think('off');
  assert.deepEqual(c.settings, { assistant: { id: 'x', name: 'X' }, system_prompt: 'Say {name} in {{braces}}.\n', params: { temperature: 0.7, top_k: 40, max_tokens: 2000000, thinking: false } });
  await think('on');
  assert.equal(c.settings.params.thinking, true);
  for (const name of ['system_prompt', 'temperature', 'top_k', 'max_tokens']) await put(name, ' ');
  await think('');
  assert.deepEqual(c.settings, { params: {}, assistant: { id: 'x', name: 'X' } });
  const n = saved().length;
  await put('top_p', '');
  assert.equal(saved().length, n, 'what is not changed is not saved');
});

test('what is no number is not saved and says so, and any number is for the engine to judge', async () => {
  await h.open([['q', 'a']]);
  await panel();
  for (const [name, text] of [['temperature', 'warm'], ['top_k', '1.5'], ['max_tokens', '0'], ['max_tokens', 'Infinity']]) {
    await put(name, text);
    assert.equal(field(name).getAttribute('aria-invalid'), 'true', `${name} ${text}`);
    assert.equal(field(name).value, text, 'and it is left as it was typed');
  }
  assert.deepEqual(saved(), []);
  for (const [name, text] of [['temperature', '9'], ['top_k', '-1'], ['top_p', '0'], ['max_tokens', '1']]) { await put(name, text); assert.equal(field(name).getAttribute('aria-invalid'), null); }
  assert.deepEqual(saved().at(-1), { params: { temperature: 9, top_k: -1, top_p: 0, max_tokens: 1 } });
});

test('a new conversation is made with its options, and another one does not have them', async () => {
  await panel();
  await put('max_tokens', '300');
  await put('system_prompt', 'Be brief.');
  assert.ok($('#chat-part-head').textContent.includes('Has a system prompt'));
  await h.say('first');
  assert.deepEqual(h.calls('chats_create')[0].settings, { system_prompt: 'Be brief.', params: { max_tokens: 300 }, assistant: { id: 'plain', name: '' } });
  assert.deepEqual(saved(), []);
  fake.end(S.chat.cid);
  await act('chats-new');
  assert.equal($('#chat-part-head').textContent.includes('Has a system prompt'), false);
});

test('a message waits for the options that are being saved, and goes with them', async () => {
  const c = await h.open([['q', 'a']]), g = gate();
  await panel();
  fake.hold.chats_set_settings = g.wait;
  await put('temperature', '1');
  await h.say('next');
  assert.equal(h.calls('chats_send').length, 0);
  g.open();
  await settle();
  assert.deepEqual([h.calls('chats_send').length, c.settings], [1, { params: { temperature: 1 } }]);
});

test('options that are changed while a press waits stop it, and the words stay', async () => {
  await h.open([['q', 'a']]);
  const g = gate(), slow = gate();
  await panel();
  fake.hold.chats_get = g.wait;
  void chats.load(S.chat);
  await h.say('next');
  fake.hold.chats_set_settings = slow.wait;
  await put('system_prompt', 'New.');
  g.open();
  await settle();
  slow.open();
  await settle();
  // either it went with the new prompt or not at all
  if (h.calls('chats_send').length) assert.equal(fake.calls.findIndex(([x]) => x === 'chats_send') > fake.calls.findIndex(([x]) => x === 'chats_set_settings'), true);
  else assert.equal($('#chat-in').value, 'next');
});

test('options that cannot be saved stay, nothing is sent, and one can try again or give them up', async () => {
  for (const drop of [false, true]) {
    const c = await h.open([['q', 'a']]);
    await panel();
    fake.fail.chats_set_settings = 'chat_store_disk_full';
    await put('system_prompt', 'Be brief.');
    assert.equal(field('system_prompt').value, 'Be brief.');
    assert.match($('#chat-options').textContent, /not saved yet/);
    assert.equal(why(), '', 'it is said in one place: in the panel while that is open');
    h.fire('toggle', $('#chat-options'), { newState: 'closed' });
    await settle();
    assert.match(why(), /not saved yet/);
    const n = h.calls('chats_send').length;
    await h.say('next');
    await chats.again(S.chat);
    assert.deepEqual([h.calls('chats_send').length, h.calls('chats_regenerate').length], [n, 0]);
    assert.equal($('#chat-in').value, 'next');
    // it is still there after another conversation was looked at
    const other = fake.seed({ title: 'T', turns: [['q', 'a']], target: c.target });
    await chats.open(other.id);
    await chats.open(c.id);
    await settle();
    assert.match(why(), /not saved yet/);
    await act(drop ? 'chat-options-drop' : 'chat-options-retry');
    assert.equal(why(), '');
    assert.deepEqual(c.settings, drop ? {} : { system_prompt: 'Be brief.', params: {} });
    await act('chat-send');
    assert.equal(h.calls('chats_send').length, n + 1);
    fake.end(c.id);
    await settle();
  }
});

test('a copy has the same options, and an imported prompt is seen', async () => {
  const c = await h.open([['q', 'a']], { settings: { system_prompt: 'Be brief.', params: { top_p: 0.5 } } });
  await act('chats-fork', { dataset: { id: String([...c.messages.values()].at(-1).id) } });
  assert.notEqual(S.chat.cid, c.id);
  assert.deepEqual(chats.settingsOf(S.chat), c.settings);
  assert.ok($('#chat-part-head').textContent.includes('Has a system prompt'));
});

test('a conversation from before goes on with what every chat had, and has it for itself with the first change', async () => {
  S.settings = { chat: { max_tokens: 300, thinking: false } };
  const c = await h.open([['q', 'a']]);
  await panel();
  assert.equal(field('max_tokens').value, '300');
  await put('temperature', '1');
  assert.deepEqual(c.settings, { params: { max_tokens: 300, thinking: false, temperature: 1 } });
  await put('max_tokens', '');
  assert.deepEqual(c.settings, { params: { thinking: false, temperature: 1 } });
  assert.equal(h.commands.settings_set, undefined);
});

test('a request that is refused leads to the options', async () => {
  for (const code of ['chat_engine_refused', 'chat_service_refused']) {
    const c = await h.open([['q', 'a']]);
    await h.say('next');
    fake.end(c.id, 'failed', { error: { code, params: { status: 400, said: 'min_p is not supported', host: 'x' } } });
    await settle();
    assert.ok($('#chat-part-notes').querySelector('[data-action="chat-options"]'), code);
  }
});

test('the context counts the system message that the backend really sends: the prompt, the line after it, and the notes', async () => {
  const rust = readFileSync(new URL('../src/real/chats/own.rs', import.meta.url), 'utf8'), line = /const NOTES: &str = "(.*)";/.exec(rust)[1];
  assert.ok(rust.includes('format!("{prompt}\\n\\n{NOTES}\\n{notes}")'), 'its parts are put together as here');
  const prompt = ' Translate 中文. \n', notes = 'What was said.', c = fake.seed({ title: 'T', turns: [['one', 'a'], ['two', 'b']], settings: { system_prompt: prompt, params: {} }, target: { kind: 'local', model: 'r/m.gguf', instance_alias: 'm' } });
  // as compact.rs counts: three ASCII characters or one other are a token, and 16 for each message
  const tokens = (text) => 16 + Math.ceil([...text].reduce((n, ch) => n + (ch.charCodeAt(0) < 128 ? 1 : 3), 0) / 3), rest = tokens('two') + tokens('b');
  const used = () => Number(/≈([\d,]+)/.exec($('#chat-space').textContent)[1].replaceAll(',', ''));
  await chats.open(c.id);
  await settle();
  assert.equal(used(), tokens(prompt) + tokens('one') + tokens('a') + rest);
  c.summaries.push({ covers_to: [...c.messages.keys()][1], content: notes, model: 'm', created_at: 1 });
  await chats.load(S.chat);
  await settle();
  assert.equal(used(), tokens(`${prompt}\n\n${line}\n${notes}`) + rest);
});

test('a field that holds no number says what goes out meanwhile, and that is what goes out', async () => {
  const c = await h.open([['q', 'a']], { settings: { params: { temperature: 0.7 } } }), said = (name) => $('#chat-options').querySelector(`#chat-option-wrong-${name}`).textContent;
  await panel();
  await put('temperature', 'warm');
  await put('top_k', 'x');
  assert.match(said('temperature'), /Enter a number\. For now 0\.7 is used/);
  assert.match(said('top_k'), /For now it is not sent/);
  await h.say('next');
  assert.equal(h.calls('chats_send').length, 1, 'it is not held back');
  assert.deepEqual([c.settings, saved()], [{ params: { temperature: 0.7 } }, []]);
});

test('what is wrong in a field stays with this conversation, and is gone when the panel is opened again', async () => {
  const other = fake.seed({ title: 'T', turns: [['q', 'a']], settings: { params: { temperature: 0.2 } } }), c = await h.open([['q', 'a']], { settings: { params: { temperature: 0.7 } } });
  for (const [id, want] of [[other.id, '0.2'], [c.id, '0.7']]) {
    await panel();
    await put('temperature', 'warm');
    await chats.open(id);
    await settle();
    await panel();
    assert.deepEqual([field('temperature').value, field('temperature').getAttribute('aria-invalid'), $('#chat-options').querySelector('#chat-option-wrong-temperature').textContent], [want, null, '']);
  }
});

test('a whole number that is too large for the engine is said at its field, and never saved', async () => {
  const c = await h.open([['q', 'a']], { settings: { params: { max_tokens: 900 } } }), said = (name) => $('#chat-options').querySelector(`#chat-option-wrong-${name}`).textContent;
  await panel();
  await put('max_tokens', '2147483648');
  await put('top_k', '99999999999');
  assert.match(said('max_tokens'), /^The number is too large\. For now 900 is used$/);
  assert.match(said('top_k'), /The number is too large\. For now it is not sent/);
  assert.deepEqual([c.settings.params, saved()], [{ max_tokens: 900 }, []]);
  await put('max_tokens', '2147483647');
  assert.deepEqual([c.settings.params, said('max_tokens')], [{ max_tokens: 2147483647 }, '']);
});

test('a list that arrives after the conversation was opened leaves its options alone', async () => {
  const mine = { system_prompt: 'Keep me.', params: { top_k: 5 } }, c = fake.seed({ title: 'T', turns: [['q', 'a']], settings: mine });
  const g = gate();
  fake.hold.chats_list = g.wait;
  Object.assign(chats.list, { items: [], next: null, loaded: false, loading: false });
  const list = chats.more();
  await chats.open(c.id);
  await settle();
  g.open();
  await list;
  await settle();
  assert.ok($('#chat-part-head').textContent.includes('Has a system prompt'));
  await panel();
  await put('temperature', '0.7');
  assert.deepEqual(c.settings, { ...mine, params: { top_k: 5, temperature: 0.7 } });
});

test('while a conversation is read its options are unknown, not empty: none can be saved, and no assistant chosen', async () => {
  const mine = { system_prompt: 'Keep me.', params: { top_k: 5 } }, assistants = await h.load('screens/chat/assistants.js');
  const c = fake.seed({ title: 'T', turns: [['q', 'a']], settings: mine }), row = fake.row(c);
  await assistants.save((all) => { all.assistants.push({ id: 'z', name: 'Z', system_prompt: 'Other.', params: {}, cover: 'dawn' }); });
  Object.assign(chats.list, { items: [row], loaded: true });
  const early = async (what) => {
    const g = gate();
    fake.hold.chats_get = g.wait;
    const opened = chats.open(c.id);
    await settle();
    await what();
    delete fake.hold.chats_get;
    g.open();
    await opened;
    await settle();
    assert.deepEqual([c.settings, saved(), chats.settingsOf(S.chat)], [mine, [], mine]);
  };
  await early(async () => {
    await panel();
    assert.ok(field('temperature').disabled || field('temperature').hasAttribute?.('disabled'));
    await put('temperature', '0.7');
    void act('assistant-use', { dataset: { id: 'z' } });
    void chats.configure(S.chat, { params: { temperature: 0.7 } });
    await settle();
  });
  // so it is after a deleted one came back
  await chats.remove(c.id);
  const undo = chats.undos.at(-1), g = gate();
  fake.hold.chats_get = g.wait;
  const back = undo.undo();
  await settle();
  void act('assistant-use', { dataset: { id: 'z' } });
  await settle();
  delete fake.hold.chats_get;
  g.open();
  await back;
  await settle();
  assert.deepEqual([fake.conversations.get(c.id).settings, saved()], [mine, []]);
  await panel();
  await put('temperature', '0.7');
  assert.deepEqual(fake.conversations.get(c.id).settings, { ...mine, params: { top_k: 5, temperature: 0.7 } });
});

test('a list that arrives before the conversation it has is read is taken as well', async () => {
  const mine = { system_prompt: 'Keep me.', params: {} }, c = fake.seed({ title: 'T', turns: [['q', 'a']], settings: mine }), g = gate();
  fake.hold.chats_get = g.wait;
  Object.assign(chats.list, { items: [], next: null, loaded: false, loading: false, error: null });
  const opened = chats.open(c.id);
  await chats.more();
  assert.deepEqual([chats.list.error, chats.list.items.map((x) => x.id)], [null, [c.id]]);
  g.open();
  await opened;
  await settle();
  assert.deepEqual(chats.settingsOf(S.chat), mine);
});

test('the context line and warning count the last tool round, while the reply figures keep the totals', async () => {
  const prev = S.instance;
  try {
    S.instance = { ...prev, ctx: 2048 };
    const usage = { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135, last_prompt_tokens: 900, last_total_tokens: 928 };
    const c = fake.seed({ title: 'T', turns: [['q', 'a', { usage }]], target: { kind: 'local', model: 'r/m.gguf', instance_alias: 'm' } });
    await chats.open(c.id);
    await settle();
    const space = $('#chat-space').textContent;
    assert.ok(space.includes('928'), space);
    assert.ok(space.includes('1120'), space);
    assert.equal(space.includes('2035') || space.includes('2,035'), false, space);
    assert.equal(space.includes('The next turn may not fit.'), false, space);
    const figures = $('.reply-stats').textContent;
    assert.ok(figures.includes('2035'), figures);
    assert.ok(figures.includes('135'), figures);
    // the last round had only a prompt: the page estimates that round and never falls back to the sums
    const partial = fake.seed({ title: 'P', turns: [['q', 'a'.repeat(84), { usage: { prompt_tokens: 1900, total_tokens: 2035, completion_tokens: 135, last_prompt_tokens: 900, last_total_tokens: null } }]], target: { kind: 'local', model: 'r/m.gguf', instance_alias: 'm' } });
    await chats.open(partial.id);
    await settle();
    const pspace = $('#chat-space').textContent;
    assert.ok(pspace.includes('944'), pspace);
    assert.ok(pspace.includes('1104'), pspace);
    assert.equal(pspace.includes('2035') || pspace.includes('2,035'), false, pspace);
    assert.equal(pspace.includes('The next turn may not fit.'), false, pspace);
  } finally { S.instance = prev; }
});
