// The optional GitHub token for engine updates (issue #762), end to end on the real backend:
// Settings → Network saves it in Windows Credential Manager under an isolated target, the page and
// settings_get never get the value back, nothing on disk or in the logs/diagnostics contains it,
// a saved token wins over GITHUB_TOKEN/GH_TOKEN, and removing it returns to the environment variable.
// Fake values only; no request leaves the machine (the rate-limit test is covered by the Rust unit
// tests against a local fake server and by the UI test; this proof does not call GitHub).
//   node tools/proof-github-token.mjs
// Build first: cargo build -p plinth-desktop --features custom-protocol
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const shots = path.join(here, '../screenshots/github-token');
mkdirSync(shots, { recursive: true });
const base = process.env.PLINTH_PROOF_DIR || `${WORK}/tmp`;
const data = `${base}/proof-github-token-profile`;
const SAVED = 'github_pat_FAKE_PROOF_saved_0123456789abcdef';
const REPLACED = 'github_pat_FAKE_PROOF_replaced_9876543210fedcba';
const ENV_TOKEN = 'github_pat_FAKE_PROOF_env_0123456789abcdef';
const GH_TOKEN = 'github_pat_FAKE_PROOF_gh_9876543210abcdef';
// The token lives in Windows Credential Manager. A throw-away prefix keeps this run away from the real entries;
// our own target is <prefix>/secret/github_token, separate from the Star sign-in's target.
const CRED = 'Plinth/test-proof-github-token';
const OWN = `${CRED}/secret/github_token`;
const ps = (c) => { try { return execFileSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8', timeout: 15000 }); } catch { return ''; } };
const credTargets = () => ps('cmdkey /list').split(/\r?\n/).map((l) => {
  const m = l.match(/(?:target|目标)\s*[:=]\s*(.+)$/i);
  return m ? m[1].trim().toLowerCase().replace(/^legacygeneric:target=/, '') : null;
}).filter(Boolean);
const credHas = (target) => credTargets().includes(target.toLowerCase());
const PROF_SECRETS = ['github_token', 'local_management_token', 'remote_revoke', 'hf_token', 'remote_access_key', 'remote_management_key'];
const dropCred = () => PROF_SECRETS.forEach((n) => ps(`cmdkey /delete:${CRED}/secret/${n}`));
rmSync(data, { recursive: true, force: true });
dropCred();

const results = [];
const check = (name, ok, detail = '') => { results.push(ok); console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  -- ' + detail : ''}`); };
const app = await launch({
  data,
  port: 9243,
  env: { PLINTH_CHECK_DELAY_SECS: '99999', PLINTH_CRED_TARGET: CRED, GITHUB_TOKEN: ENV_TOKEN, GH_TOKEN },
});
const { page } = app;
const inv = (c, r) => page.evaluate(([c2, r2]) => window.__TAURI_INTERNALS__.invoke(c2, r2), [c, r]);
const settle = (ms = 600) => page.waitForTimeout(ms);
const readAll = (dir) => { const out = []; const walk = (d) => { for (const f of readdirSync(d, { withFileTypes: true })) { const p = path.join(d, f.name); if (f.isDirectory()) { if (f.name !== 'wv') walk(p); } else out.push(p); } }; walk(dir); return out; };
const status = async () => (await inv('settings_get')).github_token;
try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(3500);
  await inv('settings_set', { req: { patch: { onboarding: { done: true, step: 8 } } } });
  await page.reload(); await page.waitForTimeout(1500);
  await page.evaluate(() => { location.hash = '#/settings'; }); await settle(900);

  // Before anything is saved: the environment variable is the source; no token value is in settings_get.
  const s0 = await inv('settings_get');
  const sj0 = JSON.stringify(s0);
  check('before saving: settings_get says no token is saved and the source is the environment', s0.github_token.saved === false && s0.github_token.source === 'env' && s0.github_token.can_save === true, JSON.stringify(s0.github_token));
  check('before saving: the create page link is in the status and no token value is returned', s0.github_token.token_page === 'https://github.com/settings/personal-access-tokens/new' && !sj0.includes(ENV_TOKEN) && !sj0.includes(GH_TOKEN));
  await page.locator('#f-gh-token').scrollIntoViewIfNeeded(); await settle(300);
  check('the field shows the masked input and the environment source', (await page.getAttribute('#s-gh-token', 'type')) === 'password' && (await page.getAttribute('#gh-token-source', 'data-github-token-source')) === 'env');
  await page.screenshot({ path: `${shots}/1-env-source.png` });

  // Type and save: the saved token wins over both environment variables and the page drops the draft.
  await page.fill('#s-gh-token', `  ${SAVED}  `);
  await page.click('[data-action="ghtok-save"]'); await settle(1000);
  const s1 = await inv('settings_get');
  const sj1 = JSON.stringify(s1);
  check('after saving: saved is true and the source is the saved token (wins over GITHUB_TOKEN/GH_TOKEN)', s1.github_token.saved === true && s1.github_token.source === 'saved', JSON.stringify(s1.github_token));
  check('settings_get does not contain the token in any field', !sj1.includes(SAVED) && !sj1.includes(ENV_TOKEN) && !s1.github_token.token, Object.keys(s1.github_token).join(','));
  check('the page shows the masked saved state and no input/token', (await page.locator('#s-gh-token').count()) === 0 && (await page.locator('#s-gh-token-box').count()) === 1 && (await page.locator('[data-action="ghtok-edit"]').count()) === 1 && (await page.locator('[data-action="ghtok-remove"]').count()) === 1);
  const pageHtml = await page.evaluate(() => document.documentElement.outerHTML + ' ' + [...document.querySelectorAll('input,textarea')].map((e) => e.value).join(' '));
  check('the page markup and field values do not contain the token', !pageHtml.includes(SAVED) && !pageHtml.includes(ENV_TOKEN));
  await page.locator('#f-gh-token').scrollIntoViewIfNeeded(); await settle(300);
  await page.screenshot({ path: `${shots}/2-saved.png` });

  // The real Credential Manager entry exists at our own target, not at the Star sign-in's target.
  check('the token is in the isolated Windows Credential Manager target', credHas(OWN), OWN);
  const creds = credTargets();
  check('the Star sign-in target is not used for this token', !creds.includes(CRED.toLowerCase()) && !creds.includes(`${CRED}/secret/github`.toLowerCase()), creds.filter((x) => x.includes(CRED.toLowerCase().split('/')[0])).slice(0, 6).join(' | '));

  // Files, logs and the diagnostics bundle: no token value anywhere.
  const files = readAll(data).filter((f) => !/[\\/]wv[\\/]/.test(f));
  const filesWithToken = files.filter((f) => { try { return readFileSync(f, 'utf8').includes(SAVED); } catch { return false; } });
  check('no file the app wrote contains the token', filesWithToken.length === 0, filesWithToken.join(', '));
  const settingsText = files.filter((f) => /settings\.json$/.test(f)).map((f) => readFileSync(f, 'utf8')).join('\n');
  check('settings.json has no github_token value', !settingsText.includes(SAVED) && !/"github_token"\s*:/.test(settingsText));
  const logs = JSON.stringify(await inv('logs_tail', { req: { n: 800 } }));
  check('the log (logs_tail) does not contain the token', !logs.includes(SAVED) && !logs.includes(ENV_TOKEN));
  const dz = await inv('diagnostics_export');
  check('diagnostics zip written', existsSync(dz.path), dz.path);
  const dir = `${base}/proof-github-token-unzipped`;
  rmSync(dir, { recursive: true, force: true });
  ps(`Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('${dz.path.replace(/'/g, "''")}', '${dir.replace(/'/g, "''")}')`);
  check('the diagnostics zip was extracted', existsSync(dir) && readdirSync(dir).length > 0, dir);
  const zfiles = readAll(dir);
  const blob = zfiles.map((f) => readFileSync(f, 'utf8')).join('\n');
  check('the diagnostics zip holds the usual files and none of them contains the token', ['settings.json', 'desktop-ui.json', 'app.log'].every((n) => zfiles.some((f) => f.endsWith(n))) && !blob.includes(SAVED) && !blob.includes(ENV_TOKEN), zfiles.map((f) => path.basename(f)).join(', '));

  // Replace: the new fake token is stored, the old one is not on the page.
  await page.click('[data-action="ghtok-edit"]'); await settle(300);
  check('Replace opens an empty input (the old token is not shown)', (await page.inputValue('#s-gh-token')) === '');
  await page.fill('#s-gh-token', REPLACED);
  await page.click('[data-action="ghtok-save"]'); await settle(1000);
  const s2 = await inv('settings_get');
  check('Replace keeps the saved source and does not return either token', s2.github_token.saved === true && s2.github_token.source === 'saved' && !JSON.stringify(s2).includes(REPLACED) && !JSON.stringify(s2).includes(SAVED));
  check('the page still does not contain either token', !(await page.evaluate(() => document.documentElement.outerHTML)).includes(REPLACED));

  // Remove: the saved entry is gone and the environment token is the source again.
  await page.click('[data-action="ghtok-remove"]'); await settle(400);
  await page.click('#dc-ok'); await settle(1000);
  const s3 = await inv('settings_get');
  check('after removal: no saved token, the source is the environment again', s3.github_token.saved === false && s3.github_token.source === 'env', JSON.stringify(s3.github_token));
  check('the Credential Manager entry is gone', !credHas(OWN));
  check('the empty input is back and the page has no token', (await page.locator('#s-gh-token').count()) === 1 && !(await page.evaluate(() => document.documentElement.outerHTML)).includes(SAVED));
  await page.locator('#f-gh-token').scrollIntoViewIfNeeded(); await settle(300);
  await page.screenshot({ path: `${shots}/3-removed.png` });
  check('no console errors', !app.logs.some((l) => /error/i.test(l)), app.logs.filter((l) => /error/i.test(l)).join(' | '));
} finally {
  await app.close();
  dropCred();
}
const fails = results.filter((r) => !r).length;
console.log(fails ? `${fails} FAILED` : `all ${results.length} passed`);
process.exit(fails ? 1 : 0);
