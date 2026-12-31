// Pi Agent full access (YOLO): three permission levels, the first-use warning dialog (zh/en) with the opt-in checkbox
// defaulting off, the persistent full-access badge near the composer, switching back, busy refusal, the local
// new-conversation default, and that imported conversations never bring full access.
// Run: node --test tools/test-chat-pi-full.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, beforeEach, test } from 'node:test';
import { chatPage, MODEL, TARGET } from './chat-harness.mjs';

const h = await chatPage();
const { S, chat, chats, i18n, fake, $, settle, act } = h;
const pi = await h.load('screens/chat/pi.js');
const piComp = await h.load('pi-component.js');

const PI_MODEL = { ...MODEL, ctx: 8192 };
const WS = 'C:\\Synthetic\\Project Folder';
let patches = [];

beforeEach(async () => {
  fake.reset();
  delete fake.pi_component_status;
  delete fake.pi_component_install;
  delete fake.pi_component_uninstall;
  piComp.reset();
  for (const u of chats.undos.splice(0)) clearTimeout(u.timer);
  chats.list.items.length = chats.temporary.length = 0;
  Object.assign(chats.list, { next: null, loading: false, loaded: false, error: null });
  Object.assign(chats.search, { query: '', items: [], next: null, loading: false, error: null });
  Object.assign(chats.store, { status: null, asking: null, seen: new Set() });
  chats.live.clear();
  i18n.setLanguage('en');
  S.instance = { ...PI_MODEL };
  S.settings = { data_dir: 'C:\\PlinthData', pi_full_default: false, pi_full_ack: false };
  patches = [];
  h.commands.settings_set = (req) => { patches.push(req.patch); S.settings = { ...S.settings, ...req.patch }; return S.settings; };
  document.querySelector('#dlg-pi-full')?.remove();
  chats.start();
  Object.assign(S.chat, {
    draft: '', attachments: [], queue: [], error: null, temporary: false, editing: null, busy: false, sending: false,
    compacting: null, unsaved: null, doing: null, attachError: null, queueDraining: false, gone: false,
  });
  chat.render();
  await settle();
});

const panel = () => $('#chat-part-pi-panel');
const part = () => $('#chat-part-pi');
const savedSettings = () => h.calls('chats_set_settings').at(-1);
const readyPi = async (settings = {}) => {
  fake.piInstalled = true;
  const c = await h.open([['q', 'a']], { target: TARGET, settings: { mode: 'pi', params: {}, workspace: WS, ...settings } });
  await settle();
  await settle();
  return c;
};
const radio = (value) => panel().querySelector(`[data-pi-permission="${value}"]`);
const choose = async (value) => {
  const input = radio(value);
  assert.ok(input, `permission radio ${value}`);
  input.checked = true;
  chat.onChange({ target: input });
  await settle();
  await settle();
};

test('default is ask, selecting full access first shows the warning dialog with an unchecked opt-in, cancel keeps ask and confirm enables full with the badge', async () => {
  const c = await readyPi();
  assert.equal(pi.permissionOf(c), 'ask');
  assert.equal(radio('ask').checked, true);
  assert.equal(radio('read_only').checked, false);
  assert.equal(radio('full').checked, false);
  assert.equal($('#chat-part-dest .chat-full-badge'), null);

  // Selecting full the first time opens the explanation; nothing is saved until confirmed.
  await choose('full');
  const dlg = document.querySelector('#dlg-pi-full');
  assert.ok(dlg && dlg.innerHTML.includes('pi-full-confirm'), 'the full-access explanation dialog opened');
  const text = dlg.textContent;
  assert.match(text, /Turn on full access/i);
  assert.match(text, /Change or delete any file/i);
  assert.match(text, /Run any command/i);
  assert.match(text, /network/i);
  assert.match(text, /not a sandbox/i);
  assert.match(text, /can still be undone/i);
  assert.match(text, /cannot be undone/i);
  assert.match(text, /Text in the repository/i);
  assert.equal(dlg.querySelector('#pi-full-default-check').checked, false, 'new-conversation opt-in is unchecked by default');
  assert.equal(h.calls('chats_set_settings').filter((x) => x.settings?.pi_permission === 'full').length, 0, 'nothing saved before confirmation');

  // Cancel keeps ask and closes the dialog.
  await act('pi-full-cancel');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, undefined, 'cancelled full access leaves the conversation on ask');
  assert.equal(radio('ask').checked, true, 'the ask radio comes back after cancel');
  assert.equal($('#chat-part-dest .chat-full-badge'), null);

  // Chinese explanation says the same required points.
  i18n.setLanguage('zh-CN');
  chats.changed();
  await settle();
  await choose('full');
  const zhDlg = document.querySelector('#dlg-pi-full');
  assert.ok(zhDlg && zhDlg.textContent.includes('启用完全访问'));
  assert.match(zhDlg.textContent, /改、删任何文件/);
  assert.match(zhDlg.textContent, /运行任何命令/);
  assert.match(zhDlg.textContent, /访问网络|联网/);
  assert.match(zhDlg.textContent, /这不是沙箱/);
  assert.match(zhDlg.textContent, /仍可撤销/);
  assert.match(zhDlg.textContent, /撤不回/);
  assert.match(zhDlg.textContent, /仓库里的文字/);
  assert.equal(zhDlg.querySelector('#pi-full-default-check').checked, false);
  await act('pi-full-cancel');
  i18n.setLanguage('en');
  chats.changed();
  await settle();

  // Select full again, tick the opt-in and confirm.
  await choose('full');
  const dlg2 = document.querySelector('#dlg-pi-full');
  const check = dlg2.querySelector('#pi-full-default-check');
  check.checked = true;
  chat.onChange({ target: check });
  await act('pi-full-confirm');
  await settle();
  await settle();
  assert.equal(savedSettings().settings.pi_permission, 'full');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'full');
  assert.deepEqual(patches.at(-1), { pi_full_default: true, pi_full_ack: true });
  assert.equal(S.settings.pi_full_default, true);
  assert.equal(radio('full').checked, true);
  assert.equal(panel().querySelector('#chat-pi-full-default').checked, true, 'the same permission settings show the opt-in can be cancelled');
  const badge = $('#chat-part-dest .chat-full-badge');
  assert.ok(badge, 'the persistent full-access badge is near the composer');
  assert.match(badge.textContent, /Full access/i);
  assert.match(badge.textContent, /Switch to Ask every time/i);
  assert.equal(document.querySelector('#dlg-pi-full')?.getAttribute('open'), null, 'dialog closed after confirm');
});

