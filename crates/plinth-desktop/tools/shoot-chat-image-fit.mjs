// Issue #781: the composer's picture fitting, in the real app (not mini-dom) — a picture over the limit is made smaller
// before it is sent, the chip says so and offers the original, and an animation is refused in words that say why.
//   node tools/shoot-chat-image-fit.mjs <outDir>
// Build first: cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//
// The pictures are real bytes a browser decoder accepts, written here so the shot needs no asset from anywhere else:
// a single-frame noise PNG over the 10 MB picture limit (it goes through the real FileReader, the real <img> decode and
// the real canvas, so the shrink is the shipped path, not a stub), and a two-frame APNG over the limit (the head reader
// sees the acTL and refuses it — an animation is never made smaller). They go in through the real `#chat-file` input.
import { randomBytes } from 'node:crypto';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { deflateSync } from 'node:zlib';
import { fileURLToPath } from 'node:url';
import { demoChats } from './demo-chats.mjs';
import { launch } from './drive.mjs';
import { FIT } from './layout-audit.mjs';
import { WORK } from './workdir.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.argv[2] || path.join(here, '../screenshots/781');
mkdirSync(out, { recursive: true });
const files = path.join(WORK, 'tmp', 'chat-image-fit');
mkdirSync(files, { recursive: true });

