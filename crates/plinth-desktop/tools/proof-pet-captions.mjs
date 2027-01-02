// Real-window proof for the desktop pet's Live caption bubbles (Tauri/WebView2, demo backend).
//   cargo build -p plinth-desktop --features "custom-protocol mock-backend"
//   node tools/proof-pet-captions.mjs [outDir]
// Runs the built app in an isolated profile (update_mode remind, no staged update, never the installed
// Plinth), drives the Live call fixtures, and checks the click-through caption window, character fade,
// streaming/final replacement, long replies, the six-second clear, mute/call-end/hide/menu clears,
// edge placement and following the pet, focus/taskbar styles, OS-level click-through, and persistence.
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launch, exe } from './drive.mjs';
import { avatarProofSeed } from './avatar-proof-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(process.argv[2] || path.join(here, '..', 'screenshots', 'live-pet-captions'));
mkdirSync(out, { recursive: true });

let passed = 0, problems = 0;
function check(name, ok, detail = '') {
  if (ok) { passed += 1; console.log(`ok   ${name}`); }
  else { problems += 1; console.log(`FAIL ${name}${detail ? `  -- ${detail}` : ''}`); }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let nextPort = 9530;
let activePid = 0;
const ps = (command, timeout = 15000) => execFileSync('powershell', ['-NoProfile', '-Command', `[Console]::OutputEncoding=[Text.Encoding]::UTF8; ${command}`], { encoding: 'utf8', timeout }).trim();
const psQuoted = (p) => `'${String(p).replace(/'/g, "''")}'`;

function getScreens() {
  const raw = ps(`Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Screen]::AllScreens | ForEach-Object { [pscustomobject]@{ Primary=\$_.Primary; BX=\$_.Bounds.X; BY=\$_.Bounds.Y; BW=\$_.Bounds.Width; BH=\$_.Bounds.Height; WX=\$_.WorkingArea.X; WY=\$_.WorkingArea.Y; WW=\$_.WorkingArea.Width; WH=\$_.WorkingArea.Height } } | ConvertTo-Json -Compress`);
  const parsed = JSON.parse(raw);
  return (Array.isArray(parsed) ? parsed : [parsed]).map((s) => ({
    primary: !!s.Primary,
    bounds: { x: s.BX, y: s.BY, w: s.BW, h: s.BH },
    work: { x: s.WX, y: s.WY, w: s.WW, h: s.WH },
  }));
}

function windowsOf(pid) {
  const raw = ps(`
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class CapWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern long GetWindowLongPtr(IntPtr h, int i);
  public struct RECT { public int L,T,R,B; }
  public static string Dump(uint want) {
    var sb = new StringBuilder();
    EnumWindows((h,l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == want) {
        var t = new StringBuilder(256); GetWindowText(h, t, 256);
        var c = new StringBuilder(256); GetClassName(h, c, 256);
        RECT r; GetWindowRect(h, out r);
        sb.AppendLine("W|" + h.ToInt64() + "|" + (IsWindowVisible(h) ? "1" : "0") + "|" + t.ToString().Replace("|", "/") + "|" + c.ToString().Replace("|", "/") + "|" + r.L + "," + r.T + "," + r.R + "," + r.B + "|" + GetWindowLongPtr(h, -20).ToString("X"));
      }
      return true;
    }, IntPtr.Zero);
    return sb.ToString();
  }
}
"@
[CapWin]::Dump(${pid})`);
  return raw.split(/\r?\n/).filter((l) => l.startsWith('W|')).map((line) => {
    const parts = line.split('|');
    const [l, t, r, b] = parts[5].split(',').map(Number);
    return { hwnd: Number(parts[1]), visible: parts[2] === '1', title: parts[3], cls: parts[4], rect: { x: l, y: t, w: r - l, h: b - t, right: r, bottom: b }, ex: parseInt(parts[6], 16) };
  });
}

function windowRegionBox(hwnd) {
  const raw = ps(`
Add-Type @"
using System; using System.Runtime.InteropServices;
public class CapRgn {
  [DllImport("user32.dll")] public static extern int GetWindowRgn(IntPtr hWnd, IntPtr hRgn);
  [DllImport("gdi32.dll")] public static extern IntPtr CreateRectRgn(int l, int t, int r, int b);
  [DllImport("gdi32.dll")] public static extern int GetRgnBox(IntPtr hrgn, out RECT r);
  [DllImport("gdi32.dll")] public static extern bool DeleteObject(IntPtr h);
  public struct RECT { public int L, T, R, B; }
  public static string Box(IntPtr hwnd) {
    var rgn = CreateRectRgn(0, 0, 0, 0);
    int type = GetWindowRgn(hwnd, rgn);
    RECT r; GetRgnBox(rgn, out r);
    DeleteObject(rgn);
    return type + "|" + r.L + "," + r.T + "," + r.R + "," + r.B;
  }
}
"@
[CapRgn]::Box([IntPtr]${hwnd})`).trim();
  const [type, rect] = raw.split('|');
  if (!rect) return { type: Number(type), w: 0, h: 0 };
  const [l, t, r, b] = rect.split(',').map(Number);
  return { type: Number(type), x: l, y: t, w: r - l, h: b - t };
}

function foregroundWindow() {
  const raw = ps(`
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class CapFg {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  public static string Get() {
    var h = GetForegroundWindow(); uint p; GetWindowThreadProcessId(h, out p);
    var t = new StringBuilder(256); GetWindowText(h, t, 256);
    var c = new StringBuilder(256); GetClassName(h, c, 256);
    return h.ToInt64() + "|" + p + "|" + t + "|" + c;
  }
}
"@
[CapFg]::Get()`);
  const [hwnd, pid, title, cls] = raw.split('|');
  return { hwnd: Number(hwnd), pid: Number(pid), title, cls };
}

function setWindowZ(pid, title, mode, rect = null) {
  const after = mode === 'topmost' ? '-1' : '-2';
  const move = rect ? `SetWindowPos(hwnd, new IntPtr(${after}), ${rect.x}, ${rect.y}, ${rect.w}, ${rect.h}, 0x0040 | 0x0010);` : `SetWindowPos(hwnd, new IntPtr(${after}), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010);`;
  ps(`
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class CapZ {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  public static void Go(uint want, string title, IntPtr after, bool move, int x, int y, int w, int h) {
    EnumWindows((hw,l) => {
      uint p; GetWindowThreadProcessId(hw, out p);
      if (p == want) { var t = new StringBuilder(256); GetWindowText(hw, t, 256); if (t.ToString() == title) { if (move) SetWindowPos(hw, after, x, y, w, h, 0x0040 | 0x0010); else SetWindowPos(hw, after, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010); return false; } }
      return true;
    }, IntPtr.Zero);
  }
}
"@
[CapZ]::Go(${pid}, ${psQuoted(title)}, [IntPtr]::new(${after}), ${rect ? '$true' : '$false'}, ${rect ? rect.x : 0}, ${rect ? rect.y : 0}, ${rect ? rect.w : 0}, ${rect ? rect.h : 0})`);
}

function raisePetAndCaptions(pid) {
  setWindowZ(pid, 'Plinth pet', 'topmost');
  setWindowZ(pid, 'Plinth pet captions', 'topmost');
}

function mouseClick(x, y, button = 'left') {
  const down = button === 'right' ? 0x0008 : 0x0002;
  const up = button === 'right' ? 0x0010 : 0x0004;
  ps(`Add-Type @"
using System; using System.Runtime.InteropServices;
public class CapMouse {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
}
"@
[CapMouse]::SetCursorPos(${Math.round(x)}, ${Math.round(y)}) | Out-Null; Start-Sleep -Milliseconds 60; [CapMouse]::mouse_event(${down},0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [CapMouse]::mouse_event(${up},0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 60`);
}

function mouseWheel(x, y, delta) {
  ps(`Add-Type @"
using System; using System.Runtime.InteropServices;
public class CapWheel {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
}
"@
[CapWheel]::SetCursorPos(${Math.round(x)}, ${Math.round(y)}) | Out-Null; Start-Sleep -Milliseconds 60; [CapWheel]::mouse_event(0x0800,0,0,[uint32]${delta >>> 0},[UIntPtr]::Zero); Start-Sleep -Milliseconds 60`);
}

function mouseDrag(x1, y1, x2, y2, steps = 8) {
  const pts = [];
  for (let i = 1; i <= steps; i++) {
    const t = i / steps;
    pts.push(`[CapDrag]::SetCursorPos(${Math.round(x1 + (x2 - x1) * t)}, ${Math.round(y1 + (y2 - y1) * t)}) | Out-Null; Start-Sleep -Milliseconds 45;`);
  }
  ps(`Add-Type @"
using System; using System.Runtime.InteropServices;
public class CapDrag {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
}
"@
[CapDrag]::SetCursorPos(${Math.round(x1)}, ${Math.round(y1)}) | Out-Null; Start-Sleep -Milliseconds 80; [CapDrag]::mouse_event(0x0002,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 100; ${pts.join(' ')} [CapDrag]::mouse_event(0x0004,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 100`);
}

function readMenu(pid) {
  const raw = ps(`
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class CapMenu {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetMenuItemID(IntPtr h, int pos);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetMenuStringW(IntPtr h, uint item, StringBuilder sb, int max, uint flags);
  [DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr h, uint item, uint flags);
  [DllImport("user32.dll")] public static extern bool GetMenuItemRect(IntPtr hwnd, IntPtr hmenu, uint item, out RECT r);
  public struct RECT { public int L,T,R,B; }
  public static string Dump(uint want) {
    IntPtr mw = IntPtr.Zero;
    EnumWindows((h,l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == want) { var c = new StringBuilder(64); GetClassName(h, c, 64); if (c.ToString() == "#32768") { mw = h; return false; } }
      return true;
    }, IntPtr.Zero);
    if (mw == IntPtr.Zero) return "";
    var hm = SendMessageW(mw, 0x01E1, IntPtr.Zero, IntPtr.Zero);
    var sb = new StringBuilder();
    int n = GetMenuItemCount(hm);
    for (int i = 0; i < n; i++) {
      uint id = GetMenuItemID(hm, i);
      var s = new StringBuilder(256);
      GetMenuStringW(hm, (uint)i, s, 256, 0x400);
      uint st = GetMenuState(hm, (uint)i, 0x400);
      RECT r; GetMenuItemRect(IntPtr.Zero, hm, (uint)i, out r);
      sb.AppendLine("M|" + i + "|" + id + "|" + st.ToString("X") + "|" + s.ToString().Replace("|", "/") + "|" + r.L + "," + r.T + "," + r.R + "," + r.B);
    }
    return sb.ToString();
  }
}
"@
[CapMenu]::Dump(${pid})`);
  return raw.split(/\r?\n/).filter((l) => l.startsWith('M|')).map((line) => {
    const p = line.split('|');
    const [l, t, r, b] = p[5].split(',').map(Number);
    return { index: Number(p[1]), id: Number(p[2]), state: parseInt(p[3], 16), label: p[4], rect: { x: l, y: t, w: r - l, h: b - t } };
  });
}

async function waitMenu(pid, label, timeout = 4000) {
  const until = Date.now() + timeout;
  while (Date.now() < until) {
    const items = readMenu(pid);
    if (items.some((m) => m.label === label)) return items;
    await sleep(120);
  }
  return [];
}

function sendMenuClose(pid) {
  try {
    ps(`Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class CapCloseMenu {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
  public static int Go(uint want) {
    int closed = 0;
    EnumWindows((h,l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == want) {
        var c = new StringBuilder(64); GetClassName(h, c, 64);
        if (c.ToString() == "#32768") {
          PostMessageW(h, 0x001F, IntPtr.Zero, IntPtr.Zero);
          PostMessageW(h, 0x0100, new IntPtr(0x1B), IntPtr.Zero);
          PostMessageW(h, 0x0101, new IntPtr(0x1B), IntPtr.Zero);
          var owner = GetWindow(h, 4);
          if (owner != IntPtr.Zero) PostMessageW(owner, 0x001F, IntPtr.Zero, IntPtr.Zero);
          closed++;
        }
      }
      return true;
    }, IntPtr.Zero);
    return closed;
  }
}
"@
[CapCloseMenu]::Go(${pid})`);
  } catch { /* closing is best effort */ }
}
async function closeMenuAndWait(pid, timeout = 2000) {
  const until = Date.now() + timeout;
  while (Date.now() < until) {
    if (readMenu(pid).length === 0) return true;
    sendMenuClose(pid);
    await sleep(150);
  }
  return readMenu(pid).length === 0;
}

function screenCapture(x, y, w, h, file) {
  const target = file.replace(/\\/g, '/');
  ps(`Add-Type -AssemblyName System.Drawing; $b = New-Object System.Drawing.Bitmap ${Math.round(w)},${Math.round(h)}; $g = [System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen(${Math.round(x)}, ${Math.round(y)}, 0, 0, $b.Size); $b.Save(${psQuoted(target)})`, 15000);
}

function openBackdrop(color, marker, bounds) {
  const script = `Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $f = New-Object System.Windows.Forms.Form; $f.FormBorderStyle='None'; $f.StartPosition='Manual'; $f.Bounds=New-Object System.Drawing.Rectangle(${bounds.x}, ${bounds.y}, ${bounds.w}, ${bounds.h}); $f.BackColor=[System.Drawing.ColorTranslator]::FromHtml('#${color}'); $f.ShowInTaskbar=$false; $f.Text='captions proof backdrop'; $f.Add_Shown({ [System.IO.File]::WriteAllText(${psQuoted(marker)}, '1') }); [System.Windows.Forms.Application]::Run($f)`;
  return spawn('powershell', ['-NoProfile', '-WindowStyle', 'Hidden', '-Command', script], { stdio: 'ignore', windowsHide: true });
}
async function withBackdrop(color, bounds, fn) {
  const marker = path.join(os.tmpdir(), `plinth-captions-backdrop-${process.pid}-${Date.now()}.ready`);
  try { rmSync(marker, { force: true }); } catch { /* ignore */ }
  const proc = openBackdrop(color, marker, bounds);
  try {
    for (let i = 0; i < 60 && !existsSync(marker); i++) await sleep(50);
    if (!existsSync(marker)) throw new Error('proof backdrop did not appear');
    await sleep(350);
    return await fn();
  } finally {
    try { proc.kill(); } catch { /* already gone */ }
    await sleep(220);
    try { rmSync(marker, { force: true }); } catch { /* ignore */ }
  }
}

function treeCpu(pid) {
  const script = `$all = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId; $ids = New-Object System.Collections.Generic.List[int]; $ids.Add(${pid}); $changed=$true; while($changed){ $changed=$false; foreach($p in $all){ if($ids.Contains([int]$p.ParentProcessId) -and -not $ids.Contains([int]$p.ProcessId)){ $ids.Add([int]$p.ProcessId); $changed=$true } } }; $sum=0.0; foreach($id in $ids){ try { $pr=Get-Process -Id $id -ErrorAction Stop; $sum += $pr.TotalProcessorTime.TotalMilliseconds } catch {} }; $sum; $ids.Count`;
  const lines = ps(script, 15000).split(/\r?\n/);
  return { ms: Number(lines[lines.length - 2]), procs: Number(lines[lines.length - 1]) };
}
async function measureCpu(label, pid, seconds = 6) {
  const t0 = Date.now();
  const a = treeCpu(pid);
  await sleep(seconds * 1000);
  const b = treeCpu(pid);
  const wall = Date.now() - t0;
  const delta = b.ms - a.ms;
  const pct = (delta / wall) * 100;
  console.log(`cpu   ${label}: ${delta.toFixed(1)} ms over ${wall} ms = ${pct.toFixed(3)}% of one core (${b.procs} processes)`);
  return { deltaMs: Math.round(delta * 10) / 10, wallMs: wall, pctOfOneCore: Math.round(pct * 1000) / 1000, processes: b.procs };
}

function walkFiles(dir, found = []) {
  for (const entry of readdirSync(dir)) {
    const full = path.join(dir, entry);
    let st;
    try { st = statSync(full); } catch { continue; }
    if (st.isDirectory()) walkFiles(full, found);
    else found.push(full);
  }
  return found;
}
function findTextInProfile(profile, marker) {
  const needle = Buffer.from(marker, 'utf8');
  const hits = [];
  for (const file of walkFiles(profile)) {
    let st;
    try { st = statSync(file); } catch { continue; }
    if (st.size > 30 * 1024 * 1024) continue;
    let buf;
    try { buf = readFileSync(file); } catch { continue; }
    if (buf.includes(needle)) hits.push(path.relative(profile, file));
  }
  return hits;
}

function makeProfile(work, { visible = false, captions = undefined } = {}) {
  const profile = mkdtempSync(path.join(os.tmpdir(), 'plinth-captions-proof-'));
  const lib = path.join(profile, 'library');
  mkdirSync(lib, { recursive: true });
  writeFileSync(path.join(profile, 'settings.json'), JSON.stringify({
    gateway_port: 39880, active_library: lib, library_roots: [lib], endpoints: [], source_order: 'huggingface_only', github_mirrors: [],
    update_mode: 'remind', update_endpoint: '', update_sources: [], update_last_check_ms: Date.now(), hf_update_check: false,
  }, null, 2));
  writeFileSync(path.join(profile, 'desktop-ui.json'), JSON.stringify({
    theme: 'dark', ui_language: 'zh-CN', onboarding: { done: true, step: 8, choices: {} },
    update_mode: 'remind', update_endpoint: '', update_sources: [], update_last_check_ms: Date.now(),
    close_to_tray: false, hf_update_check: false,
  }, null, 2));
  const petPrefs = { visible, size: 'medium', avatar: 'chan', position: [work.x + Math.round((work.w - 264) / 2), work.y + Math.max(260, Math.min(work.h - 320, Math.round(work.h * 0.36)))] };
  if (captions !== undefined) petPrefs.captions = captions;
  writeFileSync(path.join(profile, 'desktop-pet.json'), JSON.stringify(petPrefs));
  rmSync(path.join(profile, 'updates'), { recursive: true, force: true });
  return { profile, lib, petPrefs };
}

async function injectLive(page) {
  const src = avatarProofSeed.toString();
  await page.evaluate(({ src }) => {
    window.events = {};
    const realCore = window.__TAURI__.core;
    window.__TAURI__.core = { ...realCore, invoke: realCore.invoke.bind(realCore) };
    const realEvent = window.__TAURI__.event;
    const realEmit = realEvent.emit.bind(realEvent);
    window.__proofEmit = (name, payload) => {
      try { Promise.resolve(realEmit(name, structuredClone(payload))).catch(() => {}); } catch { /* gone */ }
    };
    new Function(`return (${src});`)()({ fakeMic: true, status: 'ready', history: 'empty' });
  }, { src });
}
async function applyDisplay(page, lang, theme) {
  await page.evaluate(async ([l, th]) => {
    const m = await import('./js/main.js');
    await m.setTheme(th, true);
    await m.changeLanguage(l);
  }, [lang, theme]);
  await page.waitForSelector('[data-action="live-open-personalize"]');
  await sleep(200);
}
async function launchProofApp(profile, { fixture = false, lang = 'zh-CN', theme = 'dark' } = {}) {
  const app = await launch({ port: nextPort++, offscreen: true, data: profile });
  activePid = app.proc.pid;
  // keepOffscreen finishes about 6 s after launch; wait it out so it never moves a pet created later.
  await sleep(fixture ? 13000 : 8000);
  if (fixture) {
    await app.page.click('#onb [data-action="onb-skip"]', { timeout: 1200 }).catch(() => {});
    await sleep(150);
    await injectLive(app.page);
    await app.page.evaluate(() => { location.hash = '#/live'; });
    await app.page.waitForSelector('#live-stage', { timeout: 8000 });
    await applyDisplay(app.page, lang, theme);
  } else {
    await app.page.waitForSelector('body', { timeout: 8000 });
  }
  return app;
}

async function petPageOf(page) {
  for (let i = 0; i < 80; i++) {
    const p = page.context().pages().find((x) => !x.isClosed() && x.url().includes('pet.html'));
    if (p) {
      try {
        await p.waitForSelector('#pet-root', { timeout: 1000 });
        await p.waitForFunction(() => !!document.querySelector('#pet-canvas')?.dataset.frame, null, { timeout: 2000 });
        return p;
      } catch { /* loading */ }
    }
    await sleep(100);
  }
  throw new Error('desktop pet window did not open');
}
async function bubblePageOf(page, timeout = 4000) {
  const until = Date.now() + timeout;
  while (Date.now() < until) {
    const p = page.context().pages().find((x) => !x.isClosed() && x.url().includes('pet-captions.html'));
    if (p) {
      try {
        await p.waitForSelector('#pet-captions', { timeout: 1000 });
        await p.waitForFunction(() => window.__TAURI_INTERNALS__?.metadata?.currentWebview?.label === 'pet-captions', null, { timeout: 1000 });
        return p;
      } catch { /* page still loading */ }
    }
    await sleep(80);
  }
  return null;
}
async function petStatus(page) {
  return page.evaluate(async () => window.__TAURI__.core.invoke('pet_status', {}));
}
async function callState(page) {
  return page.evaluate(async () => {
    const m = await import('./js/live/call.js');
    return { status: m.call.state.status, active: !!(m.call.state.session), muted: !!m.call.muted, playing: !!m.call.playback?.playing };
  });
}
async function startCall(page) {
  await page.evaluate(async () => {
    const m = await import('./js/live/call.js');
    if (!m.isActive() && !m.starting) await m.start({});
  });
  await page.waitForFunction(async () => {
    const m = await import('./js/live/call.js');
    return m.call.state.status === 'listening';
  }, null, { timeout: 8000 });
  await sleep(250);
}
async function stopCall(page) {
  const st = await callState(page);
  if (!st.active && st.status === 'idle') return;
  await page.click('#live-stop-btn').catch(() => {});
  await page.waitForFunction(async () => {
    const m = await import('./js/live/call.js');
    return m.call.state.status === 'idle' && !m.call.state.session;
  }, null, { timeout: 6000 });
  await sleep(300);
}
async function setMuted(page, on) {
  await page.evaluate(async (v) => {
    const m = await import('./js/live/call.js');
    m.setMuted(v);
  }, on);
  await page.waitForFunction(async (v) => {
    const m = await import('./js/live/call.js');
    return !!m.call.muted === v;
  }, on, { timeout: 3000 });
  await sleep(200);
}
const emit = (page, ev) => page.evaluate((ev) => window.emitMock('live://event', ev), ev);
async function waitUser(bubble, text, timeout = 3000) {
  await bubble.waitForFunction((t) => document.getElementById('pet-bubble-user-text')?.innerText === t, text, { timeout });
}
async function waitModel(bubble, text, timeout = 3000) {
  await bubble.waitForFunction((t) => document.getElementById('pet-bubble-model-text')?.innerText === t, text, { timeout });
}
async function roleSpans(bubble, role) {
  return bubble.evaluate((r) => [...document.querySelectorAll(`#pet-bubble-${r}-text .live-caption-char`)].map((s) => ({
    text: s.textContent,
    opacity: s.style.opacity === '' ? 1 : Number(s.style.opacity),
    raw: s.style.opacity,
    old: s.dataset.proofOld || '',
    rect: (() => { const b = s.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, top: b.top, bottom: b.bottom }; })(),
  })), role);
}
async function waitRevealDone(bubble, role, timeout = 1200) {
  await bubble.waitForFunction((r) => {
    const spans = [...document.querySelectorAll(`#pet-bubble-${r}-text .live-caption-char`)];
    return spans.length > 0 && spans.every((s) => s.style.opacity === '' || Number(s.style.opacity) >= 0.999);
  }, role, { timeout });
}
async function markSpans(bubble, role, attr) {
  await bubble.evaluate(([r, a]) => {
    [...document.querySelectorAll(`#pet-bubble-${r}-text .live-caption-char`)].forEach((s, i) => { s.dataset[a] = String(i); });
  }, [role, attr]);
}
async function clearByMute(page) {
  const st = await callState(page);
  if (!st.active) return;
  await setMuted(page, true);
  for (let i = 0; i < 30; i++) {
    const s = await petStatus(page);
    if (!s.captions_window || s.captions_window.visible === false) break;
    await sleep(60);
  }
  await setMuted(page, false);
  // The screenshot states keep a model delta streaming without ending the turn; clear the fixture's
  // accumulator so the next state starts a clean model reply.
  await page.evaluate(async () => {
    const m = await import('./js/live/call.js');
    m.call.state.currentText = '';
  });
  await sleep(180);
}
async function setStreamingCaption(page, user, model, { exact = true } = {}) {
  await clearByMute(page);
  await emit(page, { type: 'live.transcript', role: 'user', final: true, text: user });
  await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: model }], audio: 'x' });
  const bubble = await bubblePageOf(page);
  if (!bubble) throw new Error('caption window did not open');
  await waitUser(bubble, user);
  if (exact) await waitModel(bubble, model);
  else await bubble.waitForFunction((tail) => (document.getElementById('pet-bubble-model-text')?.innerText || '').includes(tail), [...model].slice(-6).join(''), { timeout: 4000 });
  await waitRevealDone(bubble, 'user');
  if (exact) await waitRevealDone(bubble, 'model');
  await sleep(exact ? 450 : 900);
  return bubble;
}
async function bubbleMetrics(bubble) {
  return bubble.evaluate(() => {
    const root = document.getElementById('pet-captions');
    const bubbles = document.getElementById('pet-captions-bubbles');
    const userWrap = document.getElementById('pet-bubble-user-wrap');
    const modelWrap = document.getElementById('pet-bubble-model-wrap');
    const userBubble = userWrap?.querySelector('.pet-bubble');
    const modelBubble = modelWrap?.querySelector('.pet-bubble');
    const userText = document.getElementById('pet-bubble-user-text');
    const modelText = document.getElementById('pet-bubble-model-text');
    const css = (el) => el ? getComputedStyle(el) : null;
    const rect = (el) => el ? (() => { const b = el.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, right: b.right, bottom: b.bottom }; })() : null;
    const boxInfo = (el) => {
      if (!el) return null;
      const cs = css(el);
      const track = el.querySelector('.live-caption-track');
      const spans = [...el.querySelectorAll('.live-caption-char')];
      const hostRect = el.getBoundingClientRect();
      const visible = spans.map((s) => ({ s, r: s.getBoundingClientRect() })).filter(({ s, r }) => r.width > 0 && r.height > 0 && r.bottom > hostRect.top + 0.5 && r.top < hostRect.bottom - 0.5);
      const lineTops = [...new Set(visible.map(({ r }) => Math.round(r.top)))].sort((a, b) => a - b);
      const lines = lineTops.map((top) => visible.filter(({ r }) => Math.round(r.top) === top).map(({ s }) => s.style.opacity === '' ? 1 : Number(s.style.opacity)));
      return {
        rect: rect(el), maxHeight: cs.maxHeight, lineHeight: cs.lineHeight, overflowY: cs.overflowY, overflowX: cs.overflowX,
        scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
        trackTransform: track?.style.transform || '', visibleLines: lineTops.length, lines,
      };
    };
    const userCs = css(userBubble);
    const modelCs = css(modelBubble);
    const tailEl = modelWrap?.querySelector('.pet-bubble-tail');
    const tailCs = css(tailEl);
    return {
      placement: root?.dataset.placement || '', reduced: root?.dataset.reduced || '', lang: document.documentElement.lang,
      theme: document.documentElement.dataset.theme || '', leaving: !!root?.classList.contains('is-leaving'),
      bubblesHidden: !!bubbles?.hidden, userHidden: !!userWrap?.hidden, modelHidden: !!modelWrap?.hidden,
      userText: userText?.innerText || '', modelText: modelText?.innerText || '',
      userRect: rect(userBubble), modelRect: rect(modelBubble), userWrapRect: rect(userWrap), modelWrapRect: rect(modelWrap),
      user: { bg: userCs?.backgroundColor, color: userCs?.color, radius: userCs?.borderRadius, fontSize: userCs?.fontSize, lineHeight: userCs?.lineHeight, shadow: userCs?.boxShadow },
      model: { bg: modelCs?.backgroundColor, color: modelCs?.color, radius: modelCs?.borderRadius, fontSize: modelCs?.fontSize, lineHeight: modelCs?.lineHeight, shadow: modelCs?.boxShadow },
      tail: { bg: tailCs?.backgroundColor, clip: tailCs?.clipPath, w: tailCs?.width, h: tailCs?.height, bottom: tailCs?.bottom, top: tailCs?.top, display: tailCs?.display || '', rect: rect(tailEl) },
      bodyBg: css(document.body).backgroundColor, htmlBg: css(document.documentElement).backgroundColor,
      viewport: { w: innerWidth, h: innerHeight }, dpr: devicePixelRatio || 1,
      userBox: boxInfo(userText), modelBox: boxInfo(modelText),
    };
  });
}

