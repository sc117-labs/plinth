// The parameters of a request as fields: for the options of a conversation (options.js) and for an assistant (library.js). A field that is
// empty is not sent. Whether a number can be used is for the engine or the service to say, for they differ.
import { esc } from '../../util.js';
import { t, ta } from '../../i18n.js';

/** The numbers, as [name in the settings, label]. */
const NUMBERS = [['temperature', 'chats.temperature'], ['top_p', 'chats.top_p'], ['top_k', 'chats.top_k'], ['min_p', 'chats.min_p']];
const WHOLE = new Set(['top_k', 'max_tokens']);
/** The engine keeps whole numbers in 32 bits: a larger one would become another one there, without a word. */
const MOST = 2 ** 31 - 1;
const numberOf = (text) => Number(String(text).trim().replace(',', '.'));
const tooBig = (name, n) => WHOLE.has(name) && Number.isFinite(n) && Math.abs(n) > MOST;
const THINKING = [['', 'chats.default'], ['on', 'chats.on'], ['off', 'chats.off']];
export const PARAMS = [...NUMBERS.map(([name]) => name), 'max_tokens', 'thinking'];

/** What a field shows for these settings. */
export function shown(settings, name) {
  if (name === 'system_prompt') return settings.system_prompt || '';
  const value = settings.params[name];
  if (name === 'thinking') return value == null ? '' : value ? 'on' : 'off';
  return value == null ? '' : String(value);
}
/** The settings with this field in them, or null when what is in it is no number, or too large a one. */
export function withField(settings, name, text) {
  const next = structuredClone(settings), { params } = next, clean = String(text).trim();
  if (name === 'system_prompt') { if (clean) next.system_prompt = text; else delete next.system_prompt; return next; }
  if (!clean) delete params[name];
  else if (name === 'thinking') params.thinking = clean === 'on';
  else {
    const n = numberOf(clean);
    if (!Number.isFinite(n) || tooBig(name, n) || (WHOLE.has(name) && !Number.isInteger(n)) || (name === 'max_tokens' && n < 1)) return null;
    params[name] = n;
  }
  return next;
}
/** What is said about a field whose text `withField` did not take. With `used`, what is saved for it, also what goes out meanwhile. */
export function wrongText(name, text, used = null) {
  const what = t(tooBig(name, numberOf(text)) ? 'chats.too_big' : WHOLE.has(name) ? 'chats.not_whole' : 'chats.not_a_number');
  return used == null ? what : used === '' ? t('chats.wrong_unset', { what }) : t('chats.wrong_used', { what, value: used });
}

/** The fields. `id` begins the ids, `wrong` has the words for those that hold no number. For a cloud service there is no switch for
 *  thinking; `cloud: null` is for both. Their values are put in by who draws them. */
export function fieldsHtml(id, { wrong = {}, off = false, cloud = false } = {}) {
  const no = off ? ' disabled' : '';
  const number = ([name, label]) => `<label class="chat-field"><span>${t(label)}</span><input class="input" id="${id}-${name}" data-keep data-option="${name}" type="text" inputmode="${WHOLE.has(name) ? 'numeric' : 'decimal'}" autocomplete="off" spellcheck="false" placeholder="${ta('chats.default')}" aria-describedby="${id}-wrong-${name}"${wrong[name] ? ' aria-invalid="true"' : ''}${no}></label>`;
  // the four are narrow, so what is wrong with one stands below them all, with its name
  const said = (name, label = null) => `<p class="chat-wrong" id="${id}-wrong-${name}" role="alert">${wrong[name] ? `${label ? `${t(label)} · ` : ''}${esc(wrong[name])}` : ''}</p>`;
  return `<div class="chat-numbers">${NUMBERS.map(number).join('')}${NUMBERS.map(([name, label]) => said(name, label)).join('')}</div>
    <div>${number(['max_tokens', 'chat.longest_answer'])}${said('max_tokens')}
      <p class="t-meta">${t(cloud ? 'chats.no_limit_service' : 'chat.no_limit_means_the_engine')}</p></div>
    ${cloud ? `<p class="t-meta">${t('chats.options_service')}</p>` : `<div><div class="chat-field"><span id="${id}-thinking-name">${t('chat.thinking')}</span><div class="seg" id="${id}-thinking" role="radiogroup" aria-labelledby="${id}-thinking-name">${THINKING.map(([value, label]) => `<label><input type="radio" name="${id}-thinking" data-keep data-option="thinking" value="${value}"${no}><span>${t(label)}</span></label>`).join('')}</div></div>
      <p class="t-meta">${t('chats.thinking_default')}</p></div>`}`;
}
