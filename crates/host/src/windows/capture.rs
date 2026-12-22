//! Desktop Duplication: finished frames stay on the GPU, and the cursor comes
//! separately so that moving it never costs an encoded frame.
use swiftscreen_core::gfx::Gpu;
use swiftscreen_core::util::{from_wide, now_us, qpc_to_us, wide};
use swiftscreen_core::wire::Control;
use windows::core::{Interface, Result, PCWSTR};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// GDI name such as `\\.\DISPLAY1`.
    pub device: String,
    /// Hardware id of the attached monitor.
    pub hardware: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub primary: bool,
    pub attached: bool,
}

pub fn monitors() -> Vec<Monitor> {
    let mut out = vec![];
    for i in 0.. {
        let mut a = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(None, i, &mut a, 0) }.as_bool() {
            break;
        }
        let name = PCWSTR(a.DeviceName.as_ptr());
        let mut m = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(name, 0, &mut m, EDD_GET_DEVICE_INTERFACE_NAME) }.as_bool() {
            continue;
        }
        let mode = current_mode(&from_wide(&a.DeviceName)).unwrap_or_default();
        out.push(Monitor {
            device: from_wide(&a.DeviceName),
            hardware: from_wide(&m.DeviceID),
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            hz: mode.dmDisplayFrequency,
            primary: a.StateFlags.contains(DISPLAY_DEVICE_PRIMARY_DEVICE),
            attached: a.StateFlags.contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP),
        });
    }
    out
}

pub fn current_mode(device: &str) -> Option<DEVMODEW> {
    let n = wide(device);
    let mut d = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsW(PCWSTR(n.as_ptr()), ENUM_CURRENT_SETTINGS, &mut d) }.as_bool().then_some(d)
}

pub struct Capture {
    pub gpu: Gpu,
    pub adapter: IDXGIAdapter1,
    dup: IDXGIOutputDuplication,
    /// Size of the captured texture, before rotation.
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    /// Clockwise quarter turns needed to make the picture upright.
    pub rotation: u32,
    pub rect: RECT,
    held: bool,
    first: bool,
    shape: Vec<u8>,
}

pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}

#[derive(Default)]
pub struct Update {
    pub frame: Option<(ID3D11Texture2D, u64)>,
    pub pointer: Option<Pointer>,
    pub shape: Option<Control>,
}

fn find(device: &str) -> Result<(IDXGIAdapter1, IDXGIOutput1, DXGI_OUTPUT_DESC)> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                let d = o.GetDesc()?;
                if from_wide(&d.DeviceName) == device {
                    return Ok((a, o.cast()?, d));
                }
            }
        }
    }
    Err(E_FAIL.into())
}

/// The GPU that drives the main monitor; virtual displays should use it too.
pub fn primary_adapter_luid() -> Option<windows::Win32::Foundation::LUID> {
    let p = monitors().into_iter().find(|m| m.primary)?;
    unsafe { Some(find(&p.device).ok()?.0.GetDesc1().ok()?.AdapterLuid) }
}

