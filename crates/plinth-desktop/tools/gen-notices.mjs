// Writes licenses/THIRD-PARTY-NOTICES.txt: every Rust crate that ends up in plinth-desktop.exe, plus the font the UI ships.
//   node tools/gen-notices.mjs            (needs the crates in the cargo cache; runs `cargo metadata --offline`, no build)
//
// "Ships" means: reachable from plinth-desktop through normal dependencies for x86_64-pc-windows-msvc. Build scripts,
// dev dependencies and proc-macro crates (they run at compile time and are not linked in) are left out. The UI's own code has
// no bundler; its third-party parts are listed in Part 2 by hand: the font, the model marks, and the libraries of the
// chat page (pinned files, see ui/js/screens/chat/third-party/README.md).
// The text is deterministic: sorted, no dates, so the file only changes when the dependency set changes.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..', '..');
const out = join(here, '..', 'licenses', 'THIRD-PARTY-NOTICES.txt');

const meta = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--offline', '--filter-platform', 'x86_64-pc-windows-msvc', '--manifest-path', join(root, 'Cargo.toml')], { encoding: 'utf8', maxBuffer: 1 << 28 }));
const pkgs = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const start = meta.packages.find((p) => p.name === 'plinth-desktop').id;
const ours = new Set(meta.workspace_members);

const seen = new Set([start]);
const stack = [start];
while (stack.length) {
  for (const d of nodes.get(stack.pop()).deps) {
    if (!d.dep_kinds.some((k) => k.kind === null)) continue; // build or dev only
    const p = pkgs.get(d.pkg);
    if (p.targets.some((t) => t.kind.includes('proc-macro'))) continue; // runs at compile time, not linked in
    if (seen.has(d.pkg)) continue;
    seen.add(d.pkg);
    stack.push(d.pkg);
  }
}
const crates = [...seen].filter((id) => !ours.has(id)).map((id) => pkgs.get(id)).sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense|copyright)([-_.].*)?$/i;
const norm = (s) => s.replace(/\r\n/g, '\n').replace(/[ \t]+$/gm, '').trim();
const texts = new Map(); // hash -> { text, users: Set }
const missing = [];
for (const p of crates) {
  const dir = dirname(p.manifest_path);
  const files = readdirSync(dir, { withFileTypes: true }).filter((e) => e.isFile() && LICENSE_FILE.test(e.name) && !/\.(rs|toml)$/i.test(e.name)).map((e) => e.name).sort();
  if (!files.length) missing.push(p);
  for (const f of files) {
    let t;
    try { t = norm(readFileSync(join(dir, f), 'utf8')); } catch { continue; }
    if (!t) continue;
    const h = createHash('sha256').update(t).digest('hex');
    if (!texts.has(h)) texts.set(h, { text: t, users: new Set() });
    texts.get(h).users.add(`${p.name} ${p.version}`);
  }
}

