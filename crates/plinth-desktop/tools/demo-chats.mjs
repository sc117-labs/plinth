// The saved conversations for the scripts that drive the built app with the mock backend, which has no `chats_*` commands: puts
// fake-chats.mjs behind the page that is open, and writes a short answer to every question. Call it before the chat page is shown.
import { FakeChats } from './fake-chats.mjs';

const WORDS = { en: ['A local model', ' runs on your own computer.', ' What you write', ' stays here.'], zh: ['本地模型', '在你自己的电脑上运行，', '你写的内容', '都留在这里。'] };

export async function demoChats(page, pause = 300) {
  await page.evaluate(`window.FakeChats = ${FakeChats}; null`); // as a script of the debugger: the page itself may not evaluate text
  await page.evaluate(({ words, pause }) => (async () => {
    const { S, chatEvents } = await import('/js/store.js');
    const events = { 'chat://delta': 'delta', 'chats://saved': 'saved', 'chats://compact': 'compact' };
    const fake = window.fakeChats = new window.FakeChats({ emit: (name, p) => chatEvents[events[name]](structuredClone(p)), instance: () => S.instance });
    const core = window.__TAURI__.core, invoke = core.invoke.bind(core);
    const answer = async (id) => {
      const list = words[document.documentElement.lang.startsWith('zh') ? 'zh' : 'en'], { request } = fake.running.get(id);
      for (const w of list) { await new Promise((r) => setTimeout(r, pause)); if (fake.running.get(id)?.request !== request) return; fake.delta(id, w); }
      fake.end(id);
    };
    // the functions of Tauri cannot be replaced one by one
    window.__TAURI__.core = { ...core, invoke: async (cmd, args) => {
      if (!fake.handles(cmd)) return invoke(cmd, args);
      const out = await fake.handle(cmd, args.req);
      if (['chats_send', 'chats_edit', 'chats_regenerate', 'chats_continue'].includes(cmd)) void answer(args.req.id);
      return out;
    } };
  })(), { words: WORDS, pause });
}
