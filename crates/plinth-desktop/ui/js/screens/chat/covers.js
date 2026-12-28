// The covers of the assistants: six that are drawn with CSS (chat.css), and pictures of the person, which are shown whole.
import { api } from '../../api.js';
import { esc } from '../../util.js';

export const COVERS = ['dawn', 'tide', 'orbit', 'grove', 'dune', 'bloom'];
/** The longest side of a picture that is kept: a card is never larger, also on a dense screen. */
const SIDE = 1024;

/** Saved pictures as `data:` URLs, which is all the page may show. */
const pictures = new Map(); // file -> URL, or a promise of it
const TYPES = { png: 'image/png', jpg: 'image/jpeg', webp: 'image/webp' };
function urlOf(cover) {
  if (cover?.data) return `data:${cover.mime};base64,${cover.data}`;
  const known = pictures.get(cover?.image);
  return typeof known === 'string' ? known : null;
}
export function coverHtml(cover, cls = '') {
  const picture = cover && typeof cover === 'object', name = COVERS.includes(cover) ? cover : COVERS[0], url = picture ? urlOf(cover) : null;
  return `<span class="cover${cls ? ` ${cls}` : ''}${picture ? ' picture' : ''}" data-cover="${name}" aria-hidden="true">${picture
    ? `<img alt="" ${url ? `src="${esc(url)}"` : `data-picture="${esc(cover.image)}"`}>` : '<span class="cover-sun"></span><span class="cover-spark"></span><span class="cover-land"></span><span class="cover-land"></span>'}</span>`;
}
/** Reads the pictures that were drawn without one. */
export function fillCovers(root) {
  for (const img of root?.querySelectorAll?.('img[data-picture]') || []) {
    const file = img.dataset.picture;
    if (!pictures.has(file)) pictures.set(file, read(file));
    void Promise.resolve(pictures.get(file)).then((url) => { if (url && img.dataset.picture === file) { img.src = url; img.removeAttribute('data-picture'); } });
  }
}
async function read(file) {
  try {
    const bytes = new Uint8Array(await api.chatsCover(file));
    let text = '';
    for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    const url = `data:${TYPES[file.split('.').at(-1)] || 'image/png'};base64,${btoa(text)}`;
    pictures.set(file, url);
    return url;
  } catch { pictures.delete(file); return null; }
}
/** A picture of the person as a cover: all of it, made smaller when it is large. Fails when it is no picture the page can read. */
export async function coverOf(file) {
  const bitmap = await createImageBitmap(file);
  try {
    const scale = Math.min(1, SIDE / Math.max(bitmap.width, bitmap.height)), canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    const [, mime, data] = /^data:([^;]+);base64,(.+)$/.exec(canvas.toDataURL('image/webp', 0.9));
    return { mime, data };
  } finally { bitmap.close(); }
}
