// What a proof does with sample PDFs, inside the page: read each with js/screens/chat/pdf.js, and draw some of its pages. Used in Edge
// (proof-pdf.mjs) and in WebKitGTK (proof-pdf-gtk.py), which look at the same answer. `samples` is [name, base64] of each.
async (samples) => {
  const { openPdf } = await import('/js/screens/chat/pdf.js'), out = {}, shots = {};
  const file = (b64) => new File([Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))], 'x.pdf');
  /** The size of a picture, and how much of it is dark: nothing at all when it was not drawn. */
  const look = async (url) => {
    const img = new Image(), c = document.createElement('canvas');
    img.src = url;
    await img.decode();
    Object.assign(c, { width: img.width, height: img.height });
    const x = c.getContext('2d');
    x.drawImage(img, 0, 0);
    const px = x.getImageData(0, 0, c.width, c.height).data;
    let dark = 0;
    for (let i = 0; i < px.length; i += 4) if (px[i] < 128) dark++;
    return { size: [img.width, img.height], dark };
  };
  const readPdf = async (doc, { signal, progress = () => {} } = {}) => {
    const pdf = await openPdf(doc, { signal }), pages = [];
    try { for (let n = 1; n <= pdf.pages; n++) { progress(n); pages.push(await pdf.page(n)); } } catch (e) { pdf.close(); throw e; }
    return { pages, pdf };
  };
  for (const [name, b64] of samples) {
    const doc = file(b64), from = performance.now();
    try {
      const { pages, pdf } = await readPdf(doc), at = (test) => pages.flatMap((p, i) => (test(p) ? [i + 1] : []));
      out[name] = { pages: pages.length, pictures: at((p) => p.picture), empty: at((p) => !p.text && !p.picture), text: pages.map((p) => p.text).join('\n\n').slice(0, 400), ms: Math.round(performance.now() - from), drawn: {} };
      for (const n of new Set([1, ...out[name].pictures.slice(0, 3)])) { const url = shots[`${name}-${n}`] = await pdf.picture(n); out[name].drawn[n] = await look(url); }
      pdf.close();
    } catch (e) { out[name] = { code: e.code || String(e), why: String(e.cause?.message ?? '') }; }
  }
  // given up in the middle
  const [, b64] = samples.find(([n]) => n === 'part-scan.pdf'), stop = new AbortController(), seen = [];
  out.stopped = await readPdf(file(b64), { signal: stop.signal, progress: (n) => { seen.push(n); if (n === 4) stop.abort(); } }).then(() => 'read', (e) => [e.name, seen.at(-1)]);
  return { out, shots, agent: navigator.userAgent };
}
