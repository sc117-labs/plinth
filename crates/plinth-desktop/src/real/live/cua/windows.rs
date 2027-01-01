//! Native Windows UI Automation helper (no external process, no global mouse/keyboard
//! injection). Observation reads the chosen window's UIA tree and a PrintWindow screenshot;
//! actions re-observe, resolve the target by stable signature, check cancel/Esc/quiet gates
//! immediately before the UIA pattern call, then invoke exactly one pattern.

use super::png::{bgra_to_rgb, encode_rgb_png};
use super::policy::{is_security_process_name, is_security_window_title, refuse_code_for, sanitize_untrusted};
use super::types::*;
use base64::Engine as _;
use std::sync::atomic::Ordering;
use windows::core::{BSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetWindowDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern, CUIAutomation,
    ExpandCollapseState_Expanded, ToggleState_On, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_ListItemControlTypeId, UIA_ListControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollItemPatternId,
    UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
};

#[derive(Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self { Self }
}

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 { unsafe { CoUninitialize(); } }
    }
}

fn init_com() -> ComGuard {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        ComGuard(hr.is_ok())
    }
}

fn create_uia() -> Result<IUIAutomation, CuaError> {
    let _com = init_com();
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|e| CuaError::new(codes::UNSUPPORTED, format!("UI Automation unavailable: {e}"))) }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    unsafe { let n = GetWindowTextW(hwnd, &mut buf); if n <= 0 { return String::new(); } }
    wide_to_string(&buf)
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    unsafe { let n = GetClassNameW(hwnd, &mut buf); if n <= 0 { return String::new(); } }
    wide_to_string(&buf)
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new(); };
        let mut buf = [0u16; 1024];
        let mut sz = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut sz).is_ok();
        let _ = CloseHandle(handle);
        if !ok || sz == 0 { return String::new(); }
        let path = String::from_utf16_lossy(&buf[..sz as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string()
    }
}

/// Token elevation of a process; a process we cannot query is treated as elevated/protected
/// (fail closed).
fn process_elevated(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true; };
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let opened = OpenProcessToken(handle, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(handle);
        if !opened { return true; }
        let mut elev = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let got = GetTokenInformation(
            token, TokenElevation, Some(&mut elev as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len,
        ).is_ok();
        let _ = CloseHandle(token);
        if !got { return true; }
        elev.TokenIsElevated != 0
    }
}

/// True when the current input desktop is not the normal "Default" desktop (locked / secure
/// desktop: logon, UAC, lock screen).
fn secure_input_desktop() -> bool {
    unsafe {
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return true; };
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desk.0), UOI_NAME,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void), (buf.len() * 2) as u32, Some(&mut needed),
        ).is_ok();
        let _ = CloseDesktop(desk);
        if !ok { return true; }
        let name = wide_to_string(&buf);
        !name.eq_ignore_ascii_case("Default")
    }
}

fn probe_hwnd(hwnd_raw: i64, secure_desktop: bool) -> Result<WindowInfo, CuaError> {
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    unsafe {
        if hwnd_raw == 0 || !IsWindow(Some(hwnd)).as_bool() {
            return Err(CuaError::new(codes::INVALID_WINDOW, "window handle is not a window"));
        }
        let visible = IsWindowVisible(hwnd).as_bool();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 { return Err(CuaError::new(codes::INVALID_WINDOW, "window has no process")); }
        let title = window_title(hwnd);
        let class_name = window_class(hwnd);
        let pname = process_name(pid);
        let elevated = process_elevated(pid);
        let own = pid == GetCurrentProcessId();
        let security = security_desktop || is_security_process_name(&pname) || is_security_window_title(&title);
        let refuse = if security_desktop {
            Some(codes::SECURITY_DESKTOP)
        } else {
            refuse_code_for(own, elevated, security, visible, !title.trim().is_empty())
        };
        Ok(WindowInfo {
            hwnd: hwnd_raw, pid, title, process_name: pname, class_name, visible, elevated, security, own,
            eligible: refuse.is_none(), refuse_code: refuse.map(str::to_string),
        })
    }
}