test('switching back from full is immediate, the opt-in can be cancelled in the permission settings, and busy switching is refused', async () => {
  const c = await readyPi({ pi_permission: 'full' });
  S.settings = { data_dir: 'C:\\PlinthData', pi_full_default: true, pi_full_ack: true };
  chats.changed();
  await settle();
  assert.ok($('#chat-part-dest .chat-full-badge'), 'full access badge shown near the composer');
  assert.equal(panel().querySelector('#chat-pi-full-default').checked, true);

  // Badge click returns to ask immediately and removes the badge.
  await act('pi-full-exit');
  await settle();
  assert.equal(savedSettings().settings.pi_permission, 'ask');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'ask');
  assert.equal($('#chat-part-dest .chat-full-badge'), null);
  assert.equal(radio('ask').checked, true);

  // Opt-in can be cancelled in the same permission settings; new blank conversations then default to ask.
  const box = panel().querySelector('#chat-pi-full-default');
  assert.ok(box, 'the permission settings carry the new-conversation checkbox');
  box.checked = false;
  chat.onChange({ target: box });
  await settle();
  await settle();
  assert.deepEqual(patches.at(-1), { pi_full_default: false });
  assert.equal(S.settings.pi_full_default, false);
  assert.equal(panel().querySelector('#chat-pi-full-default').checked, false);
  assert.equal(pi.permissionOf(chats.blank()), 'ask');
  // Turning it on again without a warning (already acknowledged) is visible on blank conversations.
  const box2 = panel().querySelector('#chat-pi-full-default');
  box2.checked = true;
  chat.onChange({ target: box2 });
  await settle();
  await settle();
  assert.deepEqual(patches.at(-1), { pi_full_default: true });
  assert.equal(pi.permissionOf(chats.blank()), 'full');
  assert.equal(document.querySelector('#dlg-pi-full')?.innerHTML, undefined, 'no warning again after acknowledgement');

  // Full again (no warning once acknowledged), then busy: switching away is refused and the badge stays.
  await choose('full');
  await settle();
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'full');
  await h.say('busy');
  const id = S.chat.cid;
  fake.delta(id, '');
  await settle();
  const countBefore = h.calls('chats_set_settings').length;
  await act('pi-full-exit');
  await settle();
  assert.equal(h.calls('chats_set_settings').length, countBefore, 'busy badge click does not switch');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, 'full');
  assert.ok($('#chat-part-dest .chat-full-badge'), 'badge remains while busy');
  assert.equal(radio('ask').disabled, true, 'permission radios are disabled while busy');
  fake.end(id, 'done');
  await settle();
});

