// Measures the layout of every page and dialog with populated data: what a person sees as "the edges don't line up".
//   node tools/ui-geometry.mjs [--out dir] [--only regex] [--variants a,b] [--shots]
// Writes <out>/geometry.json and prints one block per page. Exit 1 when anything is found. Needs Edge and playwright-core
// (PLINTH_PLAYWRIGHT_FROM, as in ui-in-edge.mjs); no app process, no build, no model, no user data.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { openUi } from './ui-in-edge.mjs';

const rest = process.argv.slice(2);
const arg = (n, d) => (rest.includes(n) ? rest[rest.indexOf(n) + 1] : d);
const out = resolve(arg('--out', 'target/ui-geometry'));
const only = new RegExp(arg('--only', '.'));
const shots = rest.includes('--shots');
const seed = readFileSync(fileURLToPath(new URL('./ui-geometry-seed.js', import.meta.url)), 'utf8');

const VARIANTS = {
  'zh-light': ['zh-CN', 'light', [1280, 820]], 'en-dark': ['en', 'dark', [1280, 820]],
  'zh-narrow': ['zh-CN', 'dark', [640, 760]], 'en-narrow': ['en', 'light', [480, 760]],
  'en-short': ['en', 'light', [1100, 560]], 'zh-short': ['zh-CN', 'dark', [1100, 560]],
};
const PAGES = ['workspace', 'workspace/instances', 'models/downloaded', 'models/find', 'engines', 'prepare', 'prepare/config', 'downloads', 'chat', 'monitor/api', 'monitor/bench', 'monitor/logs', 'settings', 'settings/network', 'settings/remote', 'settings/storage', 'settings/general', 'settings/project', 'help/help', 'help/feedback'];

const hash = async (p, h) => { await p.evaluate((h) => { location.hash = h; }, h); await p.waitForTimeout(700); };
const click = async (p, sel) => { await p.locator(sel).filter({ visible: true }).first().click({ timeout: 3000 }); await p.waitForTimeout(600); };
const openChat = async (p, title) => {
  await hash(p, '#/chat');
  if (await p.locator('[data-action="chats-drawer"]').filter({ visible: true }).count()) await click(p, '[data-action="chats-drawer"]');
  await click(p, `text=${title}`);
};
const PI = (zh) => (zh ? 'Pi：整理下载文件夹' : 'Pi: tidy the downloads folder');
const LONG = (zh) => (zh ? '两周日语入门计划' : 'Two week Japanese plan');
const DIALOGS = {
  'chat-long': (p, zh) => openChat(p, LONG(zh)),
  'chat-pi': (p, zh) => openChat(p, PI(zh)),
  'chat-pi-drawer': async (p, zh) => { await openChat(p, PI(zh)); await click(p, '#chat-pi-open'); },
  'chat-pi-full': async (p, zh) => { await openChat(p, PI(zh)); await click(p, '#chat-pi-open'); await click(p, '[data-pi-permission=full]'); },
  'chat-options': async (p, zh) => { await openChat(p, LONG(zh)); await click(p, '[data-view=chat] [data-action*=option]'); },
  'chat-assistants': async (p, zh) => { await hash(p, '#/chat'); await click(p, `text=${zh ? '全部助手' : 'All assistants'}`); },
  'chat-tools': async (p) => { await hash(p, '#/chat'); await click(p, '[data-view=chat] [data-action*=tools]'); },
  'model-detail': async (p) => { await hash(p, '#/models/find'); await click(p, '[data-action=model-detail], [data-action=model-open], [data-action=model-files]'); },
  'model-remove': async (p) => { await hash(p, '#/models/downloaded'); await click(p, '[data-action=asset-remove], [data-action=lib-remove], [data-action$=remove]'); },
  update: async (p) => { await hash(p, '#/workspace'); await click(p, '#update-badge'); },
  guide: async (p) => { await hash(p, '#/engines'); await click(p, '#guide-open'); },
  'custom-engine': async (p) => { await hash(p, '#/engines'); await click(p, 'details.eng-dev > summary'); await click(p, '[data-action=custom-engine-open]'); },
  'engine-install': async (p) => { await hash(p, '#/engines'); await click(p, '[data-action=eng-install]'); },
  byok: async (p) => { await hash(p, '#/settings'); await click(p, '[data-group=network]'); await click(p, '[data-action=byok-open]'); },
  onboarding: async (p) => { await p.evaluate(() => window.__plinth.onboarding.open(0, true)); await p.waitForTimeout(900); },
  'instance-log': async (p) => { await hash(p, '#/instances'); await click(p, '[data-action=ins-logs]'); },
  'download-detail': async (p) => { await hash(p, '#/downloads'); await click(p, '[data-view=downloads] summary, [data-view=downloads] [data-action*=detail]'); },
  'params-model': (p) => hash(p, `#/models/params/${encodeURIComponent('Qwen/Qwen2.5-7B-Instruct-GGUF/main/Qwen2.5-7B-Instruct-Q4_K_M.gguf')}`),
};