const rectsIntersect = (a, b) => !!a && !!b && a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
const globalRect = (r, pos, dpr = 1) => r ? {
  x: pos[0] + r.x * dpr, y: pos[1] + r.y * dpr, w: r.w * dpr, h: r.h * dpr,
  right: pos[0] + r.right * dpr, bottom: pos[1] + r.bottom * dpr,
} : null;

function shadowRoomOk(m) {
  const rects = [m.userRect, m.modelRect].filter((r) => r && r.w > 0 && r.h > 0);
  if (!rects.length) return false;
  const left = Math.min(...rects.map((r) => r.x));
  const right = Math.max(...rects.map((r) => r.x + r.w));
  const top = Math.min(...rects.map((r) => r.y));
  const bottom = Math.max(...rects.map((r) => r.y + r.h));
  return left >= 18 && m.viewport.w - right >= 18 && top >= 12 && m.viewport.h - bottom >= 24;
}

async function petVisualBounds(pet) {
  return pet.evaluate(() => {
    const dpr = devicePixelRatio || 1;
    const avatar = document.getElementById('pet-root')?.dataset.avatar || 'orb';
    const win = { w: innerWidth, h: innerHeight };
    if (avatar === 'chan') {
      const c = document.getElementById('pet-canvas');
      const r = c.getBoundingClientRect();
      const scale = Number(c.dataset.scale || 1) || 1;
      const visualTop = r.top + 9 * scale / dpr;
      const visualBottom = r.top + 91 * scale / dpr;
      return { avatar, dpr, visualTop, headTop: visualTop, visualBottom, win, canvas: { x: r.x, y: r.y, w: r.width, h: r.height, scale } };
    }
    const ring = document.querySelector('#pet-orb .pet-orb-ring.outer')?.getBoundingClientRect();
    const orb = document.getElementById('pet-orb')?.getBoundingClientRect();
    return {
      avatar, dpr, win,
      visualTop: ring ? ring.top : 0, headTop: ring ? ring.top : 0, visualBottom: ring ? ring.bottom : 0,
      orb: orb ? { x: orb.x, y: orb.y, w: orb.width, h: orb.height } : null,
    };
  });
}
const styleRules = {
  noActivate: 0x08000000,
  layered: 0x00080000,
  transparent: 0x00000020,
  toolWindow: 0x00000080,
  appWindow: 0x00040000,
};