fn role_from_uia(control_type: i32) -> ElementRole {
    let id = |c: UIA_CONTROLTYPE_ID| c.0;
    if id(UIA_ButtonControlTypeId) == control_type { ElementRole::Button }
    else if id(UIA_CheckBoxControlTypeId) == control_type { ElementRole::CheckBox }
    else if id(UIA_RadioButtonControlTypeId) == control_type { ElementRole::RadioButton }
    else if id(UIA_EditControlTypeId) == control_type { ElementRole::Edit }
    else if id(UIA_ListControlTypeId) == control_type { ElementRole::List }
    else if id(UIA_ListItemControlTypeId) == control_type { ElementRole::ListItem }
    else if id(UIA_ComboBoxControlTypeId) == control_type { ElementRole::ComboBox }
    else if id(UIA_TabControlTypeId) == control_type { ElementRole::Tab }
    else if id(UIA_TabItemControlTypeId) == control_type { ElementRole::TabItem }
    else if id(UIA_SliderControlTypeId) == control_type { ElementRole::Other }
    else if id(UIA_TextControlTypeId) == control_type { ElementRole::Text }
    else { ElementRole::Other }
}

fn bstr_string(b: windows::core::Result<BSTR>) -> String {
    match b {
        Ok(s) => s.to_string(),
        Err(_) => String::new(),
    }
}

unsafe fn element_value(el: &IUIAutomationElement) -> Option<String> {
    let pat: IUIAutomationValuePattern = el.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    pat.CurrentValue().ok().map(|v| v.to_string())
}

unsafe fn element_selected(el: &IUIAutomationElement) -> Option<bool> {
    let pat: IUIAutomationSelectionItemPattern = el.GetCurrentPatternAs(UIA_SelectionItemPatternId).ok()?;
    pat.CurrentIsSelected().ok().map(|b| b.as_bool())
}

unsafe fn element_checked(el: &IUIAutomationElement) -> Option<bool> {
    let pat: IUIAutomationTogglePattern = el.GetCurrentPatternAs(UIA_TogglePatternId).ok()?;
    match pat.CurrentToggleState() {
        Ok(s) => Some(s == ToggleState_On),
        Err(_) => None,
    }
}

unsafe fn element_expanded(el: &IUIAutomationElement) -> Option<bool> {
    let pat: windows::Win32::UI::Accessibility::IUIAutomationExpandCollapsePattern = el.GetCurrentPatternAs(UIA_ExpandCollapsePatternId).ok()?;
    match pat.CurrentExpandCollapseState() {
        Ok(s) => Some(s == ExpandCollapseState_Expanded),
        Err(_) => None,
    }
}

struct WalkCtx {
    walker: IUIAutomationTreeWalker,
    nodes: Vec<ObservedNode>,
    truncated: bool,
}

fn keep_role(role: ElementRole) -> bool {
    matches!(
        role,
        ElementRole::Button | ElementRole::CheckBox | ElementRole::RadioButton | ElementRole::Edit | ElementRole::List
            | ElementRole::ListItem | ElementRole::ComboBox | ElementRole::Tab | ElementRole::TabItem | ElementRole::Text
    )
}