/** Runs in the page. Every finding names the elements with a short selector so it can be found again. */
function measure() {
  const found = [];
  const add = (kind, el, detail) => found.push({ kind, at: name(el), detail });
  const name = (el) => {
    const one = (e) => e.tagName.toLowerCase() + (e.id ? `#${e.id}` : '') + [...e.classList].slice(0, 3).map((c) => `.${c}`).join('') + (e.dataset?.action ? `[${e.dataset.action}]` : '');
    const text = (el.getAttribute('aria-label') || el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 30);
    return `${el.parentElement ? `${one(el.parentElement)} > ` : ''}${one(el)}${text ? ` "${text}"` : ''}`;
  };
  // Only what a person can see now: inside the open overlay if one is modal, and not hidden in any ancestor.
  const modal = [...document.querySelectorAll('dialog[open]')].pop() || [...document.querySelectorAll('[popover]:popover-open')].pop();
  const root = modal || document.body;
  const visible = (el) => {
    if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1 && r.right > 0 && r.left < innerWidth && !el.closest('[inert], .sr-only');
  };
  const rect = (el) => el.getBoundingClientRect();
  const all = [...root.querySelectorAll('*')].filter(visible);
  // A control as it is drawn: a radio or checkbox is measured on the label around it.
  const drawn = (el) => (el.matches('input[type=radio], input[type=checkbox]') ? el.closest('label') || el.labels?.[0] || el : el);
  const CLICK = 'button, a[href], summary, input:not([type=hidden]), select, textarea, [role=button], [role=tab]';
  const clickables = [...new Set(all.filter((e) => e.matches(CLICK)).map(drawn))];
  const inText = (el) => el.matches('a[href], button.link') && el.parentElement.matches('p, li, span, td') && el.parentElement.textContent.trim().length > el.textContent.trim().length + 4;

  // 1. click targets under 32px
  for (const el of clickables) {
    const r = rect(el);
    if (inText(el) || el.matches('input[type=range]')) continue;
    if (r.height < 31.5 || r.width < 31.5) add('target<32', el, `${Math.round(r.width)}x${Math.round(r.height)}`);
  }

  // 2. clickable things with no visible frame or surface at rest
  const painted = (c) => c && c !== 'transparent' && !/rgba?\(.*[,/] ?0\)$/.test(c);
  const framed = (el) => {
    const s = getComputedStyle(el);
    if (painted(s.backgroundColor) || s.backgroundImage !== 'none' || s.boxShadow !== 'none') return true;
    return ['Top', 'Bottom'].every((side) => parseFloat(s[`border${side}Width`]) > 0 && s[`border${side}Style`] !== 'none' && painted(s[`border${side}Color`]));
  };
  // Not buttons by design: form fields, navigation (rail and tabs show where you are), rows of a list or a menu that are
  // picked as a whole, and links inside a sentence.
  const EXEMPT = 'input, select, textarea, .rail-item, .view-tabs .tab, .chat-menu-item, .chat-row-main, .doc-row, .assistant-open, .assistant-pick, .cover-choice, .chat-model, .seg label, .check, label.switch, .switch, .md-link, .settings-nav button, .acc-head, .chat-pi-full-default-opt, #status-pill, .chat-tools-row label';
  for (const el of clickables) {
    if (el.matches(EXEMPT) || inText(el) || el.closest('.chat-menu-item, .seg')) continue;
    // a row or card that is one big button may carry its frame on the box around it
    if (framed(el) || (rect(el).width > 200 && el.parentElement && framed(el.parentElement))) continue;
    add('bare-clickable', el, '');
  }
  for (const el of clickables) {
    if (el.matches('button, a[href], summary') && !el.textContent.trim() && !el.getAttribute('aria-label') && !el.getAttribute('aria-labelledby')) add('no-name', el, '');
    if (el.matches('button, summary') && !el.textContent.trim() && !el.title) add('icon-no-tooltip', el, '');
  }

  // 3. controls on one row that differ in height or centre
  const CONTROL = '.btn, .icon-btn, .seg, .input, select, .chip.tier, button.hint, button.link, .switch, summary.btn';
  const controls = all.filter((e) => e.matches(CONTROL) && !e.parentElement.closest(CONTROL) && !e.matches('textarea'));
  const rowOf = (el) => {
    let p = el.parentElement;
    while (p && p !== document.body) {
      const s = getComputedStyle(p);
      if (controls.some((c) => c !== el && p.contains(c))) return /flex|grid/.test(s.display) || p.children.length > 1 ? p : null;
      p = p.parentElement;
    }
    return null;
  };
  const seen = new Set();
  for (const a of controls) {
    const row = rowOf(a);
    if (!row) continue;
    for (const b of controls) {
      if (a === b || !row.contains(b) || seen.has(`${controls.indexOf(b)}-${controls.indexOf(a)}`)) continue;
      const x = rect(a), y = rect(b);
      const overlap = Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top);
      const gap = Math.max(x.left, y.left) - Math.min(x.right, y.right);
      // side by side on one line, close enough to read as one row
      if (overlap < Math.min(x.height, y.height) * 0.6 || gap < -1 || gap > 160) continue;
      seen.add(`${controls.indexOf(a)}-${controls.indexOf(b)}`);
      const dh = Math.abs(x.height - y.height), dc = Math.abs(x.top + x.height / 2 - y.top - y.height / 2);
      if (dh > 1.5 || dc > 1.5) add('row-misaligned', a, `${Math.round(x.height)} vs ${Math.round(y.height)}px, centre off ${dc.toFixed(1)}: ${name(b)}`);
    }
  }

  // 4. a label off the middle of the control beside it
  for (const l of all.filter((e) => e.matches('.lbl, .chat-pi-mode .lbl, label.lbl'))) {
    const c = l.nextElementSibling;
    if (!c || !visible(c) || !c.matches(CONTROL)) continue;
    const x = rect(l), y = rect(c);
    if (x.right > y.left + 1) continue;
    const dc = Math.abs(x.top + x.height / 2 - y.top - y.height / 2);
    if (dc > 2) add('label-off-centre', l, `${dc.toFixed(1)}px`);
  }

  // 5. cards that almost share an edge
  const cards = all.filter((e) => e.matches('.card, .slab'));
  for (const [i, a] of cards.entries()) {
    for (const b of cards.slice(i + 1)) {
      if (a.contains(b) || b.contains(a)) continue;
      const x = rect(a), y = rect(b);
      const stacked = x.bottom <= y.top || y.bottom <= x.top;
      const beside = x.right <= y.left || y.right <= x.left;
      for (const [on, edge, d] of [[stacked, 'left', x.left - y.left], [stacked, 'right', x.right - y.right], [beside, 'top', x.top - y.top]]) {
        if (on && Math.abs(d) > 1 && Math.abs(d) < 9) add('card-edge', a, `${edge} off ${d.toFixed(1)}px: ${name(b)}`);
      }
    }
  }

  // 6. text cut off or touching its box
  for (const el of all) {
    const s = getComputedStyle(el);
    const own = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (own && s.overflowX !== 'visible' && s.textOverflow !== 'ellipsis' && s.overflowX !== 'auto' && s.overflowX !== 'scroll' && el.scrollWidth > el.clientWidth + 1) add('clipped', el, `${el.scrollWidth}>${el.clientWidth}`);
    if (own && s.overflowY === 'hidden' && !s.webkitLineClamp.match(/\d/) && el.scrollHeight > el.clientHeight + 2 && el.clientHeight > 0) add('clipped', el, `height ${el.scrollHeight}>${el.clientHeight}`);
    // words that are only for a screen reader (a narrow toolbar) do not touch anything
    if (el.matches('.btn, .chip, .badge') && ![...el.children].some((c) => getComputedStyle(c).position === 'absolute')) {
      const r = rect(el);
      const range = document.createRange();
      range.selectNodeContents(el);
      const t = range.getBoundingClientRect();
      if (t.width && (t.left - r.left < 3 || r.right - t.right < 3)) add('text-touches', el, `${(t.left - r.left).toFixed(0)}/${(r.right - t.right).toFixed(0)}px`);
    }
  }
  if (document.documentElement.scrollWidth > innerWidth) add('page-scrolls-sideways', document.body, `${document.documentElement.scrollWidth}`);

  // 7. radius outside the tokens
  const tokens = getComputedStyle(document.documentElement);
  const allowed = new Set(['0px', '50%', ...['tile', 'day-box', 'row', 'panel', 'card', 'slab', 'full'].map((n) => tokens.getPropertyValue(`--radius-${n}`).trim())]);
  for (const el of all.filter((e) => e.matches('button, .card, .chip, .badge, .input, .notice, .seg, summary'))) {
    for (const r of getComputedStyle(el).borderRadius.split(' ')) if (!allowed.has(r)) add('radius-off-token', el, r);
  }
  return found;
}

