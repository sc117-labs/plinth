// PDFs in a real browser, with the CSP of the app: their words, pages without words, and pages as pictures.
//   node tools/proof-pdf.mjs <output directory> [a directory with more PDFs]
// The same in the WebKitGTK of a Linux: python3 tools/proof-pdf-gtk.py <output directory> [more]. How the page is served: ui-in-edge.mjs.
import assert from 'node:assert/strict';
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const here = fileURLToPath(new URL('.', import.meta.url)), out = resolve(process.argv[2] || 'tmp/pdf'), more = process.argv[3];
mkdirSync(out, { recursive: true });
const samples = [join(here, 'pdf-samples'), more].filter(Boolean).flatMap((dir) => readdirSync(dir).filter((f) => f.endsWith('.pdf')).map((f) => [f, readFileSync(join(dir, f)).toString('base64')]));
const u = await openUi(), source = readFileSync(join(here, 'pdf-in-page.js'), 'utf8');
const got = await u.page.evaluate(`(${source.slice(source.indexOf('async (samples)')).trim()})(${JSON.stringify(samples)})`);
for (const [name, url] of Object.entries(got.shots)) writeFileSync(join(out, `${name}.jpg`), Buffer.from(url.split(',')[1], 'base64'));
console.log(JSON.stringify(got.out, null, 1));
const want = JSON.parse(readFileSync(join(here, 'pdf-samples/expect.json'), 'utf8'));
for (const [name, w] of Object.entries(want)) assert.deepEqual(pick(got.out[name], w), w, name);
for (const [name, r] of Object.entries(got.out)) for (const [n, d] of Object.entries(r.drawn || {})) assert(d.dark > 300 && Math.max(...d.size) === 1600, `${name}: page ${n} is drawn`);
/** Only what is expected of it. */
function pick(r, w) { return Array.isArray(w) || !w || typeof w !== 'object' ? r : Object.fromEntries(Object.keys(w).map((k) => [k, r?.[k]])); }
u.done(); // nothing was blocked, and nothing asked for elsewhere
await u.browser.close();
console.log(`ok: ${got.agent}`);
