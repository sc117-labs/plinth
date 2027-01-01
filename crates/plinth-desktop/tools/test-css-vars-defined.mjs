// Every `var(--name)` the desktop page can reach must name a custom property that something actually defines.
//
// A `var()` whose name is defined nowhere and that carries no fallback makes its whole declaration invalid at
// computed-value time: the property falls back to its initial value, so a `padding: var(--space-6) var(--space-10)`
// silently loses *both* lengths and the row it styles collapses onto its border. Nothing logs it and no test of the
// row itself notices, because the row still draws. This test reads the files instead of rendering them, so the
// mistake is caught where it is written.
//
// The file set is what the built page loads: every .css, .html and .js under ui/ (the vendored third-party bundles
// are skipped — their variables are their own), plus the three files build.rs stages into ui/vendor and rewrites:
// design/tokens/tokens.css as vendor/tokens.css, design/mockups/app.css as vendor/mockup.css, and
// design/icons/sprite.svg, which build.rs rewrites to carry `stroke="var(--icon-knock, currentColor)"`. A name
// counts as defined when a stylesheet or inline style declares it, or a script sets it with setProperty or
// registerProperty. A use is only a fault when it has no fallback of its own.
// Run: node --test tools/test-css-vars-defined.mjs
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..', '..', '..');
const ui = path.join(here, '..', 'ui');
const design = path.join(repo, 'design');

/** Directories whose contents are not ours to fix: vendored bundles keep their own variables. */
const VENDORED = new Set(['third-party', 'vendor', 'node_modules']);

function walk(dir, found = []) {
  for (const entry of readdirSync(dir)) {
    const full = path.join(dir, entry);
    if (statSync(full).isDirectory()) {
      if (!VENDORED.has(entry)) walk(full, found);
    } else found.push(full);
  }
  return found;
}

const ours = (ext) => walk(ui).filter((f) => path.extname(f) === ext);
// The three design sources build.rs turns into ui/vendor; see the header for why each is in scope.
const staged = [
  path.join(design, 'tokens', 'tokens.css'),
  path.join(design, 'mockups', 'app.css'),
  path.join(design, 'icons', 'sprite.svg'),
];
const files = [...ours('.css'), ...ours('.html'), ...ours('.js'), ...staged];

/** Blanks out comments while keeping every newline, so a reported line number stays the one in the file. */
const stripComments = (text) => text.replace(/\/\*[\s\S]*?\*\//g, (block) => block.replace(/[^\n]/g, ' '));

/**
 * Every `var(...)` in `text`, read with real parenthesis matching: the name it asks for, whether it supplies a
 * fallback of its own, and the line it is on. A fallback is a comma at the top level of the argument list, so
 * `var(--tail, 0px)` is safe and `var(--space-6)` is not.
 */
function varUses(text) {
  const uses = [];
  for (const m of text.matchAll(/\bvar\(/g)) {
    let i = m.index + m[0].length;
    let depth = 1;
    let commas = 0;
    while (i < text.length && depth > 0) {
      const c = text[i];
      if (c === '(') depth += 1;
      else if (c === ')') depth -= 1;
      else if (c === ',' && depth === 1) commas += 1;
      i += 1;
    }
    const inner = text.slice(m.index + m[0].length, i - 1);
    const named = /^\s*(--[A-Za-z0-9_-]+)/.exec(inner);
    if (!named) continue; // a `var(` that names no property: prose, or something else entirely
    uses.push({ name: named[1], fallback: commas > 0, line: text.slice(0, m.index).split('\n').length });
  }
  return uses;
}

/** The names `text` defines: a declaration, an inline style, an `@property`, or a script setting one. */
function definedNames(text) {
  const names = new Set();
  // A declaration. `var(--x` can never match, because the parenthesis before the name is not a declaration
  // separator; the extra check drops the `var( --x : ... )` shape, where whitespace would otherwise let it through.
  for (const m of text.matchAll(/(--[A-Za-z0-9_-]+)\s*:/g)) {
    if (/var\(\s*$/.test(text.slice(0, m.index))) continue;
    names.add(m[1]);
  }
  for (const m of text.matchAll(/@property\s+(--[A-Za-z0-9_-]+)/g)) names.add(m[1]);
  for (const m of text.matchAll(/(?:setProperty|registerProperty)\(\s*['"`](--[A-Za-z0-9_-]+)['"`]/g)) names.add(m[1]);
  return names;
}

const defined = new Set();
const faults = [];
let uses = 0;
for (const file of files) {
  const text = stripComments(readFileSync(file, 'utf8'));
  for (const name of definedNames(text)) defined.add(name);
  for (const use of varUses(text)) {
    uses += 1;
    if (!use.fallback) faults.push({ ...use, file: path.relative(repo, file).split(path.sep).join('/') });
  }
}
// Only what is left can be a fault: a name defined anywhere in the set serves every use, wherever it is used.
const undefinned = faults.filter((f) => !defined.has(f.name));

// The reader has to be reading. A path that stopped resolving, or a regular expression that stopped matching, would
// leave nothing to check and this test would pass by finding nothing, so the tokens every screen leans on are
// asserted present and the number of `var()` calls read is asserted to be a real page's worth.
test('the scan reads the real stylesheets and scripts', () => {
  assert.ok(files.length > 50, `expected the whole ui/ tree plus the staged design files, saw ${files.length}`);
  for (const name of ['--color-ink', '--space-8', '--type-body', '--layout-hairline']) {
    assert.ok(defined.has(name), `${name} should be defined by the token scale; the token file was not read`);
  }
  // The tree reads about three thousand of them today; the floor is loose on purpose, it only has to catch a scan
  // that stopped reading.
  assert.ok(uses > 1000, `expected thousands of var() calls across the UI, read ${uses}`);
});

test('no var() in the desktop UI names a property nothing defines', () => {
  const list = undefinned
    .map((f) => {
      const line = readFileSync(path.join(repo, f.file), 'utf8').split('\n')[f.line - 1].trim();
      return `  ${f.file}:${f.line}  var(${f.name})\n    ${line.slice(0, 160)}`;
    })
    .join('\n');
  assert.equal(
    undefinned.length,
    0,
    `${undefinned.length} var() use(s) name a custom property that is defined nowhere and carries no fallback, so ` +
      `their declarations do nothing:\n${list}\nDefine the token (design/tokens/tokens.json, then ` +
      `design/mockups/tools/build-tokens.mjs) or use one the scale already has.`,
  );
});