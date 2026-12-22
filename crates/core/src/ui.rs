//! A very small immediate-mode UI on Direct2D. It repaints only on input or
//! when `Waker::wake` is called, so an idle window uses no CPU or GPU.
use crate::util::wide;
use std::collections::HashMap;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const BG: u32 = 0x15181d;
pub const PANEL: u32 = 0x1f242b;
pub const LINE: u32 = 0x343b45;
pub const TEXT: u32 = 0xe9edf2;
pub const MUTED: u32 = 0x9aa5b3;
pub const ACCENT: u32 = 0x4cc2a0;
pub const WARN: u32 = 0xf0a35e;
const ON_ACCENT: u32 = 0x08231b;
const MARGIN: f32 = 24.0;

pub fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |s: u32| (rgb >> s & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

/// Lets any thread ask the window to repaint (or close).
#[derive(Clone, Copy, Default)]
pub struct Waker(isize);
impl Waker {
    pub fn wake(&self) {
        unsafe { _ = PostMessageW(Some(HWND(self.0 as _)), WM_WAKE, WPARAM(0), LPARAM(0)) };
    }
}

pub trait App {
    fn started(&mut self, _waker: Waker) {}
    /// Draw everything.
    fn ui(&mut self, ui: &mut Ui);
    /// Runs on every wake, visible or not. Return false to close the window.
    fn tick(&mut self, _hwnd: HWND) -> bool {
        true
    }
    /// The window was shown, or hidden in the notification area.
    fn visible(&mut self, _on: bool) {}
    /// Text for a notification the first time the window is closed.
    fn first_hide(&mut self) -> Option<String> {
        None
    }
    /// This PC's screen turned on or off.
    fn display(&mut self, _on: bool) {}
}

pub struct Options<'a> {
    pub title: &'a str,
    pub width: i32,
    pub height: i32,
    /// Start in the notification area, with an optional message there.
    pub hidden: bool,
    pub notice: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Exit {
    /// The user chose Quit, or Windows is shutting down.
    Quit,
    /// `App::tick` returned false.
    App,
}

pub struct Outcome {
    pub exit: Exit,
    pub hidden: bool,
}

pub const CLASS: &[u16] = &class_name(*b"SwiftScreenUi\0\0");
pub const VIEW_CLASS: &[u16] = &class_name(*b"SwiftScreenView");
const WM_WAKE: u32 = WM_APP;
pub const WM_SHOW_APP: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
/// Enter on the tray icon; missing from the windows crate.
const NIN_KEYSELECT: u32 = WM_USER + 1;
pub const WM_QUIT_APP: u32 = WM_APP + 3;

const fn class_name(s: [u8; 15]) -> [u16; 16] {
    let mut o = [0; 16];
    let mut i = 0;
    while i < 15 {
        o[i] = s[i] as u16;
        i += 1;
    }
    o
}

struct Painter {
    target: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    fonts: HashMap<(u32, bool), IDWriteTextFormat>,
}

#[derive(Default, Clone)]
struct Input {
    mouse: (f32, f32),
    down: bool,
    clicked: bool,
    typed: String,
    backspace: bool,
    paste: bool,
    activate: bool,
    tab: i32,
}

pub struct Ui<'a> {
    p: &'a mut Painter,
    input: Input,
    focus: &'a mut usize,
    count: usize,
    pub hwnd: HWND,
    pub width: f32,
    pub y: f32,
    x: f32,
    right: f32,
    changed: bool,
    hand: bool,
}

impl Painter {
    fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc)?;
            let dpi = GetDpiForWindow(hwnd) as f32;
            // Software rendering: this window is static, and it spares the
            // process a whole graphics driver instance.
            let target = d2d.CreateHwndRenderTarget(
                &D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    dpiX: dpi,
                    dpiY: dpi,
                    ..Default::default()
                },
                &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: rc.right as u32, height: rc.bottom as u32 },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                },
            )?;
            let brush = target.CreateSolidColorBrush(&color(0, 1.0), None)?;
            Ok(Self { target, brush, write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?, fonts: HashMap::new() })
        }
    }

    fn font(&mut self, size: f32, bold: bool) -> Result<IDWriteTextFormat> {
        if let Some(f) = self.fonts.get(&((size * 10.0) as u32, bold)) {
            return Ok(f.clone());
        }
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let f = unsafe {
            self.write.CreateTextFormat(
                w!("Segoe UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?
        };
        self.fonts.insert(((size * 10.0) as u32, bold), f.clone());
        Ok(f)
    }

    fn layout(&mut self, s: &str, size: f32, bold: bool, w: f32) -> Result<(IDWriteTextLayout, DWRITE_TEXT_METRICS)> {
        let f = self.font(size, bold)?;
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.write.CreateTextLayout(&text, &f, w.max(1.0), 4000.0)?;
            let mut m = Default::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m))
        }
    }
}

