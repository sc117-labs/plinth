// Attachments in the chat composer (issue #239): what a file is, whether it may be attached, and the markup the chip
// and the finished message show. No imports and no DOM, so tools/test-chat-attachments.mjs can load this file as a data
// URL and pin the rules without a window.
//
// The page reads the file locally — a picker, a drop or a paste hands it the bytes — into a `data:` URL and hands those bytes
// to the backend with the message, which saves them with the conversation. Nothing is uploaded: the only reader is the local engine, through the gateway on this PC.
//
// These limits mirror `plinth_engines::attachments` (the backend checks them again, because the bytes of a message
// reach the request builder from here). PDF and Office files are not read in this stage: a scan is refused with the
// sentence that says so, never sent as bytes the model cannot read.

/** The limits the composer applies before it reads a byte. */
export const ATTACH = {
  /** A picture's bytes on disk. */
  image_bytes: 10_000_000,
  /** The largest picture file the composer will read into memory to inspect and shrink: 100 MB, for ordinary huge photos. */
  image_input_bytes: 100_000_000,
  /** The largest decoded picture the composer will draw for shrinking: 100 megapixels. */
  image_pixels: 100_000_000,
  /** A text file's bytes on disk, about what the store keeps of one file. One that does not fit into the context is chosen from (chat/docs.js). */
  text_bytes: 32_000_000,
};

export const IMAGE_EXT = ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp'];

/** The same extensions `plinth_engines::attachments::TEXT_EXTENSIONS` reads: prose, markup, config and code. */
export const TEXT_EXT = [
  'txt', 'text', 'md', 'markdown', 'mdx', 'rst', 'adoc', 'csv', 'tsv', 'log', 'json', 'jsonl', 'ndjson',
  'yaml', 'yml', 'toml', 'ini', 'cfg', 'conf', 'env', 'properties', 'xml', 'html', 'htm', 'css', 'scss',
  'sass', 'less', 'svg', 'sql', 'graphql', 'gql', 'proto', 'diff', 'patch',
  'js', 'mjs', 'cjs', 'ts', 'tsx', 'jsx', 'vue', 'svelte', 'py', 'pyi', 'rs', 'go', 'java', 'kt', 'kts',
  'c', 'h', 'cc', 'cpp', 'cxx', 'hpp', 'hh', 'cs', 'rb', 'php', 'swift', 'm', 'mm', 'dart', 'lua', 'pl',
  'r', 'jl', 'scala', 'clj', 'ex', 'exs', 'erl', 'hs', 'ml', 'nim', 'zig', 'sh', 'bash', 'zsh', 'fish',
  'ps1', 'psm1', 'bat', 'cmd', 'cmake', 'gradle', 'make', 'mk', 'dockerfile', 'tf', 'hcl', 'tex', 'bib',
];

