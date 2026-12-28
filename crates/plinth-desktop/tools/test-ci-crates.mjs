// Every crate of the workspace that has tests must be named in a `cargo test` command of the CI. A new crate is not: that is
// how the tests of one once ran on nobody's machine but its author's.
// Run: node --test tools/test-ci-crates.mjs
import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..');

/** Crates whose tests the CI leaves out, each with the reason. */
const LEFT_OUT = {
  'plinth-audio-host': 'its 11 unit tests need no model, but building them downloads 130 MB of sherpa-onnx libraries, unpacks 1.1 GB and adds about three minutes to every run; run `cargo test -p plinth-audio-host --lib` by hand after a change there',
};

/** The crates named with `-p` in the `cargo test` commands of a workflow, also where a script passes them as a list. */
export function tested(workflow) {
  const names = new Set();
  for (const line of workflow.split(/\r?\n/)) {
    if (/^\s*#/.test(line)) continue;
    const command = line.replace(/['",[\]]/g, ' ').match(/\bcargo\s+test\s(.*)/)?.[1] || '';
    for (const [, name] of command.matchAll(/(?:^|\s)(?:-p|--package)[\s=]+([\w-]+)/g)) names.add(name);
  }
  return names;
}

export function missing(crates, named, leftOut) {
  return crates.filter((c) => c.hasTests && !named.has(c.name) && !(c.name in leftOut)).map((c) => c.name);
}

const rust = (dir) => (existsSync(dir) ? readdirSync(dir, { recursive: true }) : []).filter((f) => f.endsWith('.rs')).map((f) => readFileSync(path.join(dir, f), 'utf8'));

test('every crate with tests is in a cargo test command of the CI', () => {
  const members = readFileSync(path.join(root, 'Cargo.toml'), 'utf8').match(/^members\s*=\s*\[([^\]]*)\]/m)[1].match(/"([^"]+)"/g).map((m) => m.slice(1, -1));
  assert.ok(members.length > 1);
  const crates = members.map((dir) => ({
    name: readFileSync(path.join(root, dir, 'Cargo.toml'), 'utf8').match(/^name\s*=\s*"([^"]+)"/m)[1],
    hasTests: [...rust(path.join(root, dir, 'src')), ...rust(path.join(root, dir, 'tests'))].some((text) => /^\s*#\[(?:\w+::)?test\b/m.test(text)),
  }));
  const named = new Set(['ci.yml', 'ci-linux.yml'].flatMap((f) => [...tested(readFileSync(path.join(root, '.github/workflows', f), 'utf8'))]));
  assert.deepEqual(missing(crates, named, LEFT_OUT), [], 'these crates have tests that no CI job runs: add them to a `cargo test` step in .github/workflows, or to LEFT_OUT here with the reason');
  for (const name of Object.keys(LEFT_OUT)) {
    assert.ok(crates.some((c) => c.name === name && c.hasTests) && !named.has(name), `${name} no longer needs its line in LEFT_OUT`);
  }
});

test('the check sees a crate that is only in a comment, in a build or in a list of arguments', () => {
  const named = tested([
    '      # cargo test -p only-a-comment',
    '        run: cargo build -p only-built',
    '        run: cargo test -p one --package=two --lib',
    "          execFileSync('cargo', ['test', '--locked', '-p', 'three',",
  ].join('\n'));
  assert.deepEqual([...named], ['one', 'two', 'three']);
  const crates = ['one', 'only-built', 'untested', 'excused'].map((name) => ({ name, hasTests: name !== 'untested' }));
  assert.deepEqual(missing(crates, named, { excused: 'a reason' }), ['only-built']);
});