mkdirSync(out, { recursive: true });
const variants = arg('--variants', Object.keys(VARIANTS).join(',')).split(',');
const report = {};
const note = async (app, id) => {
  const list = await app.page.evaluate(measure);
  if (list.length) report[id] = list;
  if (shots) await app.page.screenshot({ path: resolve(out, `${id}.png`) });
};
for (const tag of variants) {
  const [lang, theme, size] = VARIANTS[tag];
  const open = async () => {
    const app = await openUi({ viewport: { width: size[0], height: size[1] }, seed: new Function(`(${seed})(${JSON.stringify({ lang })});`), hash: '#/workspace' });
    await app.lang(lang);
    await app.theme(theme);
    await app.page.waitForTimeout(400);
    return app;
  };
  let app = await open();
  for (const name of PAGES) {
    const id = `${tag}__${name.replace('/', '-')}`;
    if (!only.test(id)) continue;
    await hash(app.page, `#/${name}`);
    await app.theme(theme);
    await app.page.waitForTimeout(250);
    await note(app, id);
  }
  await app.browser.close();
  for (const [name, run] of Object.entries(DIALOGS)) {
    const id = `${tag}__d-${name}`;
    if (!only.test(id)) continue;
    app = await open();
    try {
      await run(app.page, lang === 'zh-CN');
      await app.theme(theme);
      await app.page.waitForTimeout(400);
      await note(app, id);
    } catch (e) { report[id] = [{ kind: 'not-reached', at: name, detail: String(e.message).split('\n')[0] }]; }
    await app.browser.close();
  }
}
writeFileSync(resolve(out, 'geometry.json'), JSON.stringify(report, null, 1));
const kinds = {};
for (const [id, list] of Object.entries(report)) {
  console.log(`\n${id}`);
  for (const f of list) { kinds[f.kind] = (kinds[f.kind] || 0) + 1; console.log(`  ${f.kind}  ${f.at}  ${f.detail}`); }
}
console.log('\n', JSON.stringify(kinds));
process.exitCode = Object.keys(report).length ? 1 : 0;
