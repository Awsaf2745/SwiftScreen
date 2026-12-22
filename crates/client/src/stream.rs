//! The full-screen viewer window: presents in step with the display and
//! forwards mouse and keyboard.
use crate::decoder::Picture;
use crate::session::{Connected, End, Session, Shape};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use swiftscreen_core::gfx::{letterbox, Converter, Gpu};
use swiftscreen_core::log;
use swiftscreen_core::ui::{app_icon, color, display_change, VIEW_CLASS, WM_QUIT_APP, WM_SHOW_APP};
use swiftscreen_core::util::{boost_thread, now_us, wide};
use swiftscreen_core::wire::{Control, Datagram};
use windows::core::{w, Interface, Owned, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::{WaitForSingleObject, WaitForSingleObjectEx};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Shared {
    session: Arc<Session>,
    /// Client area, packed as width << 32 | height.
    size: AtomicU64,
    video: AtomicU64,
    stats: AtomicBool,
    /// Keep a frame in hand to hide network jitter, rather than always showing the newest.
    smooth: bool,
    hint_until: u64,
}

fn pack(w: u32, h: u32) -> u64 {
    (w as u64) << 32 | h as u64
}
fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// Decides which decoded picture each display refresh shows.
#[derive(Default)]
struct Pacer {
    surplus_since: Option<u64>,
}

impl Pacer {
    /// Given how many pictures wait, how many of the oldest to skip first.
    ///
    /// Showing pictures one per refresh absorbs bursts: a late frame leaves one
    /// waiting, which then cushions the next delay. If that cushion never gets
    /// used it is only added delay (or the clocks drift), so it is let go.
    fn skip(&mut self, waiting: usize, smooth: bool, now: u64) -> usize {
        if waiting <= 1 {
            self.surplus_since = None;
            return 0;
        }
        if !smooth {
            return waiting - 1;
        }
        if waiting > 3 {
            self.surplus_since = None;
            return waiting - 2;
        }
        let since = *self.surplus_since.get_or_insert(now);
        if now - since > 400_000 {
            self.surplus_since = None;
            return 1;
        }
        0
    }
}

struct Renderer {
    gpu: Gpu,
    swap: IDXGISwapChain2,
    waitable: Owned<HANDLE>,
    d2d: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    font: IDWriteTextFormat,
    size: (u32, u32),
    back: Option<(ID3D11Texture2D, ID2D1Bitmap1)>,
    conv: Option<((u32, u32), Converter, ID3D11VideoProcessorOutputView)>,
    cursor: Option<(Arc<Shape>, ID2D1Bitmap1)>,
}

const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

impl Renderer {
    fn new(gpu: Gpu, hwnd: HWND) -> Result<Self> {
        unsafe {
            let dxgi: IDXGIDevice = gpu.device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: SWAP_FLAGS.0 as u32,
                ..Default::default()
            };
            let swap: IDXGISwapChain2 = factory.CreateSwapChainForHwnd(&gpu.device, hwnd, &desc, None, None)?.cast()?;
            _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            swap.SetMaximumFrameLatency(1)?;
            let waitable = Owned::new(swap.GetFrameLatencyWaitableObject());
            let d2d = D2D1CreateDevice(&dxgi, None)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let brush = d2d.CreateSolidColorBrush(&color(0, 1.0), None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let px = 14.0 * GetDpiForWindow(hwnd) as f32 / 96.0;
            let font = write.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                px,
                w!("en-us"),
            )?;
            Ok(Self { gpu, swap, waitable, d2d, brush, font, size: (0, 0), back: None, conv: None, cursor: None })
        }
    }

    fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        if self.size == size && self.back.is_some() {
            return Ok(());
        }
        self.back = None;
        self.conv = None;
        unsafe {
            self.d2d.SetTarget(None);
            self.gpu.context.ClearState();
            self.gpu.context.Flush();
            self.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, SWAP_FLAGS)?;
            let tex: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.d2d.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&props))?;
            self.back = Some((tex, bmp));
        }
        self.size = size;
        Ok(())
    }

    fn draw(&mut self, pic: Option<&Picture>, sh: &Shared) -> Result<()> {
        let size = self.size;
        let hz = sh.session.hz.load(Relaxed);
        let (back, target) = self.back.clone().ok_or(E_FAIL)?;
        let mut view = None;
        if let Some(p) = pic {
            let c = p.crop;
            let video = ((c.right - c.left) as u32, (c.bottom - c.top) as u32);
            if self.conv.as_ref().is_none_or(|k| k.0 != video) {
                let conv = Converter::new(&self.gpu, video, size, hz, false, 0)?;
                let v = conv.output_view(&back)?;
                self.conv = Some((video, conv, v));
                sh.video.store(pack(video.0, video.1), Relaxed);
            }
            let (_, conv, v) = self.conv.as_ref().unwrap();
            let dest = letterbox(video, size);
            conv.convert(&p.texture, p.slice, c, v, dest)?;
            view = Some((dest, video));
        }
        unsafe {
            self.d2d.SetTarget(&target);
            self.d2d.BeginDraw();
            if pic.is_none() {
                self.d2d.Clear(Some(&color(0x15181d, 1.0)));
                let s = format!("Waiting for {}…", sh.session.host_name);
                self.text(&s, 24.0, 24.0);
            }
            if let Some((dest, video)) = view {
                self.draw_cursor(sh, dest, video)?;
            }
            if now_us() < sh.hint_until {
                self.text("F11: window or full screen     Ctrl+Alt+S: statistics     Ctrl+Alt+Q: disconnect", 24.0, size.1 as f32 - 64.0);
            }
            if sh.stats.load(Relaxed) {
                let r = sh.session.report.lock().unwrap().clone();
                let s = format!(
                    "{:.0} fps shown of {:.0}   {:.1} Mbps   delay {:.1} ms (worst {:.1})   network {:.1} ms   loss {:.1}%",
                    r.fps, r.decoded, r.mbps, r.delay_ms, r.delay_max_ms, r.rtt_ms, r.loss * 100.0
                );
                self.text(&s, 24.0, 24.0);
            }
            self.d2d.EndDraw(None, None)?;
        }
        Ok(())
    }

    /// White text on a dark plate, at pixel coordinates.
    unsafe fn text(&self, s: &str, x: f32, y: f32) {
        let t: Vec<u16> = s.encode_utf16().collect();
        let h = self.font.GetFontSize() * 1.4;
        let w = (t.len() as f32 * self.font.GetFontSize() * 0.56).min(self.size.0 as f32 - x * 2.0);
        let r = D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h };
        self.brush.SetColor(&color(0, 0.72));
        let plate = D2D_RECT_F { left: x - 10.0, top: y - 6.0, right: r.right + 10.0, bottom: r.bottom + 6.0 };
        self.d2d.FillRectangle(&plate, &self.brush);
        self.brush.SetColor(&color(0xffffff, 1.0));
        self.d2d.DrawText(&t, &self.font, &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }

    unsafe fn draw_cursor(&mut self, sh: &Shared, dest: RECT, video: (u32, u32)) -> Result<()> {
        let (x, y, shape) = {
            let c = sh.session.cursor.lock().unwrap();
            let (true, Some(s)) = (c.visible, &c.shape) else { return Ok(()) };
            (c.x as f32, c.y as f32, s.clone())
        };
        if self.cursor.as_ref().is_none_or(|(s, _)| !Arc::ptr_eq(s, &shape)) {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let size = D2D_SIZE_U { width: shape.size.0, height: shape.size.1 };
            let b = self.d2d.CreateBitmap(size, Some(shape.bgra.as_ptr() as _), shape.size.0 * 4, &props)?;
            self.cursor = Some((shape.clone(), b));
        }
        let k = (dest.right - dest.left) as f32 / video.0 as f32;
        let (l, t) = (dest.left as f32 + x * k, dest.top as f32 + y * k);
        let r = D2D_RECT_F { left: l, top: t, right: l + shape.size.0 as f32 * k, bottom: t + shape.size.1 as f32 * k };
        self.d2d.DrawBitmap(&self.cursor.as_ref().unwrap().1, Some(&r), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        Ok(())
    }

    fn run(&mut self, sh: &Shared) -> Result<()> {
        let s = &sh.session;
        let mut pacer = Pacer::default();
        let mut current: Option<Picture> = None;
        let mut hint = true;
        while s.alive.load(Relaxed) {
            if s.pictures.lock().unwrap().is_empty() {
                let r = unsafe { WaitForSingleObject(s.event(), 250) };
                let hint_over = hint && now_us() >= sh.hint_until;
                hint &= !hint_over;
                // Nothing new: leave the last image up and use no GPU at all.
                if r == WAIT_TIMEOUT && !hint_over && !sh.stats.load(Relaxed) && self.back.is_some() {
                    continue;
                }
            }
            // Released when the display has taken the previous frame, so the
            // choice below is made as late as possible.
            unsafe { WaitForSingleObjectEx(*self.waitable, 100, true) };
            let size = unpack(sh.size.load(Relaxed));
            if size.0 == 0 || size.1 == 0 {
                // Minimised: keep only the newest picture and idle.
                let mut q = s.pictures.lock().unwrap();
                while q.len() > 1 {
                    q.pop_front();
                }
                current = q.pop_front().or(current);
                drop(q);
                std::thread::sleep(std::time::Duration::from_millis(30));
                continue;
            }
            self.resize(size)?;
            let fresh = {
                let mut q = s.pictures.lock().unwrap();
                let n = pacer.skip(q.len(), sh.smooth, now_us());
                q.drain(..n);
                s.counters.late.fetch_add(n as u32, Relaxed);
                q.pop_front()
            };
            let is_new = fresh.is_some();
            if is_new {
                current = fresh;
            }
            self.draw(current.as_ref(), sh)?;
            unsafe { self.swap.Present(1, DXGI_PRESENT(0)) }.ok()?;
            if let (true, Some(p)) = (is_new, &current) {
                let c = &s.counters;
                let host_now = now_us() as i64 + s.clock.load(Relaxed);
                let age = (host_now - p.captured_us as i64).max(0) as u64;
                c.shown.fetch_add(1, Relaxed);
                c.latency_us.fetch_add(age, Relaxed);
                c.latency_max_us.fetch_max(age, Relaxed);
                c.latency_n.fetch_add(1, Relaxed);
            }
        }
        Ok(())
    }
}