test('ticking the new-conversation option opens the warning and unchecking it there keeps the default off', async () => {
  const c = await readyPi();
  const box = panel().querySelector('#chat-pi-full-default');
  assert.ok(box);
  box.checked = true;
  chat.onChange({ target: box });
  await settle();
  const dlg = document.querySelector('#dlg-pi-full');
  assert.ok(dlg && dlg.innerHTML.includes('pi-full-confirm'), 'explanation opened for the opt-in checkbox');
  const check = dlg.querySelector('#pi-full-default-check');
  assert.equal(check.checked, true, 'reflects the checkbox just ticked');
  check.checked = false;
  await act('pi-full-confirm');
  await settle();
  assert.deepEqual(patches.at(-1), { pi_full_default: false, pi_full_ack: true });
  assert.equal(S.settings.pi_full_default, false, 'the unchecked value in the dialog is honoured');
  assert.equal(fake.conversations.get(c.id).settings.pi_permission, undefined, 'current conversation stays on ask');
  assert.equal(panel().querySelector('#chat-pi-full-default').checked, false);
  assert.equal(pi.permissionOf(chats.blank()), 'ask');
});

test('a new Pi conversation keeps the resolved full-access default and badge during its first running turn', async () => {
  S.settings = { data_dir: 'C:\\PlinthData', pi_full_default: true, pi_full_ack: true };
  fake.piInstalled = true;
  fake.piFullDefault = true;
  await act('chats-new');
  await settle();
  assert.equal(await pi.setMode(S.chat, 'pi'), true);
  await settle();
  h.type('hello with full default');
  await act('chat-send');
  await settle();
  const id = S.chat.cid;
  assert.ok(id != null, 'the new conversation was created');
  assert.ok(fake.running.size > 0, 'the first turn is still running');
  assert.equal(fake.conversations.get(id).settings.pi_permission, 'full');
  assert.equal(pi.permissionOf(S.chat), 'full', 'the page keeps the backend-resolved default permission during the first turn');
  assert.ok($('#chat-part-dest .chat-full-badge'), 'the full-access badge is visible while the first turn runs');
  fake.end(id, 'done');
  await settle();
});

test('every full-access bilingual string exists, names the risk and never claims full access is a sandbox', () => {
  const keys = [
    'chats.pi_perm_full', 'chats.pi_perm_full_desc', 'chats.pi_rule_full', 'chats.pi_full_default',
    'chats.pi_full_risk', 'chats.pi_rule_sandbox', 'chats.pi_full_dialog_title', 'chats.pi_full_dialog_intro',
    'chats.pi_full_point_files', 'chats.pi_full_point_commands', 'chats.pi_full_point_not_sandbox',
    'chats.pi_full_point_undo', 'chats.pi_full_point_injection', 'chats.pi_full_confirm',
    'chats.pi_full_default_confirm', 'chats.pi_full_badge_title', 'chats.pi_full_badge_switch',
    'chats.pi_full_badge_aria', 'chats.pi_full_default_failed',
  ];
  for (const lang of ['en', 'zh-CN']) {
    i18n.setLanguage(lang);
    for (const key of keys) {
      const text = i18n.t(key, { shell: 'powershell' });
      assert.ok(text && text.length > 1, `${lang} ${key}`);
    }
  }
  i18n.setLanguage('en');
  assert.match(i18n.t('chats.pi_perm_full'), /Full access/);
  assert.match(i18n.t('chats.pi_rule_sandbox'), /not a sandbox/i);
  assert.match(i18n.t('chats.pi_full_risk'), /cannot be undone/i);
  assert.match(i18n.t('chats.pi_perm_full_desc'), /without asking/i);
  assert.match(i18n.t('chats.pi_full_point_files'), /outside the working folder/i);
  assert.match(i18n.t('chats.pi_full_point_commands'), /network/i);
  assert.match(i18n.t('chats.pi_full_point_not_sandbox'), /not a sandbox/i);
  assert.match(i18n.t('chats.pi_full_point_undo'), /cannot be undone/i);
  assert.match(i18n.t('chats.pi_full_point_injection'), /repository/i);
  i18n.setLanguage('zh-CN');
  assert.match(i18n.t('chats.pi_perm_full'), /完全访问/);
  assert.match(i18n.t('chats.pi_rule_sandbox'), /这不是沙箱/);
  assert.match(i18n.t('chats.pi_full_point_files'), /工作目录以外/);
  assert.match(i18n.t('chats.pi_full_point_commands'), /访问网络|联网/);
  assert.match(i18n.t('chats.pi_full_point_not_sandbox'), /这不是沙箱/);
  assert.match(i18n.t('chats.pi_full_point_undo'), /撤不回/);
  assert.match(i18n.t('chats.pi_full_point_injection'), /仓库/);
  i18n.setLanguage('en');
  const en = JSON.parse(readFileSync(new URL('../ui/i18n/en.json', import.meta.url), 'utf8'));
  const zh = JSON.parse(readFileSync(new URL('../ui/i18n/zh-CN.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(en).sort(), Object.keys(zh).sort());
  assert.equal(fake.piFullDefault, false, 'the fake new-conversation default stays off unless opted in');
});