/** Extensions never read as text, whatever MIME type the picker reports (mirrors `BINARY_EXTENSIONS` in the backend). */
export const BINARY_EXT = ['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'rtf', 'epub', 'pages', 'numbers', 'key', 'mp3', 'wav', 'flac', 'ogg', 'm4a', 'aac', 'mp4', 'm4v', 'mov', 'mkv', 'avi', 'webm', 'wmv', 'zip', 'rar', '7z', 'gz', 'tgz', 'bz2', 'xz', 'tar', 'exe', 'msi', 'dll', 'so', 'dylib', 'iso', 'img', 'bin', 'db', 'sqlite', 'parquet', 'arrow', 'safetensors', 'gguf', 'onnx', 'pt', 'pth', 'ckpt', 'pkl', 'npy', 'npz', 'woff', 'woff2', 'ttf', 'otf', 'ico', 'icns', 'psd', 'ai', 'sketch', 'fig', 'blend', 'stl', 'obj', 'fbx', 'glb', 'gltf'];

/** File names with no extension that are text (mirrors `TEXT_NAMES` in the backend). */
export const TEXT_NAMES = ['makefile', 'dockerfile', 'cmakelists.txt', 'license', 'notice', 'readme', 'changelog', 'authors', 'contributing', 'gitignore', 'gitattributes', 'editorconfig', 'procfile'];

/** MIME types read as text when the extension says nothing. */
export const TEXT_MIME = ['text/plain', 'text/markdown', 'text/csv', 'text/tab-separated-values', 'text/html', 'text/css', 'text/xml', 'text/javascript', 'application/json', 'application/xml', 'application/javascript', 'application/x-yaml', 'application/yaml', 'application/toml'];

const extOf = (name) => {
  const n = String(name || '').toLowerCase();
  const at = n.lastIndexOf('.');
  return at > 0 ? n.slice(at + 1) : '';
};

/** What a file is: 'image', 'text', or null when this stage does not send it (PDF, Office, audio, video, archives, SVG). */
export function kindOf(name, mime) {
  const m = String(mime || '').split(';')[0].trim().toLowerCase(); // without parameters such as `charset=utf-8`
  const ext = extOf(name);
  if (ext && BINARY_EXT.includes(ext)) return null;
  if (ext && IMAGE_EXT.includes(ext)) return 'image';
  if (m.startsWith('image/') && ['image/png', 'image/jpeg', 'image/webp', 'image/gif', 'image/bmp'].includes(m)) return 'image';
  if (ext && TEXT_EXT.includes(ext)) return 'text';
  if (TEXT_MIME.includes(m) || TEXT_NAMES.includes(String(name || '').toLowerCase())) return 'text';
  return null;
}

/** Bytes as a short label: "512 B", "8.2 KB", "1.2 MB". Decimal, like the sizes the rest of the app shows. */
export function sizeLabel(bytes) {
  const b = Math.max(0, Number(bytes) || 0);
  if (b < 1000) return `${Math.round(b)} B`;
  if (b < 1e6) return `${(b / 1e3).toFixed(b < 1e4 ? 1 : 0)} KB`;
  if (b < 1e9) return `${(b / 1e6).toFixed(b < 1e7 ? 1 : 0)} MB`;
  return `${(b / 1e9).toFixed(1)} GB`;
}

/**
 * Why one file cannot be attached, as a catalog key and its parameters (`null` when it can). `f` is the browser's
 * `File` (only `name`, `type` and `size` are read), `vision` whether the running model can see.
 */
export function problemOf(f, { vision = false } = {}) {
  const name = String(f?.name || '');
  const kind = kindOf(name, f?.type);
  if (!kind) return { key: 'chat.attach_unsupported', params: { name } };
  const size = Number(f?.size) || 0;
  if (kind === 'image') {
    if (!vision) return { key: 'chat.pictures_need_a_vision_model', params: {} };
    // A huge file is refused before a byte is read: reading it into a data URL to shrink it is what would fill memory.
    if (size > ATTACH.image_input_bytes) return { key: 'chat.attach_image_huge', params: { name, limit: sizeLabel(ATTACH.image_input_bytes) } };
    // Issue #781: a picture over the send limit is not refused here. The read job makes a smaller copy of it
    // (js/imagefit.js decides, the canvas draws) and the chip says so, with a button that sends the original instead;
    // a picture that cannot be made smaller — an animation — is refused there, in words that say why.
  } else if (size > ATTACH.text_bytes) {
    return { key: 'chat.attach_too_large', params: { name, size: sizeLabel(size), limit: sizeLabel(ATTACH.text_bytes) } };
  }
  return null;
}

/** The list without the attachment at `index` (an index that is not there changes nothing). */
export function removeAt(list, index) {
  const l = list || [];
  return index >= 0 && index < l.length ? l.filter((_, i) => i !== index) : l;
}

/** The composer's preview chip: a thumbnail for a picture, the name and size for a file, and its remove button.
 *  A picture the composer made smaller (issue #781) says so in its size line and carries one more button: the original. */
export function chipHtml(a, index, h) {
  const face = a.kind === 'image' && a.url
    ? `<img class="attach-thumb" src="${h.esc(a.url)}" alt="">`
    : `<span class="attach-glyph">${h.ico('file', true)}</span>`;
  const shrunk = a.kind === 'image' && a.shrunkFrom
    ? `<button type="button" class="chip attach-fit" data-action="chat-attach-original" data-i="${index}" aria-label="${h.esc(h.t(a.useOriginal ? 'chat.attach_use_shrunk' : 'chat.attach_send_original'))}" title="${h.esc(h.t(a.useOriginal ? 'chat.attach_use_shrunk' : 'chat.attach_send_original'))}">${h.esc(h.t(a.useOriginal ? 'chat.attach_use_shrunk' : 'chat.attach_send_original'))}</button>`
    : '';
  const note = a.useOriginal ? h.t('chat.attach_original') : a.shrunkFrom ? h.t('chat.attach_shrunk_note', { from: h.size(a.shrunkFrom) }) : '';
  const meta = note ? `${h.size(a.size)} · ${note}` : h.size(a.size);
  const cls = `attach-chip${shrunk ? ' has-fit' : ''}`;
  return `<li class="${cls}">${face}<span class="attach-text"><span class="attach-name" title="${h.esc(a.name)}">${h.esc(a.name)}</span><span class="t-meta">${h.esc(meta)}</span></span>${shrunk}<button type="button" class="icon-btn attach-remove" data-action="chat-unattach" data-i="${index}" aria-label="${h.esc(h.t('chat.attach_remove_named', { name: a.name }))}" title="${h.esc(h.t('chat.attach_remove_named', { name: a.name }))}">${h.ico('close', true)}</button></li>`;
}

/** The chip a finished message keeps for one attachment: the picture itself once, or the file's name and size. */
export function messageHtml(a, h) {
  // a saved picture is a name until its bytes are here
  if (a.kind === 'image' && a.url) return `<img class="msg-attach-img" src="${h.esc(a.url)}" alt="${h.esc(a.name)}" title="${h.esc(a.name)}">`;
  return `<span class="chip attach-file">${h.ico('file', true)}<span class="attach-name" title="${h.esc(a.name)}">${h.esc(a.name)}</span><span class="t-meta">${h.esc(h.size(a.size))}</span></span>`;
}