// --- the pictures -----------------------------------------------------------------------------------------------
const SIG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) { let c = n; for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; t[n] = c; }
  return t;
})();
const crc32 = (buf) => { let c = 0xffffffff; for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (type, data) => {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
};
// Noise, so the deflated image stays over the limit instead of compressing away; one filter byte (0) per scanline.
const rawNoise = (w, h) => {
  const per = 1 + w * 3;
  const raw = Buffer.alloc(per * h);
  const pix = randomBytes(w * h * 3);
  for (let y = 0; y < h; y += 1) pix.copy(raw, y * per + 1, y * w * 3, (y + 1) * w * 3);
  return raw;
};
const ihdr = (w, h) => { const b = Buffer.alloc(13); b.writeUInt32BE(w, 0); b.writeUInt32BE(h, 4); b[8] = 8; b[9] = 2; return b; }; // 8-bit truecolour
// A single-frame PNG, `width`×`height`, over 10 MB: a picture the composer can and must make smaller.
const noisePng = (w, h) => Buffer.concat([SIG, chunk('IHDR', ihdr(w, h)), chunk('IDAT', deflateSync(rawNoise(w, h), { level: 1 })), chunk('IEND', Buffer.alloc(0))]);
// An animated PNG: acTL then one fcTL+fdAT pair per frame. Over 10 MB, so the head reader sees an animation it must not touch.
const apng = (w, h, frames) => {
  const parts = [SIG, chunk('IHDR', ihdr(w, h))];
  const actl = Buffer.alloc(8);
  actl.writeUInt32BE(frames, 0);
  actl.writeUInt32BE(0, 4);
  parts.push(chunk('acTL', actl));
  let seq = 0;
  for (let f = 0; f < frames; f += 1) {
    const fctl = Buffer.alloc(26);
    fctl.writeUInt32BE(seq, 0);
    fctl.writeUInt32BE(w, 4);
    fctl.writeUInt32BE(h, 8);
    fctl.writeUInt16BE(100, 20); // 100 ms per frame
    fctl.writeUInt16BE(1000, 22);
    parts.push(chunk('fcTL', fctl));
    seq += 1;
    const seqBuf = Buffer.alloc(4);
    seqBuf.writeUInt32BE(seq, 0);
    parts.push(chunk('fdAT', Buffer.concat([seqBuf, deflateSync(rawNoise(w, h), { level: 1 })])));
    seq += 1;
  }
  parts.push(chunk('IEND', Buffer.alloc(0)));
  return Buffer.concat(parts);
};

const big = noisePng(2400, 1800); // ~12.9 MB, single frame: shrinks
const spin = apng(1800, 1200, 2); // ~12.9 MB, two frames: refused as an animation
const longName = 'a-very-long-descriptive-photo-name-from-the-camera-roll-2027-01-01-final-export.png';
writeFileSync(path.join(files, 'big.png'), big);
writeFileSync(path.join(files, 'spin.png'), spin);
writeFileSync(path.join(files, longName), big);
console.log(`big.png ${(big.length / 1e6).toFixed(1)} MB, spin.png ${(spin.length / 1e6).toFixed(1)} MB`);

// --- the shot ---------------------------------------------------------------------------------------------------
// One throw-away profile and library root inside it: the demo backend reads its settings from here, so nothing points
// at the owner's library or installed app.
const data = mkdtempSync(path.join(WORK, 'tmp', '781-profile-'));
const library = path.join(data, 'library');
mkdirSync(library, { recursive: true });
writeFileSync(path.join(data, 'settings.json'), JSON.stringify({
  schema: 1, library_roots: [library], library_root: library, active_library: library, library_root_chosen: true,
  onboarding: { done: true, step: 8, choices: {} }, ui_language: 'zh-CN', theme: 'dark', gateway_port: 19399,
}));
const app = await launch({ port: 9299, data });
const { page, logs } = app;
const go = async (n) => { await page.evaluate((n) => { location.hash = `#/${n}`; }, n); await page.waitForTimeout(700); };
const click = (sel, o) => page.click(sel, { timeout: 8000, ...o });
const theme = (t) => page.evaluate((t) => { document.documentElement.dataset.theme = t; }, t);
const lang = (l) => page.evaluate(async (l) => { const m = await import('./js/main.js'); await m.changeLanguage(l); }, l);
const fit = async (label) => { const f = await page.evaluate(FIT); if (f.length) console.log(`FIT ${label}:\n  ${f.join('\n  ')}`); };
const state = () => page.evaluate(async () => (await import('./js/store.js')).S.instance.state);
// The chip only carries its "send original" button once the picture has been read, decoded and drawn smaller.
const waitFitted = async () => { for (let i = 0; i < 200; i += 1) { if (await page.$('.attach-fit[data-action="chat-attach-original"]')) return true; await page.waitForTimeout(250); } return false; };
const clearChips = async () => { for (let i = 0; i < 8 && (await page.$('.attach-chip')); i += 1) { await click('.attach-remove'); await page.waitForTimeout(150); } };

let problems = 0;
try {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.waitForTimeout(2500);
  if (await page.$('#onb [data-action="onb-skip"]')) { await click('#onb [data-action="onb-skip"]'); await page.waitForTimeout(400); }

  // A vision-capable demo model has to be running for the composer to take a picture at all.
  await go('models/find');
  await page.fill('#q', 'Qwen2.5-0.5B');
  await click('[data-action="models-search"]');
  await page.waitForTimeout(700);
  await click('[data-action="model-use"] >> nth=0');
  await page.waitForTimeout(600);
  await go('prepare');
  await page.waitForTimeout(500);
  const run = await page.$('[data-action="prep-run"][data-mode="prepare_and_start"]');
  if (run) await run.click();
  for (let i = 0; i < 120 && (await state()) !== 'running'; i += 1) await page.waitForTimeout(500);
  if ((await state()) !== 'running') throw new Error(`the demo model did not start (state ${await state()})`);

  await demoChats(page);
  await go('chat');
  await page.waitForTimeout(1200);

  // Both languages, both themes: the shrunk chip with its one control.
  for (const [language, themeName, note, button] of [['zh-CN', 'dark', '已从', '发送原图'], ['zh-CN', 'light', '已从', '发送原图'], ['en', 'dark', 'shrunk from', 'Send original'], ['en', 'light', 'shrunk from', 'Send original']]) {
    await clearChips();
    await lang(language);
    await theme(themeName);
    await page.waitForTimeout(300);
    await page.setInputFiles('#chat-file', path.join(files, 'big.png'));
    if (!(await waitFitted())) { problems += 1; console.log(`${language}/${themeName}: the picture was not made smaller`); continue; }
    await page.waitForTimeout(400);
    await theme(themeName); // the language switch can repaint; hold the theme for the shot
    const meta = await page.$eval('.attach-chip .t-meta', (e) => e.innerText.trim()).catch(() => '');
    const btn = await page.$eval('.attach-fit[data-action="chat-attach-original"]', (e) => e.innerText.trim()).catch(() => '');
    console.log(`${language}/${themeName}: meta="${meta}" button="${btn}"`);
    if (!meta.includes(note) || !btn.includes(button)) problems += 1;
    const label = `chat-image-fit-${language}-${themeName}`;
    fit(label);
    await page.screenshot({ path: `${out}/${label}.png` });
  }

  // An animation over the limit: refused in one short line, in both languages and themes, and never drawn smaller.
  await clearChips();
  for (const [language, themeName, word] of [['zh-CN', 'dark', '动图'], ['zh-CN', 'light', '动图'], ['en', 'dark', 'animations'], ['en', 'light', 'animations']]) {
    await lang(language);
    await theme(themeName);
    await page.waitForTimeout(300);
    await page.evaluate(() => { const i = document.querySelector('#chat-file'); i.value = ''; });
    await page.setInputFiles('#chat-file', path.join(files, 'spin.png'));
    let why = '';
    for (let i = 0; i < 80; i += 1) { why = await page.$eval('.attach-error', (e) => e.innerText.trim()).catch(() => ''); if (why) break; await page.waitForTimeout(250); }
    console.log(`${language}/${themeName} animation refusal: ${why}`);
    if (!why.includes(word)) { problems += 1; console.log(`the animation was not refused in words about animation (${language})`); }
    if (await page.$('.attach-fit') || await page.$('.attach-chip')) { problems += 1; console.log('an animation was made smaller or left a chip behind'); }
    // Let the toast leave so the shot shows the refusal in the place it stays.
    await page.waitForTimeout(3400);
    await theme(themeName);
    const label = `chat-image-fit-animation-${language}-${themeName}`;
    fit(label);
    await page.screenshot({ path: `${out}/${label}.png` });
  }

  // Long file name at a narrow width: the remove button stays inside the chip with its icon centred in its circle,
  // and the chip and its one control stay inside the composer in both languages.
  await page.setViewportSize({ width: 820, height: 800 });
  await page.waitForTimeout(500);
  for (const [language, themeName] of [['zh-CN', 'dark'], ['en', 'light']]) {
    await clearChips();
    await lang(language);
    await theme(themeName);
    await page.waitForTimeout(300);
    await page.evaluate(() => { const i = document.querySelector('#chat-file'); i.value = ''; });
    await page.setInputFiles('#chat-file', path.join(files, longName));
    if (!(await waitFitted())) { problems += 1; console.log(`${language}/${themeName} long: the picture was not made smaller`); continue; }
    await page.waitForTimeout(400);
    await theme(themeName);
    const geo = await page.evaluate(() => {
      const chip = document.querySelector('.attach-chip.has-fit');
      const remove = chip?.querySelector('.attach-remove');
      const icon = remove?.querySelector('svg');
      const fitButton = chip?.querySelector('.attach-fit');
      const area = document.querySelector('#chat-attach-area');
      if (!chip || !remove || !icon || !fitButton || !area) return null;
      const c = chip.getBoundingClientRect(), r = remove.getBoundingClientRect(), i = icon.getBoundingClientRect();
      const f = fitButton.getBoundingClientRect(), a = area.getBoundingClientRect();
      return {
        meta: chip.querySelector('.t-meta')?.textContent || '',
        nameShown: chip.querySelector('.attach-name')?.textContent === chip.querySelector('.attach-name')?.title,
        removeInsideChip: r.left >= c.left && r.right <= c.right && r.top >= c.top && r.bottom <= c.bottom,
        iconInsideRemove: i.left >= r.left && i.right <= r.right && i.top >= r.top && i.bottom <= r.bottom,
        iconCentered: Math.abs((i.left + i.right) / 2 - (r.left + r.right) / 2) <= 1 && Math.abs((i.top + i.bottom) / 2 - (r.top + r.bottom) / 2) <= 1,
        chipInsideArea: c.left >= a.left - 1 && c.right <= a.right + 1,
        buttonInsideChip: f.left >= c.left && f.right <= c.right,
      };
    });
    console.log(`${language}/${themeName} long chip:`, JSON.stringify(geo));
    if (!geo || !geo.removeInsideChip || !geo.iconInsideRemove || !geo.iconCentered || !geo.chipInsideArea || !geo.buttonInsideChip) {
      problems += 1;
      console.log('long chip geometry check failed');
    }
    const label = `chat-image-fit-long-${language}-${themeName}`;
    fit(label);
    await page.screenshot({ path: `${out}/${label}.png` });
  }

  console.log(problems ? `${problems} check(s) did not hold` : 'ok');
} finally {
  const errors = logs.filter((l) => l.includes('pageerror'));
  if (errors.length) console.log(errors.join('\n'));
  await app.close();
}
console.log(`${out}/chat-image-fit-zh-CN-dark.png`);