unsafe fn walk_element(ctx: &mut WalkCtx, el: &IUIAutomationElement, parent: Option<(ElementRole, String)>, depth: usize) {
    if depth > 18 || ctx.nodes.len() >= MAX_OBSERVATION_NODES {
        ctx.truncated = true;
        return;
    }
    let ctype = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
    let role = role_from_uia(ctype);
    // Password check comes BEFORE reading Name, AutomationId, HelpText or any ValuePattern.
    let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    let mut node_name = String::new();
    if is_password {
        if role == ElementRole::Edit || keep_role(role) {
            ctx.nodes.push(ObservedNode {
                id: String::new(), role: if role == ElementRole::Other { ElementRole::Edit } else { role },
                name: String::new(), automation_id: String::new(), enabled: false, offscreen: false,
                password: true, value: None, selected: None, checked: None, help_text: None,
            });
            if ctx.nodes.len() >= MAX_OBSERVATION_NODES { ctx.truncated = true; }
        }
        return; // never traverse or read a password field's subtree
    }
    let name = sanitize_untrusted(&bstr_string(el.CurrentName()), 120);
    let aid = sanitize_untrusted(&bstr_string(el.CurrentAutomationId()), 80);
    node_name = name.clone();
    let duplicate_text = role == ElementRole::Text
        && parent.as_ref().is_some_and(|(prole, pname)| prole.is_actionable() && pname == &name);
    let keep = keep_role(role) || (!aid.is_empty() && role != ElementRole::Other);
    if keep && !duplicate_text && !(role == ElementRole::Text && name.is_empty()) {
        let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
        let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
        let help = sanitize_untrusted(&bstr_string(el.CurrentHelpText()), 120);
        let value = if role == ElementRole::Edit { element_value(el).map(|v| sanitize_untrusted(&v, 200)) } else { None };
        let selected = if role == ElementRole::ListItem || role == ElementRole::RadioButton || role == ElementRole::TabItem { element_selected(el) } else { None };
        let checked = if role == ElementRole::CheckBox || role == ElementRole::ToggleButton { element_checked(el) } else { None };
        ctx.nodes.push(ObservedNode {
            id: String::new(), role, name: name.clone(), automation_id: aid.clone(), enabled, offscreen,
            password: false, value, selected, checked,
            help_text: if help.is_empty() { None } else { Some(help) },
        });
        if ctx.nodes.len() >= MAX_OBSERVATION_NODES { ctx.truncated = true; }
    }
    let parent_ctx = if role.is_actionable() && !name.is_empty() { Some((role, name)) } else { parent };
    let mut child = ctx.walker.GetFirstChildElement(el).ok();
    while let Some(c) = child {
        if ctx.nodes.len() >= MAX_OBSERVATION_NODES { ctx.truncated = true; break; }
        walk_element(ctx, &c, parent_ctx.clone(), depth + 1);
        child = ctx.walker.GetNextSiblingElement(&c).ok();
    }
}

fn validate_target(target: &WindowTarget) -> Result<WindowInfo, CuaError> {
    let secure = secure_input_desktop();
    if secure { return Err(CuaError::plain(codes::SECURITY_DESKTOP)); }
    let info = probe_hwnd(target.hwnd, false)?;
    if info.pid != target.pid {
        return Err(CuaError::new(codes::TARGET_CHANGED, "window handle now belongs to another process"));
    }
    if !info.eligible {
        let code = info.refuse_code.clone().unwrap_or_else(|| codes::TARGET_LOST.to_string());
        return Err(CuaError::new(&code, "target window is no longer eligible"));
    }
    Ok(info)
}

