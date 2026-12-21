//! Direct3D 11 device setup and GPU colour conversion.
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

// The device is created with multithread protection turned on.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

impl Gpu {
    pub fn new(adapter: Option<&IDXGIAdapter>) -> Result<Self> {
        let kind = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                adapter,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.unwrap();
            _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            // Ask for a turn ahead of a game's rendering; harmless if refused.
            _ = device.cast::<IDXGIDevice>()?.SetGPUThreadPriority(7);
            Ok(Self { device, context: context.unwrap() })
        }
    }

    pub fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&d, None, Some(&mut t))? };
        Ok(t.unwrap())
    }
}

/// Fixed-function scaling and RGB <-> NV12 conversion. Uses the GPU's video
/// block, so it costs almost nothing in shader time.
pub struct Converter {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Converter {
    /// `to_yuv`: screen to video; otherwise video to screen. `rotation` is clockwise quarter turns.
    pub fn new(gpu: &Gpu, input: (u32, u32), output: (u32, u32), hz: u32, to_yuv: bool, rotation: u32) -> Result<Self> {
        let rate = DXGI_RATIONAL { Numerator: hz.max(1), Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let device: ID3D11VideoDevice = gpu.device.cast()?;
            let context: ID3D11VideoContext1 = gpu.context.cast()?;
            let enumerator = device.CreateVideoProcessorEnumerator(&desc)?;
            let processor = device.CreateVideoProcessor(&enumerator, 0)?;
            let rgb = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
            let yuv = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
            let (i, o) = if to_yuv { (rgb, yuv) } else { (yuv, rgb) };
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, i);
            context.VideoProcessorSetOutputColorSpace1(&processor, o);
            context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Drivers may otherwise "enhance" the picture, which smears text.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            if rotation != 0 {
                context.VideoProcessorSetStreamRotation(&processor, 0, true, D3D11_VIDEO_PROCESSOR_ROTATION(rotation as i32));
            }
            Ok(Self { device, context, enumerator, processor })
        }
    }

    pub fn output_view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorOutputView> {
        let d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: Default::default(),
        };
        let mut v = None;
        unsafe { self.device.CreateVideoProcessorOutputView(texture, &self.enumerator, &d, Some(&mut v))? };
        Ok(v.unwrap())
    }

    pub fn convert(
        &self,
        texture: &ID3D11Texture2D,
        slice: u32,
        source: RECT,
        out: &ID3D11VideoProcessorOutputView,
        dest: RECT,
    ) -> Result<()> {
        let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice },
            },
        };
        unsafe {
            let mut view = None;
            self.device.CreateVideoProcessorInputView(texture, &self.enumerator, &d, Some(&mut view))?;
            self.context.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&source));
            self.context.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dest));
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(view),
                ..Default::default()
            };
            let r = self.context.VideoProcessorBlt(&self.processor, out, 0, std::slice::from_ref(&stream));
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            r
        }
    }
}

/// Largest centred rectangle with the source's shape.
pub fn letterbox(src: (u32, u32), dst: (u32, u32)) -> RECT {
    let (sw, sh, dw, dh) = (src.0.max(1) as u64, src.1.max(1) as u64, dst.0 as u64, dst.1 as u64);
    let (w, h) = if sw * dh > dw * sh { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    let (x, y) = ((dw - w) / 2, (dh - h) / 2);
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letterbox_keeps_shape() {
        assert_eq!(letterbox((1920, 1080), (1920, 1080)), RECT { left: 0, top: 0, right: 1920, bottom: 1080 });
        assert_eq!(letterbox((1920, 1080), (1920, 1200)), RECT { left: 0, top: 60, right: 1920, bottom: 1140 });
        assert_eq!(letterbox((1080, 1920), (1920, 1080)).top, 0);
    }
}
