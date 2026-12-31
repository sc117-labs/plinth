import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

// New model setup: the screen only collects the choices; the record is built where the command line builds it.
const read = (p) => readFileSync(new URL(p, import.meta.url), 'utf8');
const screen = read('../ui/js/screens/instances.js');

test('new model setup sends only the choices to a registered backend command', () => {
  assert.match(read('../ui/js/api.js'), /instanceNew: \(req\) => call\('instance_new', req\)/);
  assert.match(read('../src/real/mod.rs'), /cmds::instance_new,/);
  assert.match(screen, /api\.instanceNew\(\{ name, model: [^}]*engine: [^}]*context: [^}]*\}\)/);
});

test('the desktop and the command line build the record with one rule', () => {
  assert.match(read('../src/real/instances.rs'), /from_model\(&inst\.library, spec\)/);
  assert.match(read('../../plinth-cli/src/instances_cmds.rs'), /from_model\(lib, spec\)/);
});

test('the screen adds no limit of its own and shows the backend refusal', () => {
  assert.doesNotMatch(screen, /setup-context[^>]*max=/);
  assert.match(screen, /#setup-error'\)\.innerHTML = errorBlock\(e\)/);
});
