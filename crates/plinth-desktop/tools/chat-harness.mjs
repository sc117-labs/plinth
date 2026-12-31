// The real chat page on the small DOM of mini-dom.mjs, with the saved conversations of fake-chats.mjs behind it.
// For the node tests: `const h = await chatPage()`.
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { FakeChats } from './fake-chats.mjs';
import { installDom } from './mini-dom.mjs';

export const ui = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'ui');
export const MODEL = { state: 'running', name: 'm', repo: 'r', file: 'm.gguf', library_id: 'r/m.gguf', alias: 'm', pid: 1, started_ms: 1, ctx: 4096 };
export const TARGET = { kind: 'local', model: 'r/m.gguf', instance_alias: 'm' };

export async function chatPage() {
  const { root, flush, fire } = installDom('<section data-view="chat"></section><div id="toasts"></div><dialog id="dlg-info"><h2 id="di-t"></h2><div id="di-body"></div><div id="di-foot"></div></dialog><dialog id="dlg-assistants"></dialog>');
  const listeners = {};
  /** What the other commands answer. A test may replace one. */
  const commands = { chat_capabilities: () => ({ model: 'm', vision: true }) };
  const fake = new FakeChats({ emit: (name, p) => listeners[name](structuredClone(p)), instance: () => page.S.instance });
  globalThis.__TAURI__ = {
    core: { invoke: async (cmd, args) => (fake.handles(cmd) ? fake.handle(cmd, args.req) : commands[cmd]?.(args.req) ?? {}) },
    event: { listen: async (name, fn) => { listeners[name] = (payload) => fn({ payload }); } },
  };
  const dir = mkdtempSync(path.join(os.tmpdir(), 'plinth-chat-page-'));
  after(() => rmSync(dir, { recursive: true, force: true }));
  cpSync(path.join(ui, 'js'), dir, { recursive: true });
  writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
  const load = (f) => import(pathToFileURL(path.join(dir, f)).href);
  const { S, wire, subscribe } = await load('store.js');
  const page = { S };
  S.instance = { ...MODEL };
  // The hardware profile a real Windows backend answers: the tools menu asks it whether keys can be kept safely.
  S.hw = { gpus: [], os: 'Windows 11' };
  const chat = await load('screens/chat.js'), chats = await load('screens/chat/chats.js');
  const i18n = await load('i18n.js');
  i18n.setCatalogs(Object.fromEntries(['en', 'zh-CN'].map((l) => [l, JSON.parse(readFileSync(path.join(ui, 'i18n', `${l}.json`), 'utf8'))])));
  i18n.setLanguage('en');
  await wire();
  subscribe((what) => chat.update(what));
  const view = root.querySelector('[data-view=chat]');
  const $ = (sel) => view.querySelector(sel);
  /** Lets every answer that is ready arrive, and draws. */
  const settle = async () => { for (let i = 0; i < 12; i++) await new Promise((r) => setImmediate(r)); flush(); };
  const act = async (name, node) => { const done = chat.actions[name](node ?? view.querySelector(`[data-action="${name}"]`)); await settle(); return done; };
  return {
    S, chat, chats, i18n, fake, commands, load, root, view, $, flush, fire, settle, act,
    /** Sends one backend event to the page's listeners (for example asr://partial). */
    event(name, payload) { listeners[name]?.(structuredClone(payload)); },
    /** An open conversation: `turns` are [question, answer] pairs. */
    async open(turns = [], more = {}) {
      const c = fake.seed({ title: 'T', target: TARGET, turns, ...more });
      await chats.open(c.id);
      await settle();
      return c;
    },
    /** Types into the composer and presses Send, without waiting for the answer. */
    type(text) { $('#chat-in').value = text; chat.onInput({ target: $('#chat-in') }); },
    async say(text) { this.type(text); void chat.actions['chat-send']($('#chat-send')); await settle(); },
    /** The words of the messages on the page, from top to bottom. */
    texts: () => $('#chat-list').children.map((n) => (n.querySelector('.md') ?? n.querySelector('.msg p'))?.textContent).filter((x) => x != null),
    rows: () => $('#chat-rows').children.map((n) => n.querySelector('h2')?.textContent ?? n.querySelector('.chat-row-title')?.textContent ?? n.textContent),
    calls: (cmd) => fake.calls.filter(([c]) => c === cmd).map(([, req]) => req),
  };
}
/** A promise and what settles it, to hold a command back with `fake.hold`. */
export function gate() {
  let open;
  const wait = new Promise((r) => { open = r; });
  return { wait, open };
}