const rule = '='.repeat(78);
const lines = [];
lines.push('Plinth third-party notices');
lines.push('');
lines.push('Plinth itself is Apache-2.0 licensed (see LICENSE.txt and NOTICE.txt next to this file). It contains the open-source');
lines.push('components below, each under its own license. This list was generated from Cargo.lock by tools/gen-notices.mjs.');
lines.push('Crates under the MPL-2.0 are used unmodified; their source is the crate of that name and version on https://crates.io.');
lines.push('');
lines.push(`${rule}\nPart 1. Rust crates linked into Plinth (${crates.length})\n${rule}\n`);
for (const p of crates) {
  lines.push(`${p.name} ${p.version}`);
  lines.push(`    license: ${p.license || p.license_file || '(not stated)'}`);
  if (p.repository) lines.push(`    source:  ${p.repository}`);
}
lines.push('');
lines.push(`${rule}\nPart 2. Assets shipped in the user interface\n${rule}\n`);
lines.push('Resource Han Rounded CN 0.990 (UI font, three subsets: Regular, Medium, Bold as woff2)');
lines.push('    license: SIL Open Font License 1.1 (text below)');
lines.push('    source:  https://github.com/CyanoHao/Resource-Han-Rounded');
lines.push('    Copyright (c) 2018-2022 Cyano Hao. Portions (c) 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font Name "Source".');
lines.push('    The files in Plinth are Modified Versions (glyphs removed, hinting removed, converted to woff2) under the same license.');
lines.push('');
lines.push('LobeHub lobe-icons (model family marks in ui/modelfamilies/sprite.svg, issue #69)');
lines.push('    license: MIT (text below)');
lines.push('    source:  https://github.com/lobehub/lobe-icons (packages/static-svg/icons/, monochrome marks)');
lines.push('    Copyright (c) 2023 LobeHub.');
lines.push('    The marks in Plinth are Modified Versions (path data only, inset 0.5px, recoloured with currentColor).');
lines.push('');
lines.push('markdown-it 15.2.2 (reads the Markdown of a chat reply; contains entities, linkify-it, mdurl, punycode.js and uc.micro)');
lines.push('    license: MIT; entities is BSD-2-Clause (texts below)');
lines.push('    source:  https://github.com/markdown-it/markdown-it');
lines.push('');
lines.push('highlight.js 11.13.0 (tells apart the parts of a code block in a chat reply)');
lines.push('    license: BSD-3-Clause (text below)');
lines.push('    source:  https://github.com/highlightjs/highlight.js');
lines.push('');
lines.push('Temml 0.14.1 (draws the formulas of a chat reply as MathML)');
lines.push('    license: MIT (text below)');
lines.push('    source:  https://github.com/ronkok/Temml');
lines.push('');
lines.push('pdf.js 6.5.438 (reads the PDF files added to a chat), with its decoders for JBIG2 and JPEG 2000 pictures (from PDFium and OpenJPEG),');
lines.push('the character maps of Adobe and the fonts of PDFium');
lines.push('    license: Apache-2.0; decoders BSD-3-Clause, BSD-2-Clause and Apache-2.0; character maps and fonts BSD-3-Clause (texts below)');
lines.push('    source:  https://github.com/mozilla/pdf.js');
lines.push('');
lines.push('Mermaid 13.0.0 (draws the mermaid diagrams of a chat reply as SVG pictures; loaded on demand)');
lines.push('    license: MIT; bundled third-party notices (d3-sankey and others) below');
lines.push('    source:  https://github.com/mermaid-js/mermaid');
lines.push('');
lines.push('TinyASR (local speech recognition on CPU for chat dictation and Live captions; vendored under crates/tinyasr at commit c2e03f2)');
lines.push('    license: Apache-2.0 (text below); model packs are downloaded on first use, not bundled');
lines.push('    source:  https://github.com/dkaraush/tinyasr');
lines.push('');
lines.push('The rest of the user interface itself (HTML, CSS, JavaScript, icons) is written for Plinth and has no other third-party JavaScript.');
lines.push('');
const ofl = norm(readFileSync(join(here, '..', 'ui', 'fonts', 'OFL.txt'), 'utf8'));
lines.push(`${rule}\nPart 3. License texts\n${rule}\n`);
lines.push('--- SIL Open Font License 1.1, as shipped with Resource Han Rounded ---\n');
lines.push(ofl);
lines.push('');
const lobeNotice = norm(readFileSync(join(here, '..', 'ui', 'modelfamilies', 'NOTICE.txt'), 'utf8'));
const lobeMit = lobeNotice.slice(lobeNotice.indexOf('MIT License'));
lines.push('--- MIT License, as shipped with LobeHub lobe-icons (model family marks) ---\n');
lines.push(lobeMit);
lines.push('');
const chatLibs = join(here, '..', 'ui', 'js', 'screens', 'chat', 'third-party');
for (const [name, file] of [['markdown-it', 'markdown-it/LICENSE'], ['the packages inside markdown-it', 'markdown-it/LICENSE-bundled.txt'], ['highlight.js', 'highlight/LICENSE'], ['Temml', 'temml/LICENSE'],
  ['Mermaid', 'mermaid/LICENSE'], ['the third-party parts bundled into Mermaid', 'mermaid/THIRD_PARTY_NOTICES'],
  ['pdf.js', 'pdfjs/LICENSE'], ...['JBIG2', 'PDFJS_JBIG2', 'OPENJPEG', 'PDFJS_OPENJPEG'].map((n) => [`the picture decoders of pdf.js (${n})`, `pdfjs/decoders/LICENSE_${n}`]), ['the character maps of pdf.js', 'pdfjs/cmaps/LICENSE'], ['the fonts of pdf.js', 'pdfjs/fonts/LICENSE_FOXIT']]) {
  lines.push(`--- License text, as shipped with ${name} (chat page) ---\n`);
  lines.push(norm(readFileSync(join(chatLibs, file), 'utf8')));
  lines.push('');
}
lines.push(`--- Apache License 2.0, as shipped with TinyASR (local speech recognition, crates/tinyasr) ---
`);
lines.push(norm(readFileSync(join(root, 'crates/tinyasr/LICENSE'), 'utf8')));
lines.push('');
const sorted = [...texts.values()].sort((a, b) => [...a.users][0].localeCompare([...b.users][0]) || a.text.localeCompare(b.text));
sorted.forEach((e, i) => {
  const users = [...e.users].sort();
  lines.push(`\n--- License text ${i + 1} of ${sorted.length}, shipped with: ${users.slice(0, 12).join(', ')}${users.length > 12 ? `, and ${users.length - 12} more` : ''} ---\n`);
  lines.push(e.text);
});
if (missing.length) {
  lines.push(`\n--- Crates whose package carries no license file; their license is the SPDX expression listed in Part 1 ---\n`);
  lines.push(missing.map((p) => `${p.name} ${p.version}: ${p.license || '(not stated)'}`).join('\n'));
}
mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, lines.join('\n') + '\n');
console.log(`${crates.length} crates, ${texts.size} distinct license texts, ${missing.length} crates without a license file -> ${out}`);
const unknown = crates.filter((p) => !p.license && !p.license_file);
if (unknown.length) console.log('WARNING: no license stated:', unknown.map((p) => p.name).join(', '));
