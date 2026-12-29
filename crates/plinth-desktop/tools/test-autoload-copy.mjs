// The per-model auto-load note (hub.when_a_request_needs_this) must say what the gateway really does (autoload.rs):
// switching models on request is on by default and stops the running model, and the memory estimate is only a hint that
// never prevents a load. Run: node --test tools/test-autoload-copy.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const ui = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'ui');
const catalogs = Object.fromEntries(['en', 'zh-CN'].map((l) => [l, JSON.parse(readFileSync(path.join(ui, 'i18n', `${l}.json`), 'utf8'))]));
const note = (l) => catalogs[l]['hub.when_a_request_needs_this'];
const where = (l) => path.join(ui, 'i18n', `${l}.json`);

test('the auto-load note says that the running model is stopped by default and the estimate never blocks a load', () => {
  for (const l of ['en', 'zh-CN']) {
    const text = note(l);
    assert.ok(text.length > 20, `${l} has the note`);
    assert.doesNotMatch(text, /only loads if (?:the )?model fits|never unloads another model/i, where(l));
    assert.doesNotMatch(text, /只有放得下才加载|不会卸载别的模型/, where(l));
  }
  assert.match(note('en'), /stopped first/i);
  assert.match(note('en'), /turned off.*auto-load settings/i);
  assert.match(note('en'), /VRAM and RAM estimate.*never prevents loading/i);
  assert.match(note('zh-CN'), /先停掉正在运行的模型/);
  assert.match(note('zh-CN'), /可以在自动加载设置里关掉/);
  assert.match(note('zh-CN'), /估计只作提示，从不阻止加载/);
});
