// The assistants and the phrases, as the backend keeps them (`chats_assistants`). An assistant is a template: what it has is copied into a
// conversation when it is chosen, so a later change of it changes no conversation. No markup in here.
//
// The backend takes and gives all of it at once. A save that fails leaves everything as it was; who asked for it keeps the draft and says so.
import { api } from '../../api.js';
import { S } from '../../store.js';
import { t } from '../../i18n.js';

/** The one that is always there: a conversation without an assistant. */
export const PLAIN = 'plain';
/** So many of those that were used last are offered for a new conversation. */
const RECENT = 4;

/** `state` is `unknown` until the first answer, then `ready` or `failed`. `damaged` is where a file that could not be read was put. */
export const lib = { state: 'unknown', default: PLAIN, assistants: [], snippets: [], damaged: null, error: null };
let tell = () => {};
/** chats.js redraws the page; it is told here because the two would import each other otherwise. */
export const onChange = (fn) => { tell = fn; };

let asked = null;
export function ensure() {
  return asked ||= (async () => {
    try { const all = await api.chatsAssistants(); Object.assign(lib, take(all), { state: 'ready', damaged: all.damaged || null, error: null }); }
    catch (error) { Object.assign(lib, { state: 'failed', error }); }
    tell();
  })();
}
export function again() { asked = null; return ensure(); }
const take = (all) => ({ default: all.default, assistants: all.assistants || [], snippets: all.snippets || [] });

const savedListeners = new Set();
/** Called after a successful whole-library save, so other views of the shared file (the Live/Pi prompt pickers) refresh. */
export const onSaved = (fn) => { savedListeners.add(fn); return () => savedListeners.delete(fn); };

let last = Promise.resolve();
/** Changes a copy of everything and saves it. One save after the other, each with what the one before has made. The current
 *  library is read first so a change written elsewhere (Live/Pi custom prompts) is merged rather than overwritten by a stale
 *  whole-library copy. Fails as the command does. */
export function save(change) {
  const run = last.then(async () => {
    const { default: usual, assistants, snippets } = take(await api.chatsAssistants());
    const next = structuredClone({ default: usual, assistants, snippets });
    change(next);
    Object.assign(lib, take(await api.chatsSaveAssistants(next)));
    for (const fn of savedListeners) { try { fn(); } catch { /* a listener is only a refresh */ } }
    tell();
  });
  last = run.catch(() => {});
  return run;
}

export const find = (id) => lib.assistants.find((a) => a.id === id) || null;
export const nameOf = (a) => a.name?.trim() || t(a.id === PLAIN ? 'chats.just_chat' : 'chats.unnamed_assistant');
/** What a conversation gets from it. */
export const templateOf = (a) => ({ ...(a.system_prompt?.trim() ? { system_prompt: a.system_prompt } : {}), params: { ...a.params }, assistant: { id: a.id, name: a.name } });
/** What a new conversation begins with: a template, or null while nobody knows. */
export const usual = () => find(lib.default);

/** The ones used last, without the plain one. Only their ids are remembered, among what the page remembers in the settings. */
export const recent = () => (S.settings?.chat_assistants || []).filter((id) => id !== PLAIN).map(find).filter(Boolean).slice(0, RECENT);
export function remember(id) {
  if (id === PLAIN) return;
  const ids = [id, ...(S.settings?.chat_assistants || []).filter((x) => x !== id)].slice(0, 12);
  S.settings = { ...S.settings, chat_assistants: ids };
  api.setSettings({ chat_assistants: ids }).catch(() => {});
}

/* ---------- phrases ---------- */

export const snippetName = (s) => s.title?.trim() || s.text.trim().split('\n')[0].slice(0, 60);
/** The word after a slash that is being typed at `at`, or null. The slash is the first character or comes after a space, so an address or
 *  a date is left alone. */
export function slashAt(text, at) {
  const m = /(?:^|\s)\/([^\s/]*)$/.exec(text.slice(0, at));
  return m ? { from: at - m[1].length - 1, word: m[1] } : null;
}
/** The phrases for a word: those whose title begins with it, then those that have it in the title, then in the text. */
export function matching(word) {
  const w = word.toLowerCase(), rank = (s) => { const title = snippetName(s).toLowerCase(); return title.startsWith(w) ? 0 : title.includes(w) ? 1 : s.text.toLowerCase().includes(w) ? 2 : 3; };
  return lib.snippets.map((s) => [rank(s), s]).filter(([r]) => r < 3).sort(([a], [b]) => a - b).map(([, s]) => s);
}