struct View {
    shared: Arc<Shared>,
    keys: HashSet<(u16, bool)>,
    buttons: u32,
    last_mouse: Option<(i32, i32)>,
    windowed: bool,
    placement: WINDOWPLACEMENT,
}

impl View {
    /// Client pixels to 0..=65535 across the picture.
    fn map(&self, x: i32, y: i32) -> Option<(u16, u16)> {
        let video = unpack(self.shared.video.load(Relaxed));
        if video.0 == 0 {
            return None;
        }
        let r = letterbox(video, unpack(self.shared.size.load(Relaxed)));
        let f = |v: i32, lo: i32, hi: i32| ((v.clamp(lo, hi - 1) - lo) as i64 * 65535 / (hi - lo - 1).max(1) as i64) as u16;
        Some((f(x, r.left, r.right), f(y, r.top, r.bottom)))
    }

    fn steer(&self, x: u16, y: u16) {
        let video = unpack(self.shared.video.load(Relaxed));
        let s = &self.shared.session;
        let mut c = s.cursor.lock().unwrap();
        let hot = c.shape.as_ref().map_or((0, 0), |s| s.hot);
        c.x = (x as u64 * (video.0 as u64 - 1) / 65535) as i32 - hot.0;
        c.y = (y as u64 * (video.1 as u64 - 1) / 65535) as i32 - hot.1;
        c.visible = true;
        c.local_until = now_us() + 200_000;
        drop(c);
        s.redraw();
    }

