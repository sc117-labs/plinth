// Real-window screenshots of the shared web search settings dialog: the built app (custom-protocol) with its own
// Tauri window and real Rust commands, in an isolated profile with a throw-away library and credential prefix. No key
// is created or saved and the owner's profile, library and credentials are never touched.
//   cargo build -p plinth-desktop --features custom-protocol
//   node tools/shoot-web-search.mjs <output directory>
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { launch } from './drive.mjs';
import { WORK } from './workdir.mjs';

const out = process.argv[2] || path.join(WORK, 'tmp/web-search-dialog');
mkdirSync(out, { recursive: true });
const base = path.join(WORK, 'tmp/web-search-shot');
const profile = path.join(base, 'profile');
const lib = path.join(base, 'library');
rmSync(base, { recursive: true, force: true });
mkdirSync(profile, { recursive: true });
mkdirSync(lib, { recursive: true });
const win = (p) => p.replace(/\//g, '\\');
writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
  schema: 1, library_roots: [win(lib)], active_library: win(lib),
  endpoints: ['https://hf-mirror.com', 'https://huggingface.co'], gateway_port: 17879, language: 'zh-CN', telemetry: false,
}));
writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
  theme: 'light', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: {} },
}));

const app = await launch({
  data: profile, port: 9341,
  env: { PLINTH_CRED_TARGET: 'Plinth/test-web-search-shot', PLINTH_ENGINE_SCAN: win(lib), PLINTH_CHECK_DELAY_SECS: '99999' },
});
const { page } = app;
const shot = async (name) => { await page.mouse.move(2, 2); await page.waitForTimeout(120); await page.screenshot({ path: path.join(out, name) }); };
const openDialog = async () => {
  await page.click('#chat-tools-button');
  await page.waitForSelector('#chat-tools [data-action="chat-search-settings"]');
  await page.click('#chat-tools [data-action="chat-search-settings"]');
  await page.waitForFunction(() => document.querySelector('#dlg-chat-search')?.open);
  await page.waitForTimeout(300);
};
const closeDialog = async () => {
  await page.click('#dlg-chat-search [data-action="chat-search-close"]');
  await page.waitForFunction(() => !document.querySelector('#dlg-chat-search')?.open);
  await page.waitForTimeout(150);
};
const setLang = async (lang) => {
  await page.evaluate(async (l) => { const m = await import('/js/main.js'); await m.changeLanguage(l); }, lang);
  await page.waitForTimeout(350);
};
const setTheme = async (theme) => {
  await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
  await page.waitForTimeout(300);
};
const pickBrave = async () => {
  await page.click('#dlg-chat-search label[for="chat-search-brave"]');
  await page.waitForSelector('#chat-search-key');
  await page.waitForTimeout(200);
};
try {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(3000);
  await page.evaluate(() => { location.hash = '#/chat'; });
  await page.waitForSelector('#chat-tools-button', { timeout: 30000 });
  await page.waitForTimeout(500);
  await openDialog();
  const auto = await page.evaluate(() => ({
    provider: document.querySelector('#chat-search-auto')?.checked ? 'auto' : document.querySelector('#dlg-chat-search input[name="chat-search-provider"]:checked')?.value,
    tiles: document.querySelectorAll('#dlg-chat-search .chat-search-provider').length,
    keyField: !!document.querySelector('#chat-search-key'),
    dialogOpen: !!document.querySelector('#dlg-chat-search')?.open,
  }));
  console.log(JSON.stringify(auto));
  await shot('web-search-dialog-zh-CN-auto-light.png');
  await pickBrave();
  await shot('web-search-dialog-zh-CN-light.png');
  await setTheme('dark');
  await shot('web-search-dialog-zh-CN-dark.png');
  await closeDialog();
  await setLang('en');
  await setTheme('light');
  await openDialog();
  await shot('web-search-dialog-en-auto-light.png');
  await pickBrave();
  await shot('web-search-dialog-en-light.png');
  await setTheme('dark');
  await shot('web-search-dialog-en-dark.png');
  const picked = await page.evaluate(() => ({
    provider: document.querySelector('#dlg-chat-search input[name="chat-search-provider"]:checked')?.value,
    keyField: !!document.querySelector('#chat-search-key'),
    link: document.querySelector('[data-action="chat-search-key-link"]')?.dataset?.url,
    title: document.querySelector('#chat-search-title')?.textContent,
  }));
  console.log(JSON.stringify(picked));
  console.log(`screenshots in ${out}`);
} finally {
  await app.close();
}