unsafe fn collect_with_elements(
    walker: &IUIAutomationTreeWalker,
    el: &IUIAutomationElement,
    parent: Option<(ElementRole, String)>,
    depth: usize,
    nodes: &mut Vec<(ObservedNode, IUIAutomationElement)>,
    truncated: &mut bool,
) {
    if depth > 18 || nodes.len() >= MAX_OBSERVATION_NODES { *truncated = true; return; }
    let ctype = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
    let role = role_from_uia(ctype);
    let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    if is_password {
        if keep_role(role) {
            nodes.push((ObservedNode {
                id: String::new(), role: if role == ElementRole::Other { ElementRole::Edit } else { role },
                name: String::new(), automation_id: String::new(), enabled: false, offscreen: false,
                password: true, value: None, selected: None, checked: None, help_text: None,
            }, el.clone()));
            if nodes.len() >= MAX_OBSERVATION_NODES { *truncated = true; }
        }
        return;
    }
    let name = sanitize_untrusted(&bstr_string(el.CurrentName()), 120);
    let aid = sanitize_untrusted(&bstr_string(el.CurrentAutomationId()), 80);
    let duplicate_text = role == ElementRole::Text
        && parent.as_ref().is_some_and(|(prole, pname)| prole.is_actionable() && pname == &name);
    let keep = keep_role(role) || (!aid.is_empty() && role != ElementRole::Other);
    if keep && !duplicate_text && !(role == ElementRole::Text && name.is_empty()) {
        let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
        let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
        let help = sanitize_untrusted(&bstr_string(el.CurrentHelpText()), 120);
        let value = if role == ElementRole::Edit { element_value(el).map(|v| sanitize_untrusted(&v, 200)) } else { None };
        let selected = if role == ElementRole::ListItem || role == ElementRole::RadioButton || role == ElementRole::TabItem { element_selected(el) } else { None };
        let checked = if role == ElementRole::CheckBox || role == ElementRole::ToggleButton { element_checked(el) } else { None };
        nodes.push((ObservedNode {
            id: String::new(), role, name: name.clone(), automation_id: aid.clone(), enabled, offscreen,
            password: false, value, selected, checked, help_text: if help.is_empty() { None } else { Some(help) },
        }, el.clone()));
        if nodes.len() >= MAX_OBSERVATION_NODES { *truncated = true; }
    }
    let parent_ctx = if role.is_actionable() && !name.is_empty() { Some((role, name)) } else { parent };
    let mut child = walker.GetFirstChildElement(el).ok();
    while let Some(c) = child {
        if nodes.len() >= MAX_OBSERVATION_NODES { *truncated = true; break; }
        collect_with_elements(walker, &c, parent_ctx.clone(), depth + 1, nodes, truncated);
        child = walker.GetNextSiblingElement(&c).ok();
    }
}

fn observe_tree(target: &WindowTarget, obs_id: u64, include_screenshot: bool) -> Result<Observation, CuaError> {
    validate_target(target)?;
    let _com = init_com();
    let automation: IUIAutomation = unsafe {
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| CuaError::new(codes::UNSUPPORTED, format!("UI Automation unavailable: {e}")))?
    };
    let root: IUIAutomationElement = unsafe {
        automation.ElementFromHandle(HWND(target.hwnd as *mut core::ffi::c_void))
            .map_err(|e| CuaError::new(codes::TARGET_LOST, format!("cannot read target window: {e}")))?
    };
    let walker = unsafe { automation.ControlViewWalker().map_err(|e| CuaError::new(codes::UNSUPPORTED, e.to_string()))? };
    let mut pairs: Vec<(ObservedNode, IUIAutomationElement)> = Vec::new();
    let mut truncated = false;
    let mut child = unsafe { walker.GetFirstChildElement(&root).ok() };
    while let Some(c) = child {
        if pairs.len() >= MAX_OBSERVATION_NODES { truncated = true; break; }
        unsafe { collect_with_elements(&walker, &c, None, 1, &mut pairs, &mut truncated); }
        child = unsafe { walker.GetNextSiblingElement(&c).ok() };
    }
    let nodes: Vec<ObservedNode> = pairs.into_iter().map(|(n, _)| n).collect();
    let screenshot_b64 = if include_screenshot { capture_window_png(target.hwnd).map(|png| base64::engine::general_purpose::STANDARD.encode(png)) } else { None };
    Ok(Observation {
        obs_id,
        window: target.clone(),
        nodes,
        captured_ms: 0,
        truncated,
        screenshot_b64,
    })
}

