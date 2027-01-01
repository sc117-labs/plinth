// Browser extension access card (issue #651): compact copy, aligned framed controls, en/zh catalogs,
// and the settings path that keeps revoke explicit. Static plus node:test; real UI and gateway proof live in
// the PR evidence screenshots and the extension-origin integration tests.
// Run: node --test tools/test-extension-origin-ui.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const source = (path) => readFileSync(new URL('../ui/' + path, import.meta.url), 'utf8');
const settings = source('js/screens/settings.js');
const css = source('css/desktop.css');
const en = JSON.parse(source('i18n/en.json'));
const zh = JSON.parse(source('i18n/zh-CN.json'));

const start = settings.indexOf('function extensionCard()');
const end = settings.indexOf('/* ---------- Hugging Face access token', start);
const card = settings.slice(start, end);

test('the card is compact and framed: no explanatory paragraph, one info button, labeled fields and aligned actions', () => {
  assert.ok(start > 0 && end > start, 'extensionCard exists');
  assert.doesNotMatch(card, /<p[\s>]/, 'no visible paragraph inside the card itself');
  assert.doesNotMatch(card, /infoDialog\(|ext-info|browser_extension_short/, 'help lives behind the shared info button, not a paragraph or custom modal');
  assert.match(card, /infoButton\(t\('settings\.browser_extension_info_title'\)/);
  assert.match(card, /id="sec-extension"/);
  assert.match(card, /<span class="lbl">\$\{t\('settings\.browser_extension_api'\)\}<\/span>\$\{apiRow\}/);
  assert.match(card, /const apiRow = apiBase\s*\? `<div class="chips"><code class="mono">\$\{esc\(apiBase\)\}<\/code><button type="button" class="btn btn-outline sm" data-action="copy" data-copy="\$\{esc\(apiBase\)\}">/);
  assert.match(card, /: `<div class="chips"><span class="hint ext-offline">\$\{ico\('warning', true\)\}\$\{t\('app\.service_not_connected'\)\}<\/span><button type="button" class="btn btn-outline sm" data-action="copy" disabled>/);
  assert.match(settings, /function extensionApiBase\(\) \{[^}]*return gatewayBase\(S\.gateway\);\s*\}/, 'the card never guesses a port when the gateway is not listening');
  assert.doesNotMatch(settings.slice(start, end), /\|\| `http:\/\/127\.0\.0\.1:/, 'no fallback URL for an offline or failed gateway');
  assert.match(card, /<label for="s-ext-origin">\$\{t\('settings\.browser_extension_origin'\)\} <span class="hint">\$\{t\('settings\.browser_extension_id_hint'\)\}<\/span><\/label>/);
  assert.match(card, /<label for="s-ext-key">\$\{t\('settings\.browser_extension_key'\)\}/);
  assert.match(card, /data-action="copy" data-copy="\$\{esc\(apiBase\)\}"/);
  assert.match(card, /data-action="ext-origin-save"/);
  assert.match(card, /data-action="ext-origin-revoke" \$\{savedOrigin \? '' : 'disabled'\}/, 'Revoke is disabled until an origin is saved');
  assert.match(card, /data-action="ext-key-save"/);
  assert.doesNotMatch(card, /type="text"[^>]*id="s-ext-key"/, 'the key input stays write-only (password)');
  assert.match(card, /id="s-ext-key" type="password"/);
  assert.doesNotMatch(css, /\.ext-info\b/, 'no one-off info button styling; the shared .info-btn is used');
  assert.match(css, /\.ext-error:empty \{ display: none; \}/);
});

test('the origin hint tells a normal user where to find the extension ID in very few words', () => {
  for (const catalog of [en, zh]) {
    const hint = catalog['settings.browser_extension_id_hint'];
    assert.ok(hint.length > 0 && hint.length < 90, `hint stays short: ${hint}`);
    for (const where of ['chrome://extensions', 'edge://extensions', 'about:debugging']) {
      assert.ok(hint.includes(where), `hint names ${where}: ${hint}`);
    }
    assert.ok(hint.includes('ID'), `hint names the extension ID: ${hint}`);
  }
});

test('the card is no longer the first card in Network; primary network controls stay first', () => {
  const group = settings.slice(settings.indexOf("['network'"), settings.indexOf("['remote'"));
  assert.match(group, /'network', 'globe', \(\) => networkCard\(\) \+ netCheckCard\(\)/, 'networkCard stays first in the Network group');
  assert.ok(group.indexOf('extensionCard()') > group.indexOf('externalServicesCard()'), 'extension access follows the core network and external API cards');
});

test('the settings path requires explicit revoke and keeps a typed invalid origin for correction', () => {
  const revoke = settings.slice(settings.indexOf("async 'ext-origin-revoke'"), settings.indexOf("async 'ext-key-save'"));
  assert.match(revoke, /if \(!S\.settings\?\.api\?\.extension_origin\) return;/);
  assert.match(revoke, /confirmDialog\(/);
  assert.match(revoke, /api\.setSettings\(\{ api: \{ extension_origin: null \} \}\)/);
  assert.doesNotMatch(revoke, /extension_origin: ''/, 'clearing by an empty save is not the revoke path');

  const save = settings.slice(settings.indexOf("async 'ext-origin-save'"), settings.indexOf("async 'ext-origin-revoke'"));
  assert.match(save, /if \(!v\) return fail\('settings\.browser_extension_origin_required'\)/);
  assert.match(save, /if \(!EXT_ORIGIN_RE\.test\(v\)\) return fail\('settings\.browser_extension_origin_invalid'\)/);
  assert.match(save, /T\.extOriginDraft = raw;/);
  assert.match(save, /const fail = \(key\) => \{/);
  assert.match(settings, /if \(e\.key === 'Enter' && e\.target\?\.id === 's-ext-origin'\) \{ e\.preventDefault\(\); return actions\['ext-origin-save'\]\(document\.querySelector\('\[data-action="ext-origin-save"\]'\)\); \}/);
  assert.match(settings, /data-action="ext-origin-save"/);
});

test('both catalogs carry the extension keys, with short Chinese copy and no full stops', () => {
  const keys = Object.keys(en).filter((k) => k.startsWith('settings.browser_extension_'));
  assert.deepEqual(keys, Object.keys(zh).filter((k) => k.startsWith('settings.browser_extension_')));
  assert.ok(keys.length >= 18);
  for (const key of keys) {
    assert.ok(en[key].trim() && zh[key].trim(), `${key} is not empty`);
    assert.ok(!zh[key].includes('。'), `${key} stays short without a full stop: ${zh[key]}`);
  }
  for (const key of ['settings.browser_extension_info_scope', 'settings.browser_extension_info_body', 'settings.browser_extension_info_format', 'settings.browser_extension_info_key']) {
    assert.ok(en[key].length <= 150 && zh[key].length <= 90, `${key} stays an info line, not a paragraph`);
  }
});