type Rect = (f32, f32, f32, f32); // x, y, w, h

impl Ui<'_> {
    fn hover(&self, r: Rect) -> bool {
        let (x, y) = self.input.mouse;
        x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
    }

    fn fill(&mut self, r: Rect, radius: f32, c: u32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: r.0, top: r.1, right: r.0 + r.2, bottom: r.1 + r.3 },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.p.brush.SetColor(&color(c, 1.0));
            self.p.target.FillRoundedRectangle(&rr, &self.p.brush);
        }
    }

    fn stroke(&mut self, r: Rect, radius: f32, c: u32, w: f32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: r.0 + 0.5, top: r.1 + 0.5, right: r.0 + r.2 - 0.5, bottom: r.1 + r.3 - 0.5 },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.p.brush.SetColor(&color(c, 1.0));
            self.p.target.DrawRoundedRectangle(&rr, &self.p.brush, w, None);
        }
    }

    /// Draws text and returns its (width, height).
    fn text_at(&mut self, s: &str, x: f32, y: f32, w: f32, size: f32, bold: bool, c: u32) -> (f32, f32) {
        let Ok((l, m)) = self.p.layout(s, size, bold, w) else { return (0.0, size) };
        unsafe {
            self.p.brush.SetColor(&color(c, 1.0));
            let at = windows_numerics::Vector2 { X: x, Y: y };
            self.p.target.DrawTextLayout(at, &l, &self.p.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        (m.widthIncludingTrailingWhitespace, m.height)
    }

    fn centered(&mut self, s: &str, r: Rect, size: f32, bold: bool, c: u32) {
        if let Ok((_, m)) = self.p.layout(s, size, bold, 4000.0) {
            self.text_at(s, r.0 + (r.2 - m.width) / 2.0, r.1 + (r.3 - m.height) / 2.0, 4000.0, size, bold, c);
        }
    }

    /// Registers a focusable control: (hovered, focused, activated).
    fn control(&mut self, r: Rect) -> (bool, bool, bool) {
        self.count += 1;
        let hover = self.hover(r);
        if hover {
            self.hand = true;
            if self.input.clicked {
                *self.focus = 0;
            }
        }
        let focused = *self.focus == self.count;
        let hit = (hover && self.input.clicked) || (focused && self.input.activate);
        self.changed |= hit;
        (hover, focused, hit)
    }

    pub fn space(&mut self, h: f32) {
        self.y += h;
    }

    pub fn text(&mut self, s: &str, size: f32, bold: bool, c: u32) {
        let (_, h) = self.text_at(s, self.x, self.y, self.right - self.x, size, bold, c);
        self.y += h;
    }

    pub fn title(&mut self, s: &str) {
        self.text(s, 22.0, true, TEXT);
    }

    pub fn label(&mut self, s: &str) {
        self.space(18.0);
        self.text(s, 13.0, true, TEXT);
        self.space(6.0);
    }

    pub fn note(&mut self, s: &str) {
        self.text(s, 12.5, false, MUTED);
    }

    fn outline(&mut self, r: Rect, focused: bool) {
        if focused {
            self.stroke((r.0 - 2.0, r.1 - 2.0, r.2 + 4.0, r.3 + 4.0), 9.0, TEXT, 1.5);
        }
    }

    pub fn button(&mut self, s: &str, primary: bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 38.0);
        self.y += 38.0;
        let (hover, focused, hit) = self.control(r);
        let press = hover && self.input.down;
        let (bg, fg) = match (primary, hover, press) {
            (true, false, _) => (ACCENT, ON_ACCENT),
            (true, true, false) => (0x63d6b4, ON_ACCENT),
            (true, true, true) => (0x3ba987, ON_ACCENT),
            (false, false, _) => (PANEL, TEXT),
            (false, true, false) => (0x2a313a, TEXT),
            (false, true, true) => (LINE, TEXT),
        };
        self.fill(r, 7.0, bg);
        self.outline(r, focused);
        self.centered(s, r, 14.0, true, fg);
        hit
    }

    /// Row of mutually exclusive options.
    pub fn choice(&mut self, options: &[&str], selected: &mut usize) -> bool {
        let r = (self.x, self.y, self.right - self.x, 34.0);
        self.y += 34.0;
        self.fill(r, 7.0, PANEL);
        let w = r.2 / options.len() as f32;
        let mut any = false;
        for (i, o) in options.iter().enumerate() {
            let c = (r.0 + w * i as f32 + 3.0, r.1 + 3.0, w - 6.0, r.3 - 6.0);
            let (hover, focused, hit) = self.control(c);
            if hit && *selected != i {
                *selected = i;
                any = true;
            }
            let on = *selected == i;
            if on || hover {
                self.fill(c, 5.0, if on { 0x3a4450 } else { 0x2a313a });
            }
            self.outline(c, focused);
            self.centered(o, c, 13.0, on, if on { TEXT } else { MUTED });
        }
        any
    }

    pub fn toggle(&mut self, s: &str, value: &mut bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 30.0);
        self.y += 30.0;
        let (_, focused, hit) = self.control(r);
        if hit {
            *value = !*value;
        }
        self.text_at(s, r.0, r.1 + 6.0, r.2 - 60.0, 13.5, false, TEXT);
        let t = (r.0 + r.2 - 40.0, r.1 + 5.0, 40.0, 20.0);
        self.fill(t, 10.0, if *value { ACCENT } else { LINE });
        let knob = if *value { t.0 + 22.0 } else { t.0 + 2.0 };
        self.fill((knob, t.1 + 2.0, 16.0, 16.0), 8.0, if *value { ON_ACCENT } else { MUTED });
        self.outline(t, focused);
        hit
    }

    /// A clickable two-line entry.
    pub fn item(&mut self, title: &str, detail: &str, selected: bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 54.0);
        self.y += 60.0;
        let (hover, focused, hit) = self.control(r);
        self.fill(r, 8.0, if hover { 0x2a313a } else { PANEL });
        if selected {
            self.stroke(r, 8.0, ACCENT, 1.5);
        }
        self.outline(r, focused);
        self.text_at(title, r.0 + 14.0, r.1 + 8.0, r.2 - 28.0, 14.5, true, TEXT);
        self.text_at(detail, r.0 + 14.0, r.1 + 29.0, r.2 - 28.0, 12.0, false, MUTED);
        hit
    }

    /// Single-line text box. Returns true when Enter is pressed in it.
    pub fn field(&mut self, value: &mut String, placeholder: &str, max: usize, allowed: fn(char) -> bool) -> bool {
        let r = (self.x, self.y, self.right - self.x, 38.0);
        self.y += 38.0;
        let (_, _, _) = self.control(r);
        if self.hover(r) && self.input.clicked {
            *self.focus = self.count;
        }
        let focused = *self.focus == self.count;
        if focused {
            let mut add = std::mem::take(&mut self.input.typed);
            if std::mem::take(&mut self.input.paste) {
                add.push_str(clipboard(self.hwnd).trim());
            }
            for c in add.chars().filter(|c| allowed(*c)) {
                if value.chars().count() < max {
                    value.push(c);
                }
            }
            if self.input.backspace {
                value.pop();
            }
        }
        self.fill(r, 7.0, 0x0f1216);
        self.stroke(r, 7.0, if focused { ACCENT } else { LINE }, 1.0);
        let (s, c) = if value.is_empty() { (placeholder, 0x77828f) } else { (value.as_str(), TEXT) };
        let s = s.to_owned();
        let (w, h) = self.text_at(&s, r.0 + 12.0, r.1 + 9.0, r.2 - 24.0, 14.5, false, c);
        if focused {
            let x = r.0 + 12.0 + if value.is_empty() { 0.0 } else { w };
            self.fill((x, r.1 + 9.0, 1.5, h), 0.0, TEXT);
        }
        focused && self.input.activate
    }

    /// Big, easily read digits.
    pub fn code(&mut self, s: &str) {
        let r = (self.x, self.y, self.right - self.x, 76.0);
        self.y += 76.0;
        self.fill(r, 10.0, PANEL);
        self.centered(s, r, 40.0, true, TEXT);
    }

    /// Key figures side by side: (value, caption).
    pub fn figures(&mut self, items: &[(String, &str)]) {
        let r = (self.x, self.y, self.right - self.x, 64.0);
        self.y += 64.0;
        self.fill(r, 10.0, PANEL);
        let w = r.2 / items.len() as f32;
        for (i, (v, caption)) in items.iter().enumerate() {
            let x = r.0 + w * i as f32;
            self.centered(v, (x, r.1 + 8.0, w, 28.0), 19.0, true, TEXT);
            self.centered(caption, (x, r.1 + 38.0, w, 16.0), 11.5, false, MUTED);
        }
    }
}