async function openMenuForPet(page, pet) {
  await closeMenuAndWait(activePid);
  const box = await pet.locator('#pet-root').boundingBox();
  const st = await petStatus(page);
  if (st.window?.position) {
    // Put the OS cursor at the pet's centre so the native menu opens next to it.
    ps(`Add-Type 'using System.Runtime.InteropServices; public class CapCur { [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); }'; [CapCur]::SetCursorPos(${st.window.position[0] + 132}, ${st.window.position[1] + 132}) | Out-Null`);
    await sleep(120);
  }
  await pet.mouse.click(box.x + box.width / 2, box.y + box.height / 2, { button: 'right' });
  await sleep(250);
}

function captureUnion(region, file) {
  const x = Math.max(0, Math.floor(region.x));
  const y = Math.max(0, Math.floor(region.y));
  const right = Math.min(region.maxRight, Math.ceil(region.x + region.w));
  const bottom = Math.min(region.maxBottom, Math.ceil(region.y + region.h));
  screenCapture(x, y, Math.max(1, right - x), Math.max(1, bottom - y), file);
}

// ---------------------------------------------------------------------------------------------------------
async function main() {
  const screens = getScreens();
  const primary = screens.find((s) => s.primary) || screens[0];
  const work = primary.work;
  const bounds = primary.bounds;
  const marker = '失败的用例和原因';
  const { profile, petPrefs } = makeProfile(work);
  console.log(`profile ${profile}  screen ${bounds.w}x${bounds.h}  work ${work.x},${work.y} ${work.w}x${work.h}`);
  check('isolated profile uses update_mode remind with no parked update and the debug build, not installed Plinth',
    profile.startsWith(os.tmpdir()) && !/AppData[\\/]Local[\\/]Programs[\\/]Plinth/i.test(exe),
    `exe=${exe}`);

  let app;
  const pageErrors = [];
  const watch = (p, label) => {
    p.on('pageerror', (e) => pageErrors.push(`${label}: ${e.message}`));
    p.on('console', (m) => { if (m.type() === 'error') pageErrors.push(`${label} console: ${m.text()}`); });
  };
  try {
    app = await launchProofApp(profile, { fixture: true });
    const page = app.page;
    watch(page, 'main');
    // Updater stays in remind mode with no staged package and no update chip.
    const uiPrefs = JSON.parse(readFileSync(path.join(profile, 'desktop-ui.json'), 'utf8'));
    const pending = ['pending.json', 'pending.bin'].filter((n) => existsSync(path.join(profile, 'updates', n)));
    await page.waitForFunction(() => window.__plinth?.S?.settings?.update_mode === 'remind', null, { timeout: 10000 }).catch(() => {});
    const badge = await page.evaluate(() => ({
      mode: window.__plinth?.S?.settings?.update_mode || '',
      visible: document.querySelector('#update-badge')?.hidden === false,
      text: document.body.innerText,
      settings: window.__plinth?.S?.settings ? { update_mode: window.__plinth.S.settings.update_mode, library_root: window.__plinth.S.settings.library_root } : null,
    }));
    check('profile updater is remind with no pending package and no update chip',
      uiPrefs.update_mode === 'remind' && pending.length === 0 && badge.mode === 'remind' && !badge.visible && !/Downloading update|Update ready|正在下载更新|更新已就绪/.test(badge.text),
      JSON.stringify({ mode: uiPrefs.update_mode, pending, badge: { mode: badge.mode, visible: badge.visible } }));

    // Open the pet (hidden by default) and check captions default on, no bubble window while silent.
    const beforeStatus = await petStatus(page);
    check('captions are on by default even when the pet prefs file has no captions key and the pet is off', beforeStatus.captions === true && beforeStatus.visible === false && beforeStatus.window === undefined, JSON.stringify({ captions: beforeStatus.captions, visible: beforeStatus.visible }));
    await page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_visible', { req: { visible: true } }));
    const pet = await petPageOf(page);
    watch(pet, 'pet');
    await sleep(400);
    const withPet = await petStatus(page);
    check('showing the pet alone creates no caption window and writes no caption text',
      withPet.visible === true && !withPet.captions_window && !page.context().pages().some((p) => p.url().includes('pet-captions.html')));
    // Idle CPU with no caption text on the workspace page (Live stage animations are off): no caption page exists.
    await page.evaluate(() => { location.hash = '#/workspace'; });
    await sleep(1100);
    const idleCpu = await measureCpu('pet visible, no bubble window/timer', app.proc.pid, 6);
    check('idle CPU is near zero when there is no caption text (< 8% of one core; no bubble window or timer)', idleCpu.pctOfOneCore >= 0 && idleCpu.pctOfOneCore < 8, JSON.stringify(idleCpu));
    await page.evaluate(() => { location.hash = '#/live'; });
    await page.waitForSelector('#live-stage', { timeout: 8000 });
    await sleep(350);
    await startCall(page);
    await sleep(500);
    check('a listening call with nothing said still shows only the pet (no caption window)',
      !page.context().pages().some((p) => p.url().includes('pet-captions.html')) && !(await petStatus(page)).captions_window);

    // ---- first user partial: appears above the pet, click-through, focus unchanged, styles ----
    const fgBefore = foregroundWindow();
    await emit(page, { type: 'live.transcript', role: 'user', final: false, text: '帮我看看' });
    let bubble = await bubblePageOf(page);
    if (!bubble) throw new Error('caption window did not open for the user partial');
    watch(bubble, 'captions');
    await waitUser(bubble, '帮我看看');
    await waitRevealDone(bubble, 'user');
    await sleep(250);
    const fgAfter = foregroundWindow();
    check('the caption window does not take keyboard focus when it appears', fgBefore.hwnd === fgAfter.hwnd && fgAfter.title !== 'Plinth pet captions', JSON.stringify({ before: fgBefore, after: fgAfter }));
    let st = await petStatus(page);
    let wins = windowsOf(app.proc.pid);
    let capWin = wins.find((w) => w.title === 'Plinth pet captions');
    let petWin = wins.find((w) => w.title === 'Plinth pet');
    let m = await bubbleMetrics(bubble);
    const visual117 = await petVisualBounds(pet);
    const expectedAboveTop = petWin ? petWin.rect.y + Math.round((visual117.visualTop - 11 - 186) * visual117.dpr) : NaN;
    check('caption window is a separate 376x208 always-on-top transparent window centred above the pet, inside the work area',
      !!capWin && !!petWin && capWin.visible && capWin.rect.w === 376 && capWin.rect.h === 208
      && Math.abs(capWin.rect.x - (petWin.rect.x + 132 - 188)) <= 1
      && Math.abs(capWin.rect.y - expectedAboveTop) <= 1
      && capWin.rect.x >= work.x && capWin.rect.right <= work.x + work.w && capWin.rect.y >= work.y && capWin.rect.bottom <= work.y + work.h,
      JSON.stringify({ cap: capWin, pet: petWin, expectedAboveTop, st: st.captions_window }));
    check('caption window has no-activate, click-through, tool-window styles and no taskbar/Alt-Tab appwindow flag',
      !!capWin && (capWin.ex & styleRules.noActivate) !== 0 && (capWin.ex & styleRules.transparent) !== 0 && (capWin.ex & styleRules.layered) !== 0
      && (capWin.ex & styleRules.toolWindow) !== 0 && (capWin.ex & styleRules.appWindow) === 0,
      capWin ? capWin.ex.toString(16) : 'no window');
    check('117-chan geometry is the expected 264px square with her head at 53px', visual117.avatar === 'chan' && visual117.win.w === 264 && Math.abs(visual117.visualTop - 53) <= 1, JSON.stringify(visual117));
    check('user bubble is right-aligned accent blue with white 14px text, 16px corners and a soft shadow; window is transparent',
      m.placement === 'above' && !m.bubblesHidden && !m.userHidden && m.modelHidden
      && m.userRect.x > 100 && m.userRect.right >= 340
      && m.user.bg === 'rgb(37, 99, 235)' && m.user.color === 'rgb(255, 255, 255)'
      && m.user.radius === '16px' && m.user.fontSize === '14px' && /rgba?\(/.test(m.user.shadow)
      && m.bodyBg === 'rgba(0, 0, 0, 0)' && m.htmlBg === 'rgba(0, 0, 0, 0)',
      JSON.stringify({ placement: m.placement, userRect: m.userRect, user: m.user, bg: m.bodyBg }));
    check('model bubble has a small downward tail and card tokens while user and model are positioned on opposite sides',
      m.tail.clip.includes('50% 100%') && m.tail.w === '14px' && m.tail.h === '9px' && m.userRect.x > m.modelRect.x,
      JSON.stringify(m.tail));
    check('caption container leaves room for the whole bubble shadow on every side (no rectangular clipping)',
      shadowRoomOk(m) && /rgba?\(/.test(m.user.shadow) && /rgba?\(/.test(m.model.shadow),
      JSON.stringify({ viewport: m.viewport, user: m.userRect, shadow: m.user.shadow }));

    // ---- reveal: only new characters animate; a large chunk finishes within ~400ms ----
    const oldCount = (await roleSpans(bubble, 'user')).length;
    const userLong = '帮我看看今天的测试结果整理成一份清单';
    const tChunk = Date.now();
    await emit(page, { type: 'live.transcript', role: 'user', final: false, text: userLong });
    await waitUser(bubble, userLong);
    const duringChunk = await roleSpans(bubble, 'user');
    const firstSampleMs = Date.now() - tChunk;
    const oldStillOpaque = duringChunk.slice(0, oldCount).every((s) => s.opacity >= 0.999);
    const newCount = duringChunk.length - oldCount;
    const newNotAllVisible = duringChunk.slice(oldCount).some((s) => s.opacity < 0.99);
    await waitRevealDone(bubble, 'user');
    const chunkMs = Date.now() - tChunk;
    console.log(`timing reveal: user chunk ${chunkMs} ms (first sample ${firstSampleMs} ms)`);
    check('streaming update keeps existing characters visible and reveals only the new suffix within ~400 ms',
      oldStillOpaque && newCount === [...userLong].length - oldCount && newNotAllVisible && chunkMs <= 520,
      JSON.stringify({ oldCount, newCount, firstSampleMs, chunkMs, oldStillOpaque, newNotAllVisible, sample: duringChunk.slice(0, 8) }));

    // final transcript replaces a partial: common prefix never replays, only the revised suffix fades in.
    const beforeFinal = await roleSpans(bubble, 'user');
    const userFinal = '帮我看看今天的测试结果，整理成一份清单。';
    const oldChars = [...userLong];
    const newChars = [...userFinal];
    let prefixLen = 0;
    while (prefixLen < oldChars.length && prefixLen < newChars.length && oldChars[prefixLen] === newChars[prefixLen]) prefixLen += 1;
    await sleep(120);
    const tFinal = Date.now();
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: userFinal });
    await waitUser(bubble, userFinal);
    const duringFinal = await roleSpans(bubble, 'user');
    const prefixKept = prefixLen > 0 && duringFinal.slice(0, prefixLen).every((s) => s.opacity >= 0.999);
    const suffixFades = duringFinal.slice(prefixLen).some((s) => s.opacity < 0.99);
    await waitRevealDone(bubble, 'user');
    const finalMs = Date.now() - tFinal;
    console.log(`timing reveal: user final ${finalMs} ms`);
    check('final transcript replacing a partial preserves existing prefix characters and only fades the new suffix',
      prefixLen > 0 && beforeFinal.length === oldChars.length && prefixKept && suffixFades && finalMs <= 520,
      JSON.stringify({ prefixLen, prefixKept, suffixFades, finalMs, sample: duringFinal.slice(Math.max(0, prefixLen - 2), prefixLen + 3).map((x) => ({ t: x.text, o: x.opacity })) }));

    // ---- model streaming, then final transcript replacing a partial ----
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的，' }], audio: 'x' });
    await waitModel(bubble, '好的，');
    await waitRevealDone(bubble, 'model');
    await sleep(120);
    const modelOld = (await roleSpans(bubble, 'model')).length;
    const midDelta = '我先看一下最新的测试日志，';
    const tModelChunk = Date.now();
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: midDelta }], audio: 'x' });
    await waitModel(bubble, `好的，${midDelta}`);
    const duringModel = await roleSpans(bubble, 'model');
    const modelOldOpaque = duringModel.slice(0, modelOld).every((s) => s.opacity >= 0.999);
    await waitRevealDone(bubble, 'model');
    const modelChunkMs = Date.now() - tModelChunk;
    console.log(`timing reveal: model chunk ${modelChunkMs} ms`);
    check('model streaming delta keeps old characters steady and fades only the new characters',
      modelOldOpaque && duringModel.slice(modelOld).some((s) => s.opacity < 0.99) && modelChunkMs <= 520,
      JSON.stringify({ modelOld, modelChunkMs, modelOldOpaque, sample: duringModel.slice(Math.max(0, modelOld - 2), modelOld + 3) }));
    const modelFinal = '好的，我先看一下最新的测试日志，然后把失败的用例和原因列出来。';
    await sleep(120);
    const tModelFinal = Date.now();
    await emit(page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: modelFinal });
    await waitModel(bubble, modelFinal);
    const modelAfterFinal = await roleSpans(bubble, 'model');
    const modelPrefixLen = [...`好的，${midDelta}`].length;
    const modelPrefixKept = modelAfterFinal.slice(0, modelPrefixLen).every((s) => s.opacity >= 0.999);
    const modelSuffixFades = modelAfterFinal.slice(modelPrefixLen).some((s) => s.opacity < 0.99);
    await waitRevealDone(bubble, 'model');
    await sleep(250);
    check('final spoken transcript preserves the existing prefix and fades only the newly revised suffix',
      modelAfterFinal.length === [...modelFinal].length && modelPrefixKept && modelSuffixFades && (Date.now() - tModelFinal) <= 900,
      JSON.stringify({ modelPrefixLen, count: modelAfterFinal.length, modelPrefixKept, modelSuffixFades }));

    // ---- late ASR final: a final arriving after the reply keeps the completed model bubble ----
    await clearByMute(page);
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '好的，我已经看过了。' }], audio: 'x' });
    bubble = await bubblePageOf(page);
    await waitModel(bubble, '好的，我已经看过了。');
    await waitRevealDone(bubble, 'model');
    await emit(page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '好的，我已经看过了。' });
    await sleep(250);
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '帮我看看这个报错' });
    await waitUser(bubble, '帮我看看这个报错');
    await sleep(180);
    m = await bubbleMetrics(bubble);
    check('a late ASR final arriving after the reply updates the user bubble without clearing the completed model bubble',
      !m.bubblesHidden && !m.userHidden && !m.modelHidden && m.userText === '帮我看看这个报错' && m.modelText === '好的，我已经看过了。',
      JSON.stringify({ user: m.userText, model: m.modelText, hidden: m.bubblesHidden }));

    // Next voice turn: the new answer starts before its ASR final. The old user bubble must not sit
    // beside the new answer, and the delayed final of the new turn then fills the new question.
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '第二个回答。' }], audio: 'x' });
    await waitModel(bubble, '第二个回答。');
    await sleep(150);
    m = await bubbleMetrics(bubble);
    check('when a new reply starts before its ASR final, the previous user caption is cleared from beside the new answer',
      !m.bubblesHidden && m.userHidden && !m.modelHidden && m.modelText === '第二个回答。' && m.userText === '',
      JSON.stringify({ userHidden: m.userHidden, model: m.modelText, user: m.userText }));
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '第二个问题' });
    await waitUser(bubble, '第二个问题');
    await sleep(150);
    m = await bubbleMetrics(bubble);
    check('the delayed final of the new turn adds its question without clearing the new reply',
      !m.bubblesHidden && !m.userHidden && !m.modelHidden && m.userText === '第二个问题' && m.modelText === '第二个回答。',
      JSON.stringify({ user: m.userText, model: m.modelText }));

    // ---- screenshots: chat bubbles, long reply, top edge, right edge in zh dark and light ----
    const captureState = async (stateName, userText, modelText, { exact = true } = {}) => {
      const b = await setStreamingCaption(page, userText, modelText, { exact });
      for (const [theme, color] of [['dark', '2E3A4F'], ['light', 'DFE3E6']]) {
        await applyDisplay(page, 'zh-CN', theme);
        await b.waitForFunction((th) => document.getElementById('pet-captions')?.dataset.theme === th, theme, { timeout: 3000 }).catch(() => {});
        await sleep(180);
        await withBackdrop(color, bounds, async () => {
          const s = await petStatus(page);
          const petPos = s.window?.position || [0, 0];
          const petSize = s.window?.size || [264, 264];
          const capPos = s.captions_window?.position || [0, 0];
          const capSize = s.captions_window?.size || [376, 208];
          const minX = Math.min(petPos[0], capPos[0]);
          const minY = Math.min(petPos[1], capPos[1]);
          const maxX = Math.max(petPos[0] + petSize[0], capPos[0] + capSize[0]);
          const maxY = Math.max(petPos[1] + petSize[1], capPos[1] + capSize[1]);
          const pad = 26;
          captureUnion({ x: minX - pad, y: minY - pad, w: maxX - minX + pad * 2, h: maxY - minY + pad * 2, maxRight: bounds.x + bounds.w, maxBottom: bounds.y + bounds.h }, path.join(out, `${stateName}-zh-${theme}.png`));
        });
      }
      await applyDisplay(page, 'zh-CN', 'dark');
      await b.waitForFunction(() => document.getElementById('pet-captions')?.dataset.theme === 'dark', null, { timeout: 3000 }).catch(() => {});
      return b;
    };

    bubble = await captureState('pet-captions', '帮我把今天的测试结果整理一下', '好的，我先看一下最新的测试日志，然后把失败的用例和原因列出来。');
    m = await bubbleMetrics(bubble);
    check('both bubbles render together in the normal state with the user on the right and model left with tail and full shadow room',
      !m.userHidden && !m.modelHidden && m.user.bg === 'rgb(37, 99, 235)' && m.model.bg === 'rgb(28, 29, 31)' && m.model.color === 'rgb(242, 243, 243)'
      && m.tail.clip.includes('50% 100%') && m.userRect.right > m.modelRect.right && shadowRoomOk(m),
      JSON.stringify({ user: m.user, model: m.model, tail: m.tail, viewport: m.viewport, userRect: m.userRect, modelRect: m.modelRect }));
    wins = windowsOf(app.proc.pid);
    capWin = wins.find((w) => w.title === 'Plinth pet captions');
    petWin = wins.find((w) => w.title === 'Plinth pet');
    const visualBoth = await petVisualBounds(pet);
    const bothTailTip = capWin ? capWin.rect.y + m.tail.rect.bottom * m.dpr : NaN;
    const bothHeadTop = petWin ? petWin.rect.y + visualBoth.visualTop * visualBoth.dpr : NaN;
    const chanGap = bothHeadTop - bothTailTip;
    check('117-chan tail tip sits about 10 to 12 px above her head (not 60 px), with the window overlapping the transparent header',
      chanGap >= 9.5 && chanGap <= 12.5 && !!capWin && capWin.rect.bottom > petWin.rect.y,
      JSON.stringify({ chanGap, bothTailTip, bothHeadTop, visual: visualBoth, cap: capWin?.rect, pet: petWin?.rect, tail: m.tail.rect }));

    // long reply: 3 lines max, older lines fade at top, no scrollbar; check both themes and screenshots
    const longUser = '这个报错是什么意思';
    const longModel = '这是引擎在加载模型的时候找不到对应的张量名称，通常是因为下载的量化文件和当前版本不匹配。请先在设置里检查模型目录，确认文件完整后重新启动，如果仍然失败就重新下载一次模型文件。';
    bubble = await captureState('pet-captions-long', longUser, longModel, { exact: false });
    m = await bubbleMetrics(bubble);
    const mb = m.modelBox;
    const firstLine = mb.lines?.[0] || [];
    const lastLine = mb.lines?.[mb.lines.length - 1] || [];
    check('long reply keeps at most 3 lines, hides overflow with no scrollbar, and fades the oldest visible line at the top',
      !!mb && mb.visibleLines >= 2 && mb.visibleLines <= 3 && mb.overflowY === 'hidden'
      && mb.scrollWidth <= mb.clientWidth && mb.scrollHeight <= mb.clientHeight + 1
      && Math.abs(parseFloat(mb.maxHeight) - 56.7) < 0.2
      && firstLine.some((o) => o > 0 && o < 0.75) && firstLine[firstLine.length - 1] > firstLine[0]
      && lastLine.every((o) => o >= 0.99),
      JSON.stringify({ visibleLines: mb?.visibleLines, maxHeight: mb?.maxHeight, overflowY: mb?.overflowY, scrollH: mb?.scrollHeight, clientH: mb?.clientHeight, firstLine: firstLine.slice(0, 8), firstTail: firstLine.slice(-3), last: lastLine.slice(0, 3) }));
    check('long reply prunes older lines from the DOM instead of keeping a scroll area',
      (await roleSpans(bubble, 'model')).length < [...longModel].length && m.modelBox.rect.h <= 58,
      JSON.stringify({ kept: (await roleSpans(bubble, 'model')).length, total: [...longModel].length, h: m.modelBox.rect.h }));
    check('long reply leaves the full shadow inside the caption window (no hard clip on light backgrounds)',
      shadowRoomOk(m), JSON.stringify({ viewport: m.viewport, user: m.userRect, model: m.modelRect }));

    // pet near the top edge: bubbles flip below the pet, still inside the work area
    await clearByMute(page);
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), [work.x + Math.round((work.w - 264) / 2), work.y + 4]);
    await sleep(350);
    bubble = await captureState('pet-captions-top', '早上好', '早上好，今天的天气不错，适合出门走走。');
    st = await petStatus(page);
    m = await bubbleMetrics(bubble);
    wins = windowsOf(app.proc.pid);
    capWin = wins.find((w) => w.title === 'Plinth pet captions');
    petWin = wins.find((w) => w.title === 'Plinth pet');
    const visualTopEdge = await petVisualBounds(pet);
    const userTopScreenY = capWin && m.userRect ? capWin.rect.y + m.userRect.y * m.dpr : NaN;
    const petBottomScreenY = petWin ? petWin.rect.y + visualTopEdge.visualBottom * visualTopEdge.dpr : NaN;
    const belowGap = userTopScreenY - petBottomScreenY;
    check('pet near the top edge keeps chat order (user above reply) directly below the pet, with the tail dropped so it never crosses the other bubble',
      m.placement === 'below' && m.tail.display === 'none' && !!capWin && !!petWin
      && m.userRect.y < m.modelRect.y && m.userRect.bottom <= m.modelRect.y + 0.5
      && capWin.rect.y + capWin.rect.h <= work.y + work.h && capWin.rect.x >= work.x
      && m.userRect.y >= 18 && m.userRect.y <= 22 && belowGap >= 9.5 && belowGap <= 12.5 && shadowRoomOk(m),
      JSON.stringify({ placement: m.placement, tail: m.tail, cap: capWin?.rect, pet: petWin?.rect, userRect: m.userRect, modelRect: m.modelRect, belowGap }));

    // near the right edge: bubbles shift left to stay on screen; pet still on screen
    const rightPos = [work.x + work.w - 264 - 4, work.y + Math.max(300, Math.min(work.h - 330, Math.round(work.h * 0.4)))];
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), rightPos);
    await sleep(350);
    bubble = await captureState('pet-captions-right', '帮我记住这个位置', '好的，我会跟着你移动，一直留在屏幕里面。');
    st = await petStatus(page);
    m = await bubbleMetrics(bubble);
    wins = windowsOf(app.proc.pid);
    capWin = wins.find((w) => w.title === 'Plinth pet captions');
    petWin = wins.find((w) => w.title === 'Plinth pet');
    const tailScreenX = capWin && m.tail.rect ? capWin.rect.x + (m.tail.rect.x + m.tail.rect.w / 2) * m.dpr : NaN;
    const petCenterScreenX = petWin ? petWin.rect.x + petWin.rect.w / 2 : NaN;
    check('pet near the right edge shifts the bubbles left so they stay inside the work area, with the tail still pointing at the pet',
      !!capWin && !!petWin && capWin.rect.right <= work.x + work.w - 8 && capWin.rect.x < petWin.rect.x + 132 - 188 + 1
      && petWin.rect.right <= work.x + work.w && capWin.rect.x >= work.x
      && Math.abs(tailScreenX - petCenterScreenX) <= 2 && shadowRoomOk(m),
      JSON.stringify({ cap: capWin?.rect, pet: petWin?.rect, work, tailScreenX, petCenterScreenX }));

    // Attention badge (#837) and caption bubbles coexist: show a failed task badge on the pet and
    // capture both together, checking the bubbles never cover the badge.
    const center = [petPrefs.position[0], petPrefs.position[1]];
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), center);
    await sleep(350);
    await emit(page, { type: 'live.agent.status', agent: { id: 'pi', name: 'Pi' }, run_id: 'run-fail-caption-proof', state: 'failed', folder: 'F:\\Projects\\site', started_ms: Date.now() - 40000, access: 'ask', access_fallback: false, line: '', line_code: '', steps: 2, lines: [], error: 'exit status 1' });
    await pet.waitForFunction(() => {
      const el = document.getElementById('pet-attention');
      return !!el && !el.hidden && el.dataset.kind === 'failed';
    }, null, { timeout: 5000 });
    const attentionBadge = await pet.evaluate(() => {
      const el = document.getElementById('pet-attention');
      const r = el.getBoundingClientRect();
      return { hidden: el.hidden, kind: el.dataset.kind, rect: { x: r.x, y: r.y, w: r.width, h: r.height, right: r.right, bottom: r.bottom } };
    });
    bubble = await captureState('pet-captions-attention', '任务完成了吗', '任务失败了，需要你点一下提醒处理。');
    m = await bubbleMetrics(bubble);
    st = await petStatus(page);
    wins = windowsOf(app.proc.pid);
    capWin = wins.find((w) => w.title === 'Plinth pet captions');
    petWin = wins.find((w) => w.title === 'Plinth pet');
    const petDpr = (await petVisualBounds(pet)).dpr;
    const badgeGlobal = petWin && attentionBadge.rect ? {
      x: petWin.rect.x + attentionBadge.rect.x * petDpr, y: petWin.rect.y + attentionBadge.rect.y * petDpr,
      w: attentionBadge.rect.w * petDpr, h: attentionBadge.rect.h * petDpr,
    } : null;
    const bubbleGlobals = capWin ? [m.userRect, m.modelRect, m.tail.rect].filter((r) => r && r.w > 0 && r.h > 0)
      .map((r) => globalRect(r, [capWin.rect.x, capWin.rect.y], m.dpr)) : [];
    check('the attention badge and caption bubbles show together and never cover each other (reply capped left of the badge)',
      !attentionBadge.hidden && attentionBadge.kind === 'failed' && !!badgeGlobal && !!capWin && !!petWin && !m.bubblesHidden
      && !!capWin && rectsIntersect(petWin.rect, capWin.rect)
      && bubbleGlobals.length >= 3 && bubbleGlobals.every((r) => !rectsIntersect(r, badgeGlobal))
      && rectsIntersect(badgeGlobal, petWin.rect) && m.placement === 'above' && shadowRoomOk(m),
      JSON.stringify({ badge: attentionBadge, badgeGlobal, bubbleGlobals, capRect: capWin?.rect, petRect: petWin?.rect, placement: m.placement, replyMax: st.captions_window }));
    await page.evaluate(async () => {
      const m = await import('./js/live/call.js');
      m.dismissRun();
    });
    await pet.waitForFunction(() => document.getElementById('pet-attention')?.hidden === true, null, { timeout: 5000 });

    // pet moving with bubbles visible: caption window follows via Moved events
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), center);
    await sleep(350);
    const capBeforeMove = (await petStatus(page)).captions_window?.position || [0, 0];
    const petBeforeMove = (await petStatus(page)).window?.position || [0, 0];
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), [center[0] - 180, center[1] + 20]);
    await sleep(350);
    const movedStatus = await petStatus(page);
    const capAfterMove = movedStatus.captions_window?.position || [0, 0];
    const petAfterMove = movedStatus.window?.position || [0, 0];
    check('caption window follows the pet when it moves (position updates with the pet, still above and centered)',
      Math.abs((petAfterMove[0] - petBeforeMove[0]) + 180) <= 2 && Math.abs((petAfterMove[1] - petBeforeMove[1]) - 20) <= 2
      && Math.abs((capAfterMove[0] - capBeforeMove[0]) + 180) <= 2 && Math.abs((capAfterMove[1] - capBeforeMove[1]) - 20) <= 2
      && capAfterMove[0] === petAfterMove[0] + 132 - 188
      && (capAfterMove[1] - petAfterMove[1]) === (capBeforeMove[1] - petBeforeMove[1])
      && movedStatus.captions_window?.visible === true,
      JSON.stringify({ petBeforeMove, petAfterMove, before: capBeforeMove, after: capAfterMove }));
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), center);
    await sleep(300);

    // ---- orb avatar separately: bubbles sit about 10–12 px above its outer ring ----
    await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('orb'); });
    await pet.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'orb', null, { timeout: 5000 });
    await sleep(300);
    const heldOrbMetrics = await bubbleMetrics(bubble);
    const heldOrbVisual = await petVisualBounds(pet);
    const heldOrbWins = windowsOf(app.proc.pid);
    const heldOrbCap = heldOrbWins.find((w) => w.title === 'Plinth pet captions');
    const heldOrbPet = heldOrbWins.find((w) => w.title === 'Plinth pet');
    const heldOrbGap = heldOrbCap && heldOrbPet ? (heldOrbPet.rect.y + heldOrbVisual.visualTop * heldOrbVisual.dpr) - (heldOrbCap.rect.y + heldOrbMetrics.tail.rect.bottom * heldOrbMetrics.dpr) : NaN;
    check('switching avatar while captions are held repositions the bubbles to the new avatar gap without new text',
      heldOrbVisual.avatar === 'orb' && heldOrbMetrics.placement === 'above' && heldOrbGap >= 9.5 && heldOrbGap <= 12.5,
      JSON.stringify({ avatar: heldOrbVisual.avatar, heldOrbGap, cap: heldOrbCap?.rect, pet: heldOrbPet?.rect, tail: heldOrbMetrics.tail.rect }));
    bubble = await captureState('pet-captions-orb', '帮我把今天的测试结果整理一下', '好的，我先看一下最新的测试日志，然后把失败的用例和原因列出来。');
    m = await bubbleMetrics(bubble);
    st = await petStatus(page);
    wins = windowsOf(app.proc.pid);
    capWin = wins.find((w) => w.title === 'Plinth pet captions');
    petWin = wins.find((w) => w.title === 'Plinth pet');
    const visualOrb = await petVisualBounds(pet);
    const orbTailTip = capWin ? capWin.rect.y + m.tail.rect.bottom * m.dpr : NaN;
    const orbTopScreen = petWin ? petWin.rect.y + visualOrb.visualTop * visualOrb.dpr : NaN;
    const orbGap = orbTopScreen - orbTailTip;
    check('the orb avatar is checked separately: its tail tip sits about 10 to 12 px above the outer ring',
      visualOrb.avatar === 'orb' && m.placement === 'above' && m.tail.display !== 'none' && m.tail.clip.includes('50% 100%')
      && orbGap >= 9.5 && orbGap <= 12.5 && shadowRoomOk(m),
      JSON.stringify({ visual: visualOrb, orbGap, orbTailTip, orbTopScreen, tail: m.tail }));
    await page.evaluate(async () => { const m = await import('./js/api.js'); await m.api.petSetAvatar('chan'); });
    await pet.waitForFunction(() => document.querySelector('#pet-root')?.dataset.avatar === 'chan', null, { timeout: 5000 });
    await sleep(250);

    // ---- six-second hold, leaving fade class, then clear; only the pet remains ----
    await clearByMute(page);
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '今天的测试进展怎么样' });
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '测试已经全部通过，没有发现新的问题。' }], audio: 'x' });
    bubble = await bubblePageOf(page);
    await waitModel(bubble, '测试已经全部通过，没有发现新的问题。');
    await waitRevealDone(bubble, 'model');
    const tTurnEnd = Date.now();
    await emit(page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '测试已经全部通过，没有发现新的问题。' });
    await sleep(4500);
    let stillVisible = (await bubbleMetrics(bubble)).bubblesHidden === false && (await petStatus(page)).captions_window?.visible === true;
    await bubble.waitForFunction(() => document.getElementById('pet-captions')?.classList.contains('is-leaving'), null, { timeout: 2500 });
    const leaveSeenMs = Date.now() - tTurnEnd;
    await bubble.waitForFunction(() => document.getElementById('pet-captions-bubbles')?.hidden === true, null, { timeout: 2500 });
    const goneMs = Date.now() - tTurnEnd;
    console.log(`timing clear: leaving class ${leaveSeenMs} ms, hidden ${goneMs} ms after turn end`);
    st = await petStatus(page);
    check('bubbles stay for a few seconds, fade out about six seconds after the turn ends, and leave only the pet',
      stillVisible && leaveSeenMs >= 5400 && leaveSeenMs <= 7000 && goneMs >= leaveSeenMs && goneMs <= leaveSeenMs + 900
      && st.captions_window?.visible === false && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === '',
      JSON.stringify({ stillVisible, leaveSeenMs, goneMs, captionWindow: st.captions_window, snapCaptions: st.snapshot?.captions }));

    // After captions cleared, the full-window region installed on the pet HWND must follow a size change.
    await page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_size', { req: { size: 'large' } }));
    await sleep(550);
    const petLarge = windowsOf(app.proc.pid).find((w) => w.title === 'Plinth pet');
    const regionLarge = petLarge ? windowRegionBox(petLarge.hwnd) : null;
    check('after captions clear, changing the pet size grows the installed hit region instead of clipping it at the old size',
      !!petLarge && petLarge.rect.w === 352 && petLarge.rect.h === 352 && !!regionLarge && regionLarge.w === 352 && regionLarge.h === 352,
      JSON.stringify({ petLarge: petLarge?.rect, regionLarge }));
    await page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_size', { req: { size: 'medium' } }));
    await sleep(550);
    const petMedium = windowsOf(app.proc.pid).find((w) => w.title === 'Plinth pet');
    const regionMedium = petMedium ? windowRegionBox(petMedium.hwnd) : null;
    check('restoring the medium pet size also resizes the installed hit region', !!petMedium && petMedium.rect.w === 264 && !!regionMedium && regionMedium.w === 264 && regionMedium.h === 264, JSON.stringify({ petMedium: petMedium?.rect, regionMedium }));

    // ---- clear on mute-all ----
    bubble = await setStreamingCaption(page, '继续说吧', '我会继续听着的。');
    m = await bubbleMetrics(bubble);
    check('bubbles can be shown again after clearing', m.bubblesHidden === false && m.modelText === '我会继续听着的。');
    await setMuted(page, true);
    await bubble.waitForFunction(() => document.getElementById('pet-captions-bubbles')?.hidden === true, null, { timeout: 2000 });
    st = await petStatus(page);
    check('muting the call clears the bubbles and hides the caption window', st.captions_window?.visible === false && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === '', JSON.stringify(st.snapshot?.captions));
    await setMuted(page, false);
    await sleep(250);
    check('unmuting does not resurrect the cleared captions', !(await petStatus(page)).captions_window?.visible);

    // ---- clear on call end ----
    bubble = await setStreamingCaption(page, '最后一句话', '说完这句就结束。');
    await stopCall(page);
    await bubble.waitForFunction(() => document.getElementById('pet-captions-bubbles')?.hidden === true, null, { timeout: 2000 });
    st = await petStatus(page);
    check('ending the call clears the bubbles immediately and hides the caption window', st.captions_window?.visible === false && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === '', JSON.stringify(st.snapshot?.captions));

    // Idle CPU with the hidden caption window still loaded (after call end) should be near zero too.
    await page.evaluate(() => { location.hash = '#/workspace'; });
    await sleep(1100);
    const hiddenCapCpu = await measureCpu('pet visible, hidden empty caption window', app.proc.pid, 6);
    check('idle CPU stays near zero with the caption window hidden and empty (no caption timer/rAF)', hiddenCapCpu.pctOfOneCore >= 0 && hiddenCapCpu.pctOfOneCore < 8, JSON.stringify(hiddenCapCpu));
    await page.evaluate(() => { location.hash = '#/live'; });
    await page.waitForSelector('#live-stage', { timeout: 8000 });
    await sleep(350);

    // ---- clear on hiding the pet; showing it again brings back only the pet ----
    await startCall(page);
    bubble = await setStreamingCaption(page, '隐藏之前', '隐藏后不应该再有气泡。');
    await page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_visible', { req: { visible: false } }));
    await sleep(700);
    st = await petStatus(page);
    const pagesWhileHidden = page.context().pages().map((p) => p.url());
    check('hiding the pet clears the bubbles and destroys the caption window too',
      st.visible === false && !pagesWhileHidden.some((u) => u.includes('pet.html')) && !pagesWhileHidden.some((u) => u.includes('pet-captions.html')));
    // A whole turn can finish while the pet is hidden; showing it must not replay that hidden turn.
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '隐藏期间说的话' });
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '隐藏期间的回答' }], audio: 'x' });
    await emit(page, { type: 'response.spoken.end', reason: 'turn_eos', full_text: '隐藏期间的回答' });
    await sleep(300);
    await page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_visible', { req: { visible: true } }));
    const petAgain = await petPageOf(page);
    watch(petAgain, 'pet-again');
    await sleep(800);
    st = await petStatus(page);
    check('showing the pet again does not restore old captions or replay a turn that finished while hidden (only the pet)',
      st.visible === true && !st.captions_window && !page.context().pages().some((p) => p.url().includes('pet-captions.html'))
      && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === '',
      JSON.stringify({ visible: st.visible, cw: st.captions_window, snap: st.snapshot?.captions, pages: page.context().pages().map((p) => p.url()) }));
    await page.evaluate(() => { localStorage.removeItem('plinth.proof'); });

    // Use the visible pet again from here on.
    const pet2 = petAgain;
    bubble = await setStreamingCaption(page, '右击菜单测试', '字幕可以通过右击菜单关闭。');

    // ---- native right-click menu shows a checked captions toggle, toggles off/on, and is remembered ----
    const openMenu = async () => {
      await openMenuForPet(page, pet2);
      return waitMenu(app.proc.pid, '显示字幕');
    };
    let menu = await openMenu();
    const capItem = menu.find((it) => it.label === '显示字幕');
    check('right-click menu has a checked Show captions / 显示字幕 item by default', !!capItem && (capItem.state & 0x8) !== 0 && menu.some((it) => ['开始通话', '结束通话'].includes(it.label)) && menu.some((it) => it.label === '隐藏桌宠'), JSON.stringify(menu));
    await closeMenuAndWait(app.proc.pid);
    // Screenshot the menu with bubbles visible over a neutral dark backdrop.
    await withBackdrop('2E3A4F', bounds, async () => {
      await openMenu();
      const menuItems = await waitMenu(app.proc.pid, '显示字幕');
      await sleep(250);
      const sNow = await petStatus(page);
      const petPos = sNow.window?.position || [0, 0];
      const petSize = sNow.window?.size || [264, 264];
      const capPos = sNow.captions_window?.position || [0, 0];
      const capSize = sNow.captions_window?.size || [344, 224];
      const rects = [petPos[0], capPos[0], ...menuItems.map((it) => it.rect.x)];
      const rights = [petPos[0] + petSize[0], capPos[0] + capSize[0], ...menuItems.map((it) => it.rect.x + it.rect.w)];
      const tops = [petPos[1], capPos[1], ...menuItems.map((it) => it.rect.y)];
      const bottoms = [petPos[1] + petSize[1], capPos[1] + capSize[1], ...menuItems.map((it) => it.rect.y + it.rect.h)];
      const minX = Math.min(...rects);
      const minY = Math.min(...tops);
      const maxX = Math.max(...rights);
      const maxY = Math.max(...bottoms);
      captureUnion({ x: minX - 24, y: minY - 24, w: maxX - minX + 48, h: maxY - minY + 48, maxRight: bounds.x + bounds.w, maxBottom: bounds.y + bounds.h }, path.join(out, 'pet-captions-menu-zh-dark.png'));
      await closeMenuAndWait(app.proc.pid);
    });
    const clickCaptionsMenu = async (label) => {
      const items = await waitMenu(app.proc.pid, label);
      const item = items.find((it) => it.label === label);
      if (!item) throw new Error(`menu item ${label} not found`);
      const cx = item.rect.x + item.rect.w / 2;
      const cy = item.rect.y + item.rect.h / 2;
      mouseClick(cx, cy);
      await sleep(450);
    };
    await openMenu();
    await clickCaptionsMenu('显示字幕');
    st = await petStatus(page);
    const prefsAfterOff = JSON.parse(readFileSync(path.join(profile, 'desktop-pet.json'), 'utf8'));
    check('clicking the native menu captions toggle turns captions off, clears bubbles/window, and saves the boolean',
      st.captions === false && prefsAfterOff.captions === false && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === ''
      && !page.context().pages().some((p) => p.url().includes('pet-captions.html')),
      JSON.stringify({ st: { captions: st.captions, cw: st.captions_window, snap: st.snapshot?.captions }, prefs: prefsAfterOff }));
    await emit(page, { type: 'live.transcript', role: 'user', final: true, text: '关闭时不显示' });
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '这行字幕不应该出现。' }], audio: 'x' });
    await sleep(700);
    st = await petStatus(page);
    check('with captions toggled off, new speech keeps the caption window hidden and creates no bubbles',
      !st.captions_window?.visible && !page.context().pages().some((p) => p.url().includes('pet-captions.html'))
      && st.snapshot?.captions?.user === '' && st.snapshot?.captions?.model === '',
      JSON.stringify({ cw: st.captions_window, snap: st.snapshot?.captions }));
    menu = await openMenu();
    const offItem = menu.find((it) => it.label === '显示字幕');
    check('reopening the menu shows Show captions unchecked after toggling off', !!offItem && (offItem.state & 0x8) === 0, JSON.stringify(offItem));
    await clickCaptionsMenu('显示字幕');
    st = await petStatus(page);
    check('clicking the native menu toggle again turns captions back on and saves the boolean', st.captions === true && JSON.parse(readFileSync(path.join(profile, 'desktop-pet.json'), 'utf8')).captions === true);
    bubble = await setStreamingCaption(page, '重新打开', '现在字幕又回来了。');
    check('after re-enabling captions new speech shows bubbles again', (await bubbleMetrics(bubble)).modelText === '现在字幕又回来了。');

    // English label check: switching UI language updates the native menu label.
    await applyDisplay(page, 'en', 'light');
    await openMenuForPet(page, pet2);
    const enMenu = await waitMenu(app.proc.pid, 'Show captions');
    check('the right-click menu uses the English Show captions label in English', enMenu.some((it) => it.label === 'Show captions' && (it.state & 0x8) !== 0), JSON.stringify(enMenu.map((it) => it.label)));
    await closeMenuAndWait(app.proc.pid);
    await applyDisplay(page, 'zh-CN', 'dark');

    // ---- reduced motion: no fade in or out ----
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await sleep(250);
    bubble = await setStreamingCaption(page, '减少动态', '所有文字应该立刻出现，没有渐显。');
    m = await bubbleMetrics(bubble);
    await markSpans(bubble, 'model', 'proofRM');
    const tReduced = Date.now();
    await emit(page, { type: 'response.spoken.delta', steps: [{ kind: 'text', text: '新增文字立刻可见。' }], audio: 'x' });
    await waitModel(bubble, '所有文字应该立刻出现，没有渐显。新增文字立刻可见。');
    const reducedSpans = await roleSpans(bubble, 'model');
    const reducedImmediate = reducedSpans.every((s) => s.raw === '');
    const reducedMs = Date.now() - tReduced;
    const reducedCss = await bubble.evaluate(() => ({
      transition: getComputedStyle(document.getElementById('pet-captions-bubbles')).transitionDuration,
      root: document.getElementById('pet-captions')?.dataset.reduced,
    }));
    check('reduced motion shows new characters immediately with no reveal animation or bubble transition',
      m.reduced === 'true' && reducedImmediate && reducedMs < 150 && reducedCss.root === 'true'
      && (reducedCss.transition === '0s' || reducedCss.transition.startsWith('0s')),
      JSON.stringify({ reduced: m.reduced, reducedImmediate, reducedMs, reducedCss }));
    await page.emulateMedia({ reducedMotion: null });
    await sleep(150);

    // ---- real-window click-through, wheel, drag, focus, pet click and drag ----
    const petPosNow = (await petStatus(page)).window?.position || center;
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), [work.x + 300, work.y + 420]);
    await sleep(300);
    bubble = await setStreamingCaption(page, '点击穿透测试', '点击气泡应该落到下面的窗口里。');
    await applyDisplay(page, 'zh-CN', 'dark');
    await sleep(200);
    // bring the main window on screen as the window underneath, keeping the pet and caption window on top.
    const mainRect = { x: work.x + 80, y: work.y + 120, w: 1000, h: 680 };
    setWindowZ(app.proc.pid, 'Plinth', 'topmost', mainRect);
    raisePetAndCaptions(app.proc.pid);
    await sleep(300);
    await page.evaluate(() => {
      const old = document.getElementById('proof-sink');
      if (old) old.remove();
      const sink = document.createElement('div');
      sink.id = 'proof-sink';
      sink.style.cssText = 'position:fixed;inset:0;z-index:2147483647;background:rgba(0,0,0,0.001);';
      document.body.append(sink);
      window.__sink = { events: [] };
      for (const type of ['pointerdown', 'pointerup', 'pointermove', 'mousedown', 'mouseup', 'click', 'wheel']) {
        sink.addEventListener(type, (e) => { window.__sink.events.push({ type, x: e.clientX, y: e.clientY, wheelY: e.deltaY, button: e.button }); if (type === 'wheel') e.preventDefault(); }, { passive: false });
      }
    });
    await pet2.evaluate(() => {
      window.__petEvents = [];
      const root = document.getElementById('pet-root');
      for (const type of ['pointerdown', 'pointerup', 'pointermove']) root.addEventListener(type, (e) => window.__petEvents.push({ type, button: e.button }), true);
    });
    st = await petStatus(page);
    m = await bubbleMetrics(bubble);
    const capPos = st.captions_window?.position || [0, 0];
    const modelPoint = { x: capPos[0] + m.modelRect.x + m.modelRect.w / 2, y: capPos[1] + m.modelRect.y + m.modelRect.h / 2 };
    const userPoint = { x: capPos[0] + m.userRect.x + m.userRect.w / 2, y: capPos[1] + m.userRect.y + m.userRect.h / 2 };
    const clearPoint = { x: capPos[0] + 8, y: capPos[1] + 8 };
    const clickWins = windowsOf(app.proc.pid);
    const clickPetWin = clickWins.find((w) => w.title === 'Plinth pet');
    const modelGlobal = globalRect(m.modelRect, capPos, m.dpr);
    check('click-through fixture: the model bubble overlaps the pet window top (so the pet region hole is exercised)',
      !!clickPetWin && rectsIntersect(clickPetWin.rect, modelGlobal),
      JSON.stringify({ modelGlobal, petRect: clickPetWin?.rect, modelPoint }));
    const sinkEvents = () => page.evaluate(() => window.__sink.events);
    const petEvents = () => pet2.evaluate(() => window.__petEvents);
    const resetSink = () => page.evaluate(() => { window.__sink.events = []; });
    const capHwnd = (windowsOf(app.proc.pid).find((w) => w.title === 'Plinth pet captions') || {}).hwnd;

    await resetSink();
    const fgBeforeBubbleClick = foregroundWindow();
    mouseClick(modelPoint.x, modelPoint.y);
    await sleep(350);
    let ev = await sinkEvents();
    let fg = foregroundWindow();
    check('an OS click on the model bubble reaches the window underneath, not the caption window',
      ev.some((e) => e.type === 'pointerdown') && ev.some((e) => e.type === 'click')
      && fg.hwnd !== capHwnd && fg.title !== 'Plinth pet captions'
      && (fg.title === 'Plinth' || fgBeforeBubbleClick.hwnd === fg.hwnd),
      JSON.stringify({ events: ev.slice(0, 6), fg, capHwnd }));

    raisePetAndCaptions(app.proc.pid);
    await sleep(100);
    await resetSink();
    mouseClick(userPoint.x, userPoint.y);
    await sleep(350);
    ev = await sinkEvents();
    check('an OS click on the user bubble also passes through to the window underneath',
      ev.some((e) => e.type === 'pointerdown') && ev.some((e) => e.type === 'click') && foregroundWindow().title !== 'Plinth pet captions',
      JSON.stringify(ev.slice(0, 5)));

    raisePetAndCaptions(app.proc.pid);
    await sleep(100);
    await resetSink();
    mouseClick(clearPoint.x, clearPoint.y);
    await sleep(350);
    ev = await sinkEvents();
    check('an OS click on the transparent area of the caption window passes through too',
      ev.some((e) => e.type === 'pointerdown') && ev.some((e) => e.type === 'click'),
      JSON.stringify(ev.slice(0, 5)));

    raisePetAndCaptions(app.proc.pid);
    await sleep(100);
    await resetSink();
    mouseWheel(modelPoint.x, modelPoint.y, -120);
    await sleep(350);
    ev = await sinkEvents();
    check('OS scroll wheel over a bubble reaches the window underneath',
      ev.some((e) => e.type === 'wheel' && Math.abs(e.wheelY) > 0),
      JSON.stringify(ev));

    raisePetAndCaptions(app.proc.pid);
    await sleep(100);
    await resetSink();
    mouseDrag(modelPoint.x, modelPoint.y, modelPoint.x + 24, modelPoint.y + 12, 4);
    await sleep(350);
    ev = await sinkEvents();
    check('dragging across a bubble reaches the window underneath (down, move, up)',
      ev.some((e) => e.type === 'pointerdown') && ev.some((e) => e.type === 'pointermove') && ev.some((e) => e.type === 'pointerup'),
      JSON.stringify(ev.slice(0, 10)));

    // pet itself stays clickable above the window underneath, and does not steal caption clicks.
    check('caption clicks never reached the pet window', (await petEvents()).length === 0, JSON.stringify(await petEvents()));
    setWindowZ(app.proc.pid, 'Plinth pet', 'topmost');
    setWindowZ(app.proc.pid, 'Plinth pet captions', 'topmost');
    await sleep(150);
    const petRect = pet2 ? (await petStatus(page)).window : null;
    const petCenter = { x: petRect.position[0] + 132, y: petRect.position[1] + 132 };
    await pet2.evaluate(() => { window.__petEvents = []; });
    mouseClick(petCenter.x, petCenter.y);
    await sleep(250);
    const afterPetClick = await petEvents();
    check('the pet remains clickable while bubbles are visible', afterPetClick.some((e) => e.type === 'pointerdown') && afterPetClick.some((e) => e.type === 'pointerup'), JSON.stringify(afterPetClick));
    // real drag of the pet: the pet moves, the caption window follows, and the pet does not trigger a click.
    const beforeDrag = await petStatus(page);
    await pet2.evaluate(() => { window.__petEvents = []; });
    mouseDrag(petCenter.x, petCenter.y, petCenter.x + 130, petCenter.y + 60, 10);
    await sleep(700);
    const afterDrag = await petStatus(page);
    const dx = (afterDrag.window?.position?.[0] || 0) - (beforeDrag.window?.position?.[0] || 0);
    const dy = (afterDrag.window?.position?.[1] || 0) - (beforeDrag.window?.position?.[1] || 0);
    const cdx = (afterDrag.captions_window?.position?.[0] || 0) - (beforeDrag.captions_window?.position?.[0] || 0);
    const cdy = (afterDrag.captions_window?.position?.[1] || 0) - (beforeDrag.captions_window?.position?.[1] || 0);
    check('dragging the pet moves it and the caption window follows during the drag',
      Math.abs(dx - 130) <= 16 && Math.abs(dy - 60) <= 16 && Math.abs(cdx - dx) <= 4 && Math.abs(cdy - dy) <= 4 && afterDrag.captions_window?.visible === true,
      JSON.stringify({ before: beforeDrag.window?.position, after: afterDrag.window?.position, capBefore: beforeDrag.captions_window?.position, capAfter: afterDrag.captions_window?.position, dx, dy, cdx, cdy }));

    // restore normal window order/state and finish captures/cleanup
    await page.evaluate(() => { document.getElementById('proof-sink')?.remove(); });
    setWindowZ(app.proc.pid, 'Plinth', 'normal', { x: -30000, y: -30000, w: 1000, h: 680 });
    setWindowZ(app.proc.pid, 'Plinth', 'notopmost');
    raisePetAndCaptions(app.proc.pid);
    await sleep(250);
    await page.evaluate(async (pos) => window.__TAURI__.core.invoke('pet_set_position', { req: { x: pos[0], y: pos[1] } }), center);
    await sleep(250);

    // ---- nothing written to disk; captions text never persisted ----
    bubble = await setStreamingCaption(page, '不要写入磁盘', `字幕只存在于内存里，${marker}。`);
    const diskHits = findTextInProfile(profile, marker);
    const prefsNow = readFileSync(path.join(profile, 'desktop-pet.json'), 'utf8');
    check('caption text is never written to disk (profile files and prefs contain no caption content)',
      diskHits.length === 0 && !prefsNow.includes(marker) && Object.keys(JSON.parse(prefsNow)).sort().join(',') === 'avatar,captions,position,size,visible',
      JSON.stringify({ diskHits, prefsKeys: Object.keys(JSON.parse(prefsNow)) }));

    // ---- quitting clears the bubbles: ask the app to quit normally while bubbles are visible ----
    const pid1 = app.proc.pid;
    await page.evaluate(async () => { await window.__TAURI__.core.invoke('quit_app', {}); }).catch(() => {});
    let quitExited = false;
    for (let i = 0; i < 100; i++) {
      await sleep(100);
      try { process.kill(pid1, 0); } catch { quitExited = true; break; }
    }
    if (!quitExited) {
      const aliveAfterTimeout = ps(`[bool](Get-Process -Id ${pid1} -ErrorAction SilentlyContinue)`);
      quitExited = /False/i.test(aliveAfterTimeout);
    }
    check('the app quits normally while bubbles are visible, exits on its own, and leaves no caption window/process behind',
      quitExited && !findTextInProfile(profile, marker).length,
      JSON.stringify({ quitExited }));
    if (!quitExited) await app.close(true).catch(() => {});
    else { try { await app.close(true); } catch { /* already exited */ } }
    app = null;
    await sleep(300);
    // remove WebView2 cache before checking persisted files (the WebView cache is not app storage, but the caption text must not be there either)
    // (the check above already scanned the whole profile including wv before deletion).

    // ---- restart 1: old bubbles are not restored; toggle off via menu; app quits with captions saved off ----
    app = await launchProofApp(profile, { fixture: false });
    watch(app.page, 'restart1');
    await sleep(500);
    let restartPet = await petPageOf(app.page);
    let rst = await petStatus(app.page);
    check('after quitting, the next launch shows only the pet (no old bubbles or caption window are restored)',
      rst.visible === true && !rst.captions_window && !app.page.context().pages().some((p) => p.url().includes('pet-captions.html')),
      JSON.stringify({ visible: rst.visible, cw: rst.captions_window, pages: app.page.context().pages().map((p) => p.url()) }));
    await openMenuForPet(app.page, restartPet);
    let rmenu = await waitMenu(app.proc.pid, '显示字幕');
    const rItem = rmenu.find((it) => it.label === '显示字幕');
    check('after restart the native menu still shows Show captions checked', !!rItem && (rItem.state & 0x8) !== 0, JSON.stringify(rmenu));
    await clickCaptionsMenu('显示字幕');
    rst = await petStatus(app.page);
    check('toggling captions off on the restarted app saves captions=false', rst.captions === false && JSON.parse(readFileSync(path.join(profile, 'desktop-pet.json'), 'utf8')).captions === false);
    await app.close(true);
    app = null;
    await sleep(400);

    // ---- restart 2: the off preference is remembered; menu is unchecked ----
    app = await launchProofApp(profile, { fixture: false });
    watch(app.page, 'restart2');
    await sleep(500);
    restartPet = await petPageOf(app.page);
    rst = await petStatus(app.page);
    await openMenuForPet(app.page, restartPet);
    rmenu = await waitMenu(app.proc.pid, '显示字幕');
    const r2Item = rmenu.find((it) => it.label === '显示字幕');
    check('the captions toggle is remembered across restart (off, menu unchecked)',
      rst.captions === false && !!r2Item && (r2Item.state & 0x8) === 0 && !rst.captions_window,
      JSON.stringify({ captions: rst.captions, item: r2Item, cw: rst.captions_window }));
    await closeMenuAndWait(app.proc.pid);
    // cleanup: restore default captions on for the profile, then close.
    await app.page.evaluate(async () => window.__TAURI__.core.invoke('pet_set_captions', { req: { captions: true } }));
    await app.close(true);
    app = null;
  } catch (e) {
    problems += 1;
    console.log(`FAIL proof crashed: ${e?.stack || e}`);
  } finally {
    try { await app?.close(true); } catch { /* ignore */ }
    try { rmSync(profile, { recursive: true, force: true }); } catch { /* ignore */ }
  }
  check('no page errors in the main, pet or caption windows', pageErrors.length === 0, pageErrors.slice(-6).join(' | '));
  console.log(`\n${passed} passed, ${problems} problem(s)`);
  if (problems) process.exit(1);
}

main().catch((e) => { console.error(e); process.exit(1); });
