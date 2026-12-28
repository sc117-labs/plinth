// Opens a PDF on this PC: the text of a page, whether one without text has a picture, and a page as a picture. docs.js makes a document of
// it. No markup in here.
//
// pdf.js reads in a worker of its own, so the page stays free and a broken file breaks only that worker. It is ended with the document.
// Everything comes from the app itself, within the content security policy it has: no WebAssembly, no eval, nothing from elsewhere.
const BASE = new URL('./third-party/pdfjs/', import.meta.url).href;
/** The longer side of a page as a picture: small print can still be read, and a larger one only costs more. */
const PICTURE = 1600;

let library = null;
const pdfjs = () => (library ||= import('./third-party/pdfjs/pdf.min.mjs').catch((e) => { library = null; throw e; }));

/** Why a document cannot be read, as `code`: `password`, `damaged`, or `failed` when it is not the document's fault. */
const cannot = (code, cause) => Object.assign(new Error(code), { code, cause });
const DAMAGED = new Set(['InvalidPDFException', 'FormatError', 'MissingPDFException', 'UnknownErrorException']);
const reason = (e) => (e?.name === 'AbortError' || ['password', 'damaged', 'failed'].includes(e?.code) ? e : cannot(e?.name === 'PasswordException' ? 'password' : DAMAGED.has(e?.name) ? 'damaged' : 'failed', e));

/** The words of a page, line by line. pdf.js gives a space between the cells of a row, so numbers do not run together. */
const linesOf = ({ items }) => items.map((i) => (i.str ?? '') + (i.hasEOL ? '\n' : '')).join('').replaceAll('\f', ' ').replace(/[^\S\n]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();

/**
 * Opens a PDF. `signal` ends it at any time, also in the middle of a page. The caller closes it.
 * Resolves to `{ pages, page(n), picture(n), close() }`; `n` begins at 1.
 */
export async function openPdf(file, { signal } = {}) {
  signal?.throwIfAborted();
  const { getDocument, PDFWorker, OPS } = await pdfjs(), data = new Uint8Array(await file.arrayBuffer());
  signal?.throwIfAborted();
  // a worker of our own: pdf.js would read on the page itself, and freeze it, when its own does not start
  const port = new Worker(`${BASE}pdf.worker.min.mjs`, { type: 'module' });
  let stop;
  const ended = new Promise((_, no) => { stop = no; });
  ended.catch(() => {}); // it is asked only while something runs
  port.addEventListener('error', (e) => stop(cannot('failed', e)));
  const worker = new PDFWorker({ port });
  const task = getDocument({
    data, worker, useWasm: false, disableWorkerRendering: true, enableXfa: false, verbosity: 0,
    wasmUrl: `${BASE}decoders/`, cMapUrl: `${BASE}cmaps/`, cMapPacked: true, standardFontDataUrl: `${BASE}fonts/`,
  });
  task.onPassword = () => stop(cannot('password'));
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    signal?.removeEventListener('abort', abort);
    void Promise.resolve(task.destroy()).catch(() => {});
    port.terminate(); // at once, whatever it is doing
  };
  const abort = () => { stop(signal.reason); close(); };
  signal?.addEventListener('abort', abort);
  const run = async (work) => { try { return await Promise.race([work, ended]); } catch (e) { throw reason(e); } };
  let doc;
  try { doc = await run(task.promise); } catch (e) { close(); throw e; }

  /** Whether anything is drawn on a page that has no words: a scan, or only an empty page. */
  const drawn = async (page) => {
    const { fnArray } = await page.getOperatorList(), paint = new Set(Object.entries(OPS).filter(([name]) => /^(paint(?!FormXObject)|shadingFill|constructPath$|fill|stroke|eoFill)/i.test(name)).map(([, op]) => op));
    return fnArray.some((op) => paint.has(op));
  };
  return {
    pages: doc.numPages,
    close,
    /** `{ text, picture }`: `picture` when the page has something on it but no words. */
    page: (n) => run((async () => {
      const page = await doc.getPage(n);
      try {
        const text = linesOf(await page.getTextContent());
        return { text, picture: !text && await drawn(page) };
      } finally { page.cleanup(); }
    })()),
    /** A page as a JPEG in a `data:` address. */
    picture: (n) => run((async () => {
      const page = await doc.getPage(n), canvas = document.createElement('canvas');
      try {
        const plain = page.getViewport({ scale: 1 }), viewport = page.getViewport({ scale: PICTURE / Math.max(plain.width, plain.height) });
        Object.assign(canvas, { width: Math.round(viewport.width), height: Math.round(viewport.height) });
        await page.render({ canvas, viewport, background: '#fff' }).promise;
        return canvas.toDataURL('image/jpeg', 0.85);
      } finally { page.cleanup(); canvas.width = canvas.height = 0; }
    })()),
  };
}