fn clipboard(hwnd: HWND) -> String {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return String::new();
        }
        let mut s = String::new();
        if let Ok(h) = GetClipboardData(13 /* CF_UNICODETEXT */) {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if !p.is_null() {
                s = PCWSTR(p).to_string().unwrap_or_default();
                _ = GlobalUnlock(HGLOBAL(h.0));
            }
        }
        _ = CloseClipboard();
        s
    }
}

struct Window<'a> {
    app: &'a mut dyn App,
    painter: Option<Painter>,
    input: Input,
    focus: usize,
    count: usize,
    size: (f32, f32),
    tip: String,
    visible: bool,
    exit: Exit,
    taskbar_created: u32,
}

impl Window<'_> {
    fn paint(&mut self, hwnd: HWND) {
        if self.painter.is_none() {
            self.painter = Painter::new(hwnd).ok();
        }
        let Some(p) = &mut self.painter else { return };
        let input = std::mem::take(&mut self.input);
        self.input.mouse = input.mouse;
        self.input.down = input.down;
        if input.tab != 0 && self.count > 0 {
            let n = self.count as i32;
            self.focus = ((self.focus as i32 - 1 + input.tab).rem_euclid(n) + 1) as usize;
        }
        unsafe {
            p.target.BeginDraw();
            p.target.Clear(Some(&color(BG, 1.0)));
            let mut ui = Ui {
                p,
                input,
                focus: &mut self.focus,
                count: 0,
                hwnd,
                width: self.size.0,
                y: MARGIN,
                x: MARGIN,
                right: self.size.0 - MARGIN,
                changed: false,
                hand: false,
            };
            self.app.ui(&mut ui);
            let (changed, hand) = (ui.changed, ui.hand);
            self.count = ui.count;
            if p.target.EndDraw(None, None).is_err() {
                self.painter = None;
            }
            SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
            if changed || self.painter.is_none() {
                _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }

    unsafe fn show(&mut self, hwnd: HWND) {
        self.visible = true;
        self.app.visible(true);
        _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
        _ = SetForegroundWindow(hwnd);
        _ = InvalidateRect(Some(hwnd), None, false);
    }

    unsafe fn hide(&mut self, hwnd: HWND) {
        self.visible = false;
        self.painter = None; // nothing to draw, so keep nothing in memory
        _ = ShowWindow(hwnd, SW_HIDE);
        self.app.visible(false);
        if let Some(n) = self.app.first_hide() {
            tray(hwnd, NIM_MODIFY, &self.tip, Some(&n));
        }
    }

    unsafe fn menu(&mut self, hwnd: HWND) {
        let Ok(m) = CreatePopupMenu() else { return };
        _ = AppendMenuW(m, MF_STRING, 1, w!("Open"));
        _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(m, MF_STRING, 2, w!("Quit"));
        _ = SetMenuDefaultItem(m, 1, 0);
        let mut at = POINT::default();
        _ = GetCursorPos(&mut at);
        // Without these two the menu would not close when clicking elsewhere.
        _ = SetForegroundWindow(hwnd);
        let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        _ = DestroyMenu(m);
        match pick.0 {
            1 => self.show(hwnd),
            2 => _ = PostMessageW(Some(hwnd), WM_QUIT_APP, WPARAM(0), LPARAM(0)),
            _ => {}
        }
    }
}

/// The app's own icon at the size this system uses for `metric`.
pub fn app_icon(metric: SYSTEM_METRICS_INDEX) -> Option<HICON> {
    unsafe {
        let s = GetSystemMetrics(metric);
        let inst = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(Some(inst.into()), PCWSTR(1 as _), IMAGE_ICON, s, s, LR_SHARED).ok()?;
        Some(HICON(h.0))
    }
}

unsafe fn tray(hwnd: HWND, action: NOTIFY_ICON_MESSAGE, tip: &str, notice: Option<&str>) {
    fn put(to: &mut [u16], s: &str) {
        let n = to.len() - 1;
        for (d, c) in to[..n].iter_mut().zip(s.encode_utf16()) {
            *d = c;
        }
    }
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: WM_TRAY,
        hIcon: app_icon(SM_CXSMICON).or_else(|| LoadIconW(None, IDI_APPLICATION).ok()).unwrap_or_default(),
        ..Default::default()
    };
    put(&mut d.szTip, tip);
    if let Some(n) = notice {
        d.uFlags |= NIF_INFO;
        d.dwInfoFlags = NIIF_NONE;
        put(&mut d.szInfoTitle, tip);
        put(&mut d.szInfo, n);
    }
    _ = Shell_NotifyIconW(action, &d);
    if action == NIM_ADD {
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
}

/// Opens a fixed-size window that lives in the notification area when closed.
pub fn run(o: Options, app: &mut dyn App) -> Result<Outcome> {
    unsafe {
        _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: PCWSTR(CLASS.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: app_icon(SM_CXICON).map_or_else(|| LoadIconW(None, IDI_APPLICATION), Ok)?,
            ..Default::default()
        };
        RegisterClassW(&class); // fails harmlessly the second time
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut win = Window {
            app,
            painter: None,
            input: Input::default(),
            focus: 0,
            count: 0,
            size: (o.width as f32, o.height as f32),
            tip: o.title.to_owned(),
            visible: false,
            exit: Exit::App,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        };
        let title = wide(o.title);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(CLASS.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            o.width,
            o.height,
            None,
            None,
            Some(inst.into()),
            None,
        )?;
        resize(hwnd, o.width, o.height, style);
        if let Some(i) = app_icon(SM_CXSMICON) {
            SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(i.0 as isize)));
        }
        let dark: i32 = 1;
        _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        win.app.started(Waker(hwnd.0 as isize));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut win as *mut _ as isize);
        // Reports the current state at once, then every change.
        let power = RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        tray(hwnd, NIM_ADD, o.title, o.notice.as_deref().filter(|_| o.hidden));
        if o.hidden {
            win.app.visible(false);
        } else {
            win.show(hwnd);
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        if let Ok(p) = power {
            _ = UnregisterPowerSettingNotification(p);
        }
        Ok(Outcome { exit: win.exit, hidden: !win.visible })
    }
}

