// The address of a cloud service: one parser for the desktop page and the library, and one list of cases for the page and the backend
// (src/real/byok.rs reads the same file).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { describeService, parseModels } from '../lib/service-discovery.mjs';
import * as bundled from '../ui/js/service-discovery.mjs';

test('the compatibility entry and the desktop share one service descriptor and parser', () => {
  assert.equal(describeService, bundled.describeService);
  assert.equal(parseModels, bundled.parseModels);
});

test('the page refuses every address that the backend refuses', () => {
  const cases = JSON.parse(readFileSync(new URL('./byok-url-cases.json', import.meta.url), 'utf8'));
  assert.ok(cases.some(([, error]) => error) && cases.some(([, error]) => !error));
  for (const [baseUrl, error] of cases) if (error) assert.throws(() => describeService('openai', baseUrl), TypeError, baseUrl);
});