fn capture_window_png(hwnd_raw: i64) -> Option<Vec<u8>> {
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() { return None; }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w <= 4 || h <= 4 || w > 4096 || h > 4096 { return None; }
        let hdc_screen = GetWindowDC(Some(hwnd));
        if hdc_screen.is_invalid() { return None; }
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() { let _ = ReleaseDC(Some(hwnd), hdc_screen); return None; }
        let hbmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbmp.is_invalid() { let _ = DeleteDC(hdc_mem); let _ = ReleaseDC(Some(hwnd), hdc_screen); return None; }
        let old = SelectObject(hdc_mem, HGDIOBJ(hbmp.0));
        let ok = PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(2));
        let mut out = None;
        if ok.as_bool() {
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
                biCompression: BI_RGB.0, ..Default::default()
            };
            let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(hdc_mem, hbmp, 0, h as u32, Some(pixels.as_mut_ptr() as *mut core::ffi::c_void), &mut bmi, DIB_RGB_COLORS);
            if lines > 0 {
                let rgb = bgra_to_rgb(&pixels);
                out = encode_rgb_png(w as u32, h as u32, &rgb).ok();
            }
        }
        let _ = SelectObject(hdc_mem, old);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(Some(hwnd), hdc_screen);
        out
    }
}

fn idle_ms() -> u32 {
    unsafe {
        let mut lii = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if !GetLastInputInfo(&mut lii).as_bool() { return u32::MAX; }
        GetTickCount().wrapping_sub(lii.dwTime)
    }
}

fn esc_down() -> bool {
    unsafe { (GetAsyncKeyState(0x1B) as u16 & 0x8000) != 0 }
}

fn gate_block(gate: &ActGate) -> Option<&'static str> {
    if gate.cancel_epoch.load(Ordering::SeqCst) != gate.expected_epoch { return Some(codes::CANCELLED); }
    if esc_down() { return Some(codes::ESC); }
    if gate.quiet_ms > 0 && idle_ms() < gate.quiet_ms { return Some(codes::PAUSED); }
    None
}

enum FreshMatch<'a> {
    Found(&'a (ObservedNode, IUIAutomationElement)),
    Missing,
    Ambiguous,
    Disabled(&'a (ObservedNode, IUIAutomationElement)),
}

fn match_fresh<'a>(fresh: &'a [(ObservedNode, IUIAutomationElement)], sig: &ElementSignature) -> FreshMatch<'a> {
    let found: Vec<&(ObservedNode, IUIAutomationElement)> = fresh.iter()
        .filter(|(n, _)| n.role == sig.role && n.automation_id == sig.automation_id && n.name == sig.name && n.password == sig.password)
        .collect();
    match found.len() {
        0 => FreshMatch::Missing,
        1 => {
            let n = found[0];
            if n.0.enabled { FreshMatch::Found(n) } else { FreshMatch::Disabled(n) }
        }
        _ => {
            let enabled: Vec<&(ObservedNode, IUIAutomationElement)> = found.iter().copied().filter(|(n, _)| n.enabled).collect();
            if enabled.len() == 1 { FreshMatch::Found(enabled[0]) }
            else if enabled.is_empty() { FreshMatch::Disabled(found[0]) }
            else { FreshMatch::Ambiguous }
        }
    }
}

enum PatternOutcome {
    Ok(String),
    Fail(ActFailure),
    Scrolled,
}