unsafe fn resize(hwnd: HWND, w: i32, h: i32, style: WINDOW_STYLE) {
    let dpi = GetDpiForWindow(hwnd);
    let px = |v: i32| v * dpi as i32 / 96;
    let mut rc = RECT { left: 0, top: 0, right: px(w), bottom: px(h) };
    _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
    _ = SetWindowPos(hwnd, None, 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
}

/// For WM_POWERBROADCAST: whether the screen just turned on or off.
pub fn display_change(wp: WPARAM, lp: LPARAM) -> Option<bool> {
    if wp.0 as u32 != PBT_POWERSETTINGCHANGE || lp.0 == 0 {
        return None;
    }
    let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
    (s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE).then_some(s.Data[0] != 0)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let win = &mut *ptr;
    let mut repaint = true;
    match msg {
        WM_PAINT => {
            // Validate first: anything the app triggers while drawing must be
            // able to request another paint.
            _ = ValidateRect(Some(hwnd), None);
            win.paint(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let s = 96.0 / GetDpiForWindow(hwnd) as f32;
            win.input.mouse = ((lp.0 as i16) as f32 * s, ((lp.0 >> 16) as i16) as f32 * s);
            if msg == WM_LBUTTONDOWN {
                win.input.down = true;
                SetCapture(hwnd);
            } else if msg == WM_LBUTTONUP {
                win.input.clicked = win.input.down;
                win.input.down = false;
                _ = ReleaseCapture();
            }
        }
        WM_CHAR => match wp.0 as u32 {
            8 => win.input.backspace = true,
            22 => win.input.paste = true,
            13 => win.input.activate = true,
            c if c >= 32 => win.input.typed.extend(char::from_u32(c)),
            _ => repaint = false,
        },
        WM_KEYDOWN if wp.0 == VK_TAB.0 as usize => {
            win.input.tab = if GetKeyState(VK_SHIFT.0 as i32) < 0 { -1 } else { 1 };
        }
        WM_WAKE => {
            if !win.app.tick(hwnd) {
                _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_SHOW_APP => win.show(hwnd),
        WM_TRAY => {
            match lp.0 as u16 as u32 {
                NIN_SELECT | NIN_KEYSELECT => win.show(hwnd),
                WM_CONTEXTMENU => win.menu(hwnd),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            win.hide(hwnd);
            return LRESULT(0);
        }
        // Windows is shutting down, or an installer asked us to make way.
        WM_ENDSESSION if wp.0 == 0 => return LRESULT(0),
        WM_QUIT_APP | WM_ENDSESSION => {
            win.exit = Exit::Quit;
            _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_POWERBROADCAST => {
            if let Some(on) = display_change(wp, lp) {
                win.app.display(on);
            }
            return LRESULT(1);
        }
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => return LRESULT(1),
        WM_DPICHANGED => {
            win.painter = None;
            let r = &*(lp.0 as *const RECT);
            _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        WM_DESTROY => {
            tray(hwnd, NIM_DELETE, "", None);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        // Explorer restarted, or came up after us at sign-in.
        m if m == win.taskbar_created => tray(hwnd, NIM_ADD, &win.tip, None),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    if repaint && win.visible {
        _ = InvalidateRect(Some(hwnd), None, false);
    }
    LRESULT(0)
}