    fn release_all(&mut self) {
        for (scan, extended) in self.keys.drain() {
            _ = self.shared.session.writer.send(&Control::Key { scan, extended, down: false });
        }
    }

    unsafe fn toggle_fullscreen(&mut self, hwnd: HWND) {
        self.windowed = !self.windowed;
        if self.windowed {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize);
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED;
            _ = SetWindowPlacement(hwnd, &self.placement);
            _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags);
        } else {
            _ = GetWindowPlacement(hwnd, &mut self.placement);
            fill_monitor(hwnd);
        }
    }
}

unsafe fn fill_monitor(hwnd: HWND) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
    let r = mi.rcMonitor;
    SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as isize);
    _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_FRAMECHANGED);
}

/// Shows the stream until it ends, and says why it did.
pub fn run(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> End {
    let session = connected.session.clone();
    match unsafe { run_inner(connected, smooth, windowed, stats) } {
        Ok(()) => {}
        Err(e) => {
            log!("viewer failed: {e}");
            session.end(End::Problem(format!("Couldn't show the video ({e}).")));
        }
    }
    let why = session.ended.lock().unwrap().take();
    why.unwrap_or(End::Here)
}

unsafe fn run_inner(connected: Connected, smooth: bool, windowed: bool, stats: bool) -> Result<()> {
    let session = connected.session.clone();
    let gpu = Gpu::new(None)?;
    let inst = GetModuleHandleW(None)?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst.into(),
        lpszClassName: PCWSTR(VIEW_CLASS.as_ptr()),
        hIcon: app_icon(SM_CXICON).map_or_else(|| LoadIconW(None, IDI_APPLICATION), Ok)?,
        ..Default::default()
    };
    RegisterClassW(&class);
    let title = wide(&format!("{} - SwiftScreen", session.host_name));
    let mut at = POINT::default();
    _ = GetCursorPos(&mut at);
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(VIEW_CLASS.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        1280,
        760,
        None,
        None,
        Some(inst.into()),
        None,
    )?;
    let shared = Arc::new(Shared {
        session: session.clone(),
        size: AtomicU64::new(0),
        video: AtomicU64::new(0),
        stats: AtomicBool::new(stats),
        smooth,
        hint_until: now_us() + 5_000_000,
    });
    let mut view = View {
        shared: shared.clone(),
        keys: HashSet::new(),
        buttons: 0,
        last_mouse: None,
        windowed,
        placement: WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() },
    };
    _ = GetWindowPlacement(hwnd, &mut view.placement);
    view.placement.showCmd = SW_SHOWNORMAL.0 as u32;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut view as *mut _ as isize);
    if !windowed {
        fill_monitor(hwnd);
    }
    _ = ShowWindow(hwnd, if windowed { SW_SHOWNOACTIVATE } else { SW_SHOW });
    if !windowed {
        // An automatic connection isn't allowed to take the focus, but the
        // picture should still come up in front.
        for z in [HWND_TOPMOST, HWND_NOTOPMOST] {
            _ = SetWindowPos(hwnd, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        _ = SetForegroundWindow(hwnd);
    }
    let mut rc = RECT::default();
    GetClientRect(hwnd, &mut rc)?;
    shared.size.store(pack(rc.right as u32, rc.bottom as u32), Relaxed);
    session.hwnd.store(hwnd.0 as isize, Relaxed);
    SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);

    let mut renderer = Renderer::new(gpu.clone(), hwnd)?;
    let (session, mut threads) = connected.run(gpu);
    struct Move(Renderer);
    unsafe impl Send for Move {}
    impl Move {
        fn run(&mut self, sh: &Shared) -> Result<()> {
            self.0.run(sh)
        }
    }
    let sh = shared.clone();
    renderer.resize((rc.right.max(1) as u32, rc.bottom.max(1) as u32))?;
    let mut r = Move(renderer);
    threads.push(std::thread::spawn(move || {
        boost_thread();
        if let Err(e) = r.run(&sh) {
            log!("render: {e}");
            sh.session.end(End::Lost("The graphics driver restarted.".into()));
        }
    }));

    let power = RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).0 > 0 {
        DispatchMessageW(&m);
    }
    if let Ok(p) = power {
        _ = UnregisterPowerSettingNotification(p);
    }
    _ = session.writer.send(&Control::Bye);
    session.end(End::Here);
    for t in threads {
        _ = t.join();
    }
    session.pictures.lock().unwrap().clear();
    SetThreadExecutionState(ES_CONTINUOUS);
    Ok(())
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut View;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    // Copy out what re-entrant messages could otherwise alias.
    let shared = (*ptr).shared.clone();
    let session = &shared.session;
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    match msg {
        WM_SIZE => {
            shared.size.store(pack(lp.0 as u16 as u32, (lp.0 >> 16) as u16 as u32), Relaxed);
            session.redraw();
        }
        WM_PAINT => {
            _ = ValidateRect(Some(hwnd), None);
            session.redraw();
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => {
            // The host's cursor is drawn in the picture instead.
            let video = shared.video.load(Relaxed) != 0;
            SetCursor(if video { None } else { LoadCursorW(None, IDC_ARROW).ok() });
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            // Windows also sends this when the window appears or changes under
            // a still mouse; that must not drag the host's cursor here.
            let last = (*ptr).last_mouse.replace((x, y));
            if last.is_some_and(|l| l != (x, y)) {
                if let Some((x, y)) = (*ptr).map(x, y) {
                    (*ptr).steer(x, y);
                    session.send(&Datagram::MouseMove { x, y });
                }
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN
        | WM_XBUTTONUP => {
            let b = match msg {
                WM_LBUTTONDOWN | WM_LBUTTONUP => 0,
                WM_RBUTTONDOWN | WM_RBUTTONUP => 1,
                WM_MBUTTONDOWN | WM_MBUTTONUP => 2,
                _ => 2 + ((wp.0 >> 16) as u8 & 3),
            };
            let down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN);
            if let Some((x, y)) = (*ptr).map(x, y) {
                _ = session.writer.send(&Control::Button { button: b, down, x, y });
            }
            (*ptr).buttons = if down { (*ptr).buttons | 1 << b } else { (*ptr).buttons & !(1 << b) };
            if (*ptr).buttons != 0 {
                SetCapture(hwnd);
            } else {
                _ = ReleaseCapture();
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            _ = session.writer.send(&Control::Wheel { delta: (wp.0 >> 16) as i16, horizontal: msg == WM_MOUSEHWHEEL });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let held = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
            let repeat = lp.0 >> 30 & 1 == 1;
            if vk == VK_F11 {
                if down && !repeat {
                    (*ptr).toggle_fullscreen(hwnd);
                }
                return LRESULT(0);
            }
            if down && held(VK_CONTROL) && held(VK_MENU) && (vk == VK_Q || vk == VK_S) {
                if vk == VK_Q {
                    _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                } else if !repeat {
                    shared.stats.fetch_xor(true, Relaxed);
                    session.redraw();
                }
                return LRESULT(0);
            }
            if down && vk == VK_F4 && held(VK_MENU) {
                _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            let (scan, extended) = ((lp.0 >> 16) as u16 & 0xff, lp.0 >> 24 & 1 == 1);
            if scan != 0 {
                if down {
                    (*ptr).keys.insert((scan, extended));
                } else {
                    (*ptr).keys.remove(&(scan, extended));
                }
                _ = session.writer.send(&Control::Key { scan, extended, down });
            }
        }
        WM_KILLFOCUS => (*ptr).release_all(),
        WM_SHOW_APP => _ = SetForegroundWindow(hwnd),
        WM_POWERBROADCAST => {
            if wp.0 as u32 == PBT_APMSUSPEND || display_change(wp, lp) == Some(false) {
                log!("screen off");
                session.end(End::ScreenOff);
            }
            return LRESULT(1);
        }
        WM_ENDSESSION if wp.0 == 0 => {}
        WM_QUIT_APP | WM_ENDSESSION => session.end(End::Quit),
        WM_SYSCOMMAND if wp.0 as u32 & 0xfff0 == SC_KEYMENU => return LRESULT(0),
        WM_CLOSE => {
            (*ptr).release_all();
            _ = DestroyWindow(hwnd);
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            session.hwnd.store(0, Relaxed);
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::Pacer;

    /// Runs frames with the given arrival times through a 120 Hz display.
    /// Returns (refreshes without a new frame, frames skipped).
    fn play(arrivals: &[u64], smooth: bool) -> (u32, u32) {
        let (mut p, mut waiting, mut i, mut t) = (Pacer::default(), 0usize, 0, 0u64);
        let (mut repeats, mut skipped) = (0, 0);
        while i < arrivals.len() || waiting > 0 {
            while i < arrivals.len() && arrivals[i] <= t {
                waiting += 1;
                i += 1;
            }
            let n = p.skip(waiting, smooth, t);
            waiting -= n;
            skipped += n as u32;
            if waiting > 0 {
                waiting -= 1;
            } else {
                repeats += 1;
            }
            t += 8_333;
        }
        (repeats, skipped)
    }

    #[test]
    fn steady_stream_is_untouched() {
        let a: Vec<u64> = (0..600).map(|i| i * 8_333 + 4_000).collect();
        let (repeats, skipped) = play(&a, true);
        assert!(repeats <= 1 && skipped == 0, "{repeats} {skipped}");
    }

    #[test]
    fn smooth_mode_absorbs_jitter_that_fast_mode_shows() {
        // Every tenth frame arrives 7 ms late.
        let a: Vec<u64> = (0..600).map(|i| i * 8_333 + 4_000 + if i % 10 == 9 { 7_000 } else { 0 }).collect();
        let (smooth, fast) = (play(&a, true), play(&a, false));
        assert!(smooth.0 + smooth.1 < 35, "smooth {smooth:?}");
        assert!(fast.0 + fast.1 > 100, "fast {fast:?}");
    }

    #[test]
    fn stall_does_not_leave_lasting_delay() {
        let mut p = Pacer::default();
        assert_eq!(p.skip(10, true, 0), 8);
        assert_eq!(p.skip(2, true, 10_000), 0);
        assert_eq!(p.skip(2, true, 500_000), 1);
    }
}