fn dispatch_pattern(el: &IUIAutomationElement, role: ElementRole, action: &NativeAction, gate: &ActGate) -> PatternOutcome {
    unsafe {
        match action {
            NativeAction::Click => {
                match role {
                    ElementRole::Button => {
                        let p: IUIAutomationInvokePattern = match el.GetCurrentPatternAs(UIA_InvokePatternId) {
                            Ok(p) => p,
                            Err(_) => return PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "InvokePattern not available", false)),
                        };
                        // Last-moment gate check immediately before the UIA pattern call.
                        if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                        match p.Invoke() { Ok(()) => PatternOutcome::Ok("Invoke".into()), Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)) }
                    }
                    ElementRole::CheckBox | ElementRole::ToggleButton => {
                        let p: IUIAutomationTogglePattern = match el.GetCurrentPatternAs(UIA_TogglePatternId) {
                            Ok(p) => p,
                            Err(_) => return PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "TogglePattern not available", false)),
                        };
                        if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                        match p.Toggle() { Ok(()) => PatternOutcome::Ok("Toggle".into()), Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)) }
                    }
                    ElementRole::RadioButton | ElementRole::ListItem => {
                        if role == ElementRole::ListItem {
                            if let Ok(sp) = el.GetCurrentPatternAs::<windows::Win32::UI::Accessibility::IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId) {
                                let _ = sp.ScrollIntoView();
                                std::thread::sleep(std::time::Duration::from_millis(60));
                                if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed after scroll")); }
                            }
                        }
                        let p: IUIAutomationSelectionItemPattern = match el.GetCurrentPatternAs(UIA_SelectionItemPatternId) {
                            Ok(p) => p,
                            Err(_) => return PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "SelectionItemPattern not available", false)),
                        };
                        if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                        match p.Select() { Ok(()) => PatternOutcome::Ok("SelectionItem".into()), Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)) }
                    }
                    ElementRole::ComboBox | ElementRole::ComboBoxItem => {
                        let p: windows::Win32::UI::Accessibility::IUIAutomationExpandCollapsePattern = match el.GetCurrentPatternAs(UIA_ExpandCollapsePatternId) {
                            Ok(p) => p,
                            Err(_) => return PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "ExpandCollapsePattern not available", false)),
                        };
                        if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                        let already = element_expanded(el).unwrap_or(false);
                        if already { return PatternOutcome::Ok("ExpandCollapse".into()); }
                        match p.Expand() { Ok(()) => PatternOutcome::Ok("ExpandCollapse".into()), Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)) }
                    }
                    ElementRole::Edit => {
                        if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                        match el.SetFocus() { Ok(()) => PatternOutcome::Ok("SetFocus".into()), Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)) }
                    }
                    _ => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "control is not clickable", false)),
                }
            }
            NativeAction::Type { text } => {
                if role != ElementRole::Edit {
                    return PatternOutcome::Fail(ActFailure::failed(codes::NOT_EDITABLE, "target is not an edit field", false));
                }
                let p: IUIAutomationValuePattern = match el.GetCurrentPatternAs(UIA_ValuePatternId) {
                    Ok(p) => p,
                    Err(_) => return PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_NOT_SUPPORTED, "ValuePattern not available", false)),
                };
                if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                    return PatternOutcome::Fail(ActFailure::failed(codes::READ_ONLY, "edit field is read-only", false));
                }
                if let Some(code) = gate_block(gate) { return PatternOutcome::Fail(ActFailure::blocked(code, "gate changed before pattern")); }
                match p.SetValue(&BSTR::from(text.as_str())) {
                    Ok(()) => PatternOutcome::Ok("Value".into()),
                    Err(e) => PatternOutcome::Fail(ActFailure::failed(codes::PATTERN_FAILED, e.to_string(), false)),
                }
            }
        }
    }
}

