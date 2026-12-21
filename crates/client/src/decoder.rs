//! H.264 decoding on the GPU through the decoder built into Windows.
use swiftscreen_core::gfx::Gpu;
use swiftscreen_core::log;
use windows::core::{Interface, Result, GUID};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// A decoded picture. Holding it keeps its slot in the decoder's pool busy.
pub struct Picture {
    pub texture: ID3D11Texture2D,
    pub slice: u32,
    pub crop: RECT,
    pub captured_us: u64,
    _sample: IMFSample,
}
unsafe impl Send for Picture {}

pub struct Decoder {
    mft: IMFTransform,
    crop: RECT,
    _manager: IMFDXGIDeviceManager,
}

impl Decoder {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let attrs = mft.GetAttributes()?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(E_FAIL.into());
            }
            _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            _ = attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&gpu.device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            // Room for the pictures waiting to be shown on top of the decoder's own.
            if let Ok(a) = mft.GetOutputStreamAttributes(0) {
                _ = a.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, 6);
            }
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &t, 0)?;
            let mut me = Self { mft, crop: RECT::default(), _manager: manager };
            me.pick_output()?;
            me.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            me.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(me)
        }
    }

    /// Chooses NV12 and learns the visible size (1080p is coded as 1088 lines).
    fn pick_output(&mut self) -> Result<()> {
        unsafe {
            for i in 0.. {
                let t = self.mft.GetOutputAvailableType(0, i)?;
                let sub: GUID = t.GetGUID(&MF_MT_SUBTYPE)?;
                if sub != MFVideoFormat_NV12 {
                    continue;
                }
                self.mft.SetOutputType(0, &t, 0)?;
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                self.crop = RECT { left: 0, top: 0, right: (size >> 32) as i32, bottom: size as u32 as i32 };
                let mut area = MFVideoArea::default();
                let raw = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, size_of::<MFVideoArea>());
                if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, raw, None).is_ok() && area.Area.cx > 0 {
                    let (x, y) = (area.OffsetX.value as i32, area.OffsetY.value as i32);
                    self.crop = RECT { left: x, top: y, right: x + area.Area.cx, bottom: y + area.Area.cy };
                }
                return Ok(());
            }
        }
        Err(E_FAIL.into())
    }

    /// Feeds one frame; `show` receives every picture that is ready.
    pub fn decode(&mut self, data: &[u8], captured_us: u64, mut show: impl FnMut(Picture)) -> Result<()> {
        unsafe {
            let b = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            b.Unlock()?;
            b.SetCurrentLength(data.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(captured_us as i64 * 10)?;
            if let Err(e) = self.mft.ProcessInput(0, &s, 0) {
                if e.code() != MF_E_NOTACCEPTING {
                    return Err(e);
                }
                self.drain(&mut show)?;
                self.mft.ProcessInput(0, &s, 0)?;
            }
        }
        self.drain(&mut show)
    }

    fn drain(&mut self, show: &mut impl FnMut(Picture)) -> Result<()> {
        loop {
            let mut buf = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            let r = unsafe { self.mft.ProcessOutput(0, &mut buf, &mut status) };
            let sample = unsafe {
                drop(std::mem::ManuallyDrop::take(&mut buf[0].pEvents));
                std::mem::ManuallyDrop::take(&mut buf[0].pSample)
            };
            match r {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.pick_output()?;
                    log!("decoder output is now {:?}", self.crop);
                    continue;
                }
                r => r?,
            }
            let Some(sample) = sample else { continue };
            unsafe {
                let d: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                let mut tex: Option<ID3D11Texture2D> = None;
                d.GetResource(&ID3D11Texture2D::IID, &mut tex as *mut _ as *mut _)?;
                show(Picture {
                    texture: tex.ok_or(E_FAIL)?,
                    slice: d.GetSubresourceIndex()?,
                    crop: self.crop,
                    captured_us: sample.GetSampleTime()? as u64 / 10,
                    _sample: sample,
                });
            }
        }
    }
}