impl Capture {
    pub fn open(device: &str) -> Result<Self> {
        let (adapter, output, desc) = find(device)?;
        let gpu = Gpu::new(Some(&adapter.cast()?))?;
        unsafe {
            let dup = match output.cast::<IDXGIOutput5>() {
                Ok(o5) => o5.DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])?,
                Err(_) => output.DuplicateOutput(&gpu.device)?,
            };
            let d = dup.GetDesc();
            let r = d.ModeDesc.RefreshRate;
            let rotation = match d.Rotation {
                DXGI_MODE_ROTATION_ROTATE90 => 1,
                DXGI_MODE_ROTATION_ROTATE180 => 2,
                DXGI_MODE_ROTATION_ROTATE270 => 3,
                _ => 0,
            };
            // The texture is in the panel's own orientation, the desktop is not.
            let c = desc.DesktopCoordinates;
            let (w, h) = ((c.right - c.left) as u32, (c.bottom - c.top) as u32);
            let (width, height) = if rotation % 2 == 1 { (h, w) } else { (w, h) };
            Ok(Self {
                gpu,
                adapter,
                dup,
                width,
                height,
                hz: (r.Numerator as f32 / r.Denominator.max(1) as f32).round() as u32,
                rotation,
                rect: desc.DesktopCoordinates,
                held: false,
                first: true,
                shape: vec![],
            })
        }
    }

    pub fn release(&mut self) {
        if std::mem::take(&mut self.held) {
            unsafe { _ = self.dup.ReleaseFrame() };
        }
    }

    /// Waits for the next change. The returned texture is only valid until
    /// `release`. An error means the desktop changed and must be reopened.
    pub fn next(&mut self, timeout_ms: u32) -> Result<Update> {
        self.release();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        let mut up = Update::default();
        match unsafe { self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) } {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(up),
            Err(e) => return Err(e),
            Ok(()) => self.held = true,
        }
        if info.LastMouseUpdateTime != 0 {
            let p = info.PointerPosition;
            up.pointer = Some(Pointer { x: p.Position.x, y: p.Position.y, visible: p.Visible.as_bool() });
        }
        if info.PointerShapeBufferSize > 0 {
            up.shape = self.read_shape(info.PointerShapeBufferSize);
        }
        if info.LastPresentTime != 0 || self.first {
            self.first = false;
            let at = if info.LastPresentTime != 0 { qpc_to_us(info.LastPresentTime) } else { now_us() };
            up.frame = Some((res.ok_or(E_FAIL)?.cast()?, at));
        }
        Ok(up)
    }

    fn read_shape(&mut self, size: u32) -> Option<Control> {
        self.shape.resize(size as usize, 0);
        let (mut need, mut info) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
        unsafe {
            self.dup.GetFramePointerShape(size, self.shape.as_mut_ptr() as _, &mut need, &mut info).ok()?;
        }
        let mono = info.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let (w, h) = (info.Width as usize, info.Height as usize / if mono { 2 } else { 1 });
        let kind = match info.Type {
            1 => Shape::Mono,
            4 => Shape::Masked,
            _ => Shape::Color,
        };
        Some(Control::CursorShape {
            hot_x: info.HotSpot.x as u16,
            hot_y: info.HotSpot.y as u16,
            width: w as u16,
            height: h as u16,
            bgra: shape_to_bgra(kind, &self.shape, w, h, info.Pitch as usize)?,
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Mono,
    Color,
    Masked,
}

/// Converts any Windows cursor to straight-alpha BGRA. "Invert the screen"
/// pixels (the text I-beam) become black with a white outline.
fn shape_to_bgra(kind: Shape, src: &[u8], w: usize, h: usize, pitch: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; w * h * 4];
    let mut invert = vec![false; w * h];
    let rows = if kind == Shape::Mono { h * 2 } else { h };
    let row_bytes = if kind == Shape::Mono { w.div_ceil(8) } else { w * 4 };
    if w == 0 || h == 0 || w > 512 || h > 512 || pitch < row_bytes || src.len() < pitch * (rows - 1) + row_bytes {
        return None;
    }
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            match kind {
                Shape::Mono => {
                    let bit = |row: usize| src[row * pitch + x / 8] >> (7 - x % 8) & 1 == 1;
                    match (bit(y), bit(y + h)) {
                        (false, false) => out[o + 3] = 255,
                        (false, true) => out[o..o + 4].fill(255),
                        (true, true) => invert[y * w + x] = true,
                        _ => {}
                    }
                }
                Shape::Color => out[o..o + 4].copy_from_slice(&src[y * pitch + x * 4..][..4]),
                Shape::Masked => {
                    let p = &src[y * pitch + x * 4..][..4];
                    if p[3] == 0 {
                        out[o..o + 3].copy_from_slice(&p[..3]);
                        out[o + 3] = 255;
                    } else if p[..3] != [0, 0, 0] {
                        invert[y * w + x] = true;
                    }
                }
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            if !invert[y * w + x] {
                continue;
            }
            out[(y * w + x) * 4..][..4].copy_from_slice(&[0, 0, 0, 255]);
            for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    let n = ny as usize * w + nx as usize;
                    if !invert[n] && out[n * 4 + 3] == 0 {
                        out[n * 4..][..4].fill(255);
                    }
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mono_cursor() {
        // 8x1: AND row, then XOR row. Pixel 0 black, 1 white, 2 inverted, rest clear.
        let out = shape_to_bgra(Shape::Mono, &[0b0011_1111, 0b0110_0000], 8, 1, 1).unwrap();
        assert_eq!(&out[0..4], &[0, 0, 0, 255]);
        assert_eq!(&out[4..8], &[255; 4]);
        assert_eq!(&out[8..12], &[0, 0, 0, 255]);
        assert_eq!(&out[12..16], &[255; 4]); // outline of the inverted pixel
        assert_eq!(out[19], 0);
        assert!(shape_to_bgra(Shape::Color, &[0; 10], 8, 8, 32).is_none());
    }
}