impl CuaBackend for WindowsBackend {
    fn list_windows(&self) -> Result<Vec<WindowInfo>, CuaError> {
        let secure = secure_input_desktop();
        if secure { return Err(CuaError::plain(codes::SECURITY_DESKTOP)); }
        let mut hwnds: Vec<i64> = Vec::new();
        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::Win32::Foundation::BOOL {
            let out = &mut *(lparam.0 as *mut Vec<HWND>);
            out.push(hwnd);
            windows::Win32::Foundation::BOOL(1)
        }
        unsafe {
            let mut raw: Vec<HWND> = Vec::new();
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut raw as *mut Vec<HWND> as isize));
            for h in raw {
                if !IsWindowVisible(h).as_bool() { continue; }
                if window_title(h).trim().is_empty() { continue; }
                hwnds.push(h.0 as i64);
            }
        }
        let mut out = Vec::new();
        for h in hwnds {
            match probe_hwnd(h, false) {
                Ok(info) if !info.own => out.push(info),
                _ => {}
            }
            if out.len() >= 80 { break; }
        }
        Ok(out)
    }

    fn probe_window(&self, hwnd: i64) -> Result<WindowInfo, CuaError> {
        let secure = secure_input_desktop();
        if secure { return Err(CuaError::plain(codes::SECURITY_DESKTOP)); }
        probe_hwnd(hwnd, false)
    }

    fn observe(&self, target: &WindowTarget, obs_id: u64, include_screenshot: bool) -> Result<Observation, CuaError> {
        observe_tree(target, obs_id, include_screenshot)
    }

    fn act(&self, req: NativeActRequest) -> ActOutcome {
        if let Some(code) = gate_block(&req.gate) {
            return Err(ActFailure::blocked(code, "gate blocked before observing"));
        }
        let info = match validate_target(&req.target) {
            Ok(i) => i,
            Err(e) => return Err(ActFailure::blocked(&e.code, e.detail)),
        };
        if info.hwnd != req.target.hwnd || info.pid != req.target.pid {
            return Err(ActFailure::blocked(codes::TARGET_CHANGED, "target identity changed"));
        }
        if req.signature.password {
            return Err(ActFailure::blocked(codes::PASSWORD_FIELD, "password fields are never writable"));
        }
        let _com = init_com();
        let automation: IUIAutomation = match unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
            Ok(a) => a,
            Err(e) => return Err(ActFailure::blocked(codes::UNSUPPORTED, e.to_string())),
        };
        let root: IUIAutomationElement = match unsafe { automation.ElementFromHandle(HWND(req.target.hwnd as *mut core::ffi::c_void)) } {
            Ok(r) => r,
            Err(e) => return Err(ActFailure::blocked(codes::TARGET_LOST, e.to_string())),
        };
        let walker: IUIAutomationTreeWalker = match unsafe { automation.ControlViewWalker() } {
            Ok(w) => w,
            Err(e) => return Err(ActFailure::blocked(codes::UNSUPPORTED, e.to_string())),
        };
        let mut fresh: Vec<(ObservedNode, IUIAutomationElement)> = Vec::new();
        let mut truncated = false;
        let mut child = unsafe { walker.GetFirstChildElement(&root).ok() };
        while let Some(c) = child {
            if fresh.len() >= MAX_OBSERVATION_NODES { truncated = true; break; }
            unsafe { collect_with_elements(&walker, &c, None, 1, &mut fresh, &mut truncated); }
            child = unsafe { walker.GetNextSiblingElement(&c).ok() };
        }
        let _ = truncated;
        let (node, el) = match match_fresh(&fresh, &req.signature) {
            FreshMatch::Found(n) => (n.0.clone(), n.1.clone()),
            FreshMatch::Missing => return Err(ActFailure::blocked(codes::TARGET_MISSING, "target is no longer in the fresh observation")),
            FreshMatch::Disabled(n) => return Err(ActFailure::blocked(codes::TARGET_DISABLED, format!("target {} is disabled", n.0.name))),
            FreshMatch::Ambiguous => return Err(ActFailure::blocked(codes::TARGET_AMBIGUOUS, "more than one element matches the target signature")),
        };
        if node.password || req.signature.password {
            return Err(ActFailure::blocked(codes::PASSWORD_FIELD, "password fields are never writable"));
        }
        if !node.enabled {
            return Err(ActFailure::blocked(codes::TARGET_DISABLED, "target is disabled"));
        }
        // Final gate check immediately before the UIA pattern call (also repeated inside dispatch_pattern).
        if let Some(code) = gate_block(&req.gate) {
            return Err(ActFailure::blocked(code, "gate changed before dispatch"));
        }
        match dispatch_pattern(&el, node.role, &req.action, &req.gate) {
            PatternOutcome::Ok(pattern) => {
                std::thread::sleep(std::time::Duration::from_millis(35));
                Ok(ActSuccess { pattern, role: node.role, name: node.name, automation_id: node.automation_id, offscreen_scrolled: false })
            }
            PatternOutcome::Fail(f) => Err(f),
            PatternOutcome::Scrolled => Err(ActFailure::blocked(codes::UNSUPPORTED, "unexpected scroll state")),
        }
    }

    fn input_state(&self) -> Result<InputState, CuaError> {
        Ok(InputState { idle_ms: idle_ms(), esc_down: esc_down() })
    }
}
