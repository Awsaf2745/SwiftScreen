//! H.264 through whichever hardware encoder the GPU vendor registers with
//! Media Foundation (NVENC, AMF or Quick Sync), so there is nothing to bundle.
#![allow(non_upper_case_globals)]
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use swiftscreen_core::gfx::Gpu;
use swiftscreen_core::log;
use swiftscreen_core::util::boost_thread;
use windows::core::{Interface, Result, GUID};
use windows::Win32::Foundation::{E_FAIL, LUID};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

/// Called on the encoder's thread with (bitstream, is_keyframe, capture time).
pub type Sink = Box<dyn FnMut(Vec<u8>, bool, u64) + Send>;

#[derive(Default)]
struct State {
    wanted: u32,
    in_flight: u32,
    dead: bool,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

pub struct Encoder {
    mft: IMFTransform,
    codec: ICodecAPI,
    shared: Shared,
    frame_time: i64,
    thread: Option<std::thread::JoinHandle<()>>,
    _manager: IMFDXGIDeviceManager,
}

struct Events(IMFTransform, IMFMediaEventGenerator);
unsafe impl Send for Events {}

fn candidates(luid: LUID) -> Result<Vec<IMFActivate>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        let bytes = std::slice::from_raw_parts(&luid as *const _ as *const u8, size_of::<LUID>());
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, bytes)?;
        let mut list = std::ptr::null_mut();
        let mut n = 0;
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &attrs, &mut list, &mut n)?;
        let v = (0..n as usize).filter_map(|i| (*list.add(i)).take()).collect();
        CoTaskMemFree(Some(list as _));
        Ok(v)
    }
}

fn pack(hi: u32, lo: u32) -> u64 {
    (hi as u64) << 32 | lo as u64
}

impl Encoder {
    pub fn new(gpu: &Gpu, luid: LUID, size: (u32, u32), hz: u32, bitrate: u32, sink: Sink) -> Result<Self> {
        let mut last = windows::core::Error::from(E_FAIL);
        let mut sink = Some(sink);
        for a in candidates(luid)? {
            match Self::start(&a, gpu, size, hz, bitrate) {
                Ok((mft, codec, manager)) => {
                    let shared: Shared = Default::default();
                    let ev = Events(mft.clone(), mft.cast()?);
                    let (s, mut sink) = (shared.clone(), sink.take().unwrap());
                    let thread = std::thread::Builder::new()
                        .name("encoder".into())
                        .spawn(move || {
                            boost_thread();
                            let ev = ev;
                            let r = pump(&ev, &s, &mut sink);
                            log!("encoder stopped: {r:?}");
                            s.0.lock().unwrap().dead = true;
                            s.1.notify_all();
                        })
                        .expect("spawn");
                    unsafe {
                        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                    }
                    let frame_time = 10_000_000 / hz.max(1) as i64;
                    return Ok(Self { mft, codec, shared, frame_time, thread: Some(thread), _manager: manager });
                }
                Err(e) => {
                    log!("encoder candidate failed: {e}");
                    last = e;
                }
            }
        }
        Err(last)
    }

    fn start(
        a: &IMFActivate,
        gpu: &Gpu,
        (w, h): (u32, u32),
        hz: u32,
        bitrate: u32,
    ) -> Result<(IMFTransform, ICodecAPI, IMFDXGIDeviceManager)> {
        unsafe {
            let mft: IMFTransform = a.ActivateObject()?;
            let attrs = mft.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&gpu.device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            let codec: ICodecAPI = mft.cast()?;
            let set = |name: &str, id: &GUID, v: VARIANT| {
                if let Err(e) = codec.SetValue(id, &v) {
                    log!("encoder ignores {name}: {e}");
                }
            };
            set("rate control", &CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into());
            set("bitrate", &CODECAPI_AVEncCommonMeanBitRate, bitrate.into());
            // A few frames of slack: sharp bursts without queueing delay.
            set("buffer", &CODECAPI_AVEncCommonBufferSize, (bitrate / hz.max(1) * 4).into());
            set("low latency", &CODECAPI_AVLowLatencyMode, true.into());
            set("b-frames", &CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            // Keyframes only on request; periodic ones cause visible hitches.
            set("gop", &CODECAPI_AVEncMPVGOPSize, 100_000u32.into());

            let common = |sub: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pack(hz, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let out = common(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;
            mft.SetInputType(0, &common(&MFVideoFormat_NV12)?, 0)?;
            Ok((mft, codec, manager))
        }
    }

    /// Waits until a frame can be taken without queueing. Err: encoder died.
    pub fn ready(&self, timeout: Duration) -> Result<bool> {
        let (m, c) = &*self.shared;
        let (s, _) = c.wait_timeout_while(m.lock().unwrap(), timeout, |s| !s.dead && (s.wanted == 0 || s.in_flight >= 2)).unwrap();
        if s.dead {
            return Err(E_FAIL.into());
        }
        Ok(s.wanted > 0 && s.in_flight < 2)
    }

    /// Call only after `ready` returned true.
    pub fn encode(&self, nv12: &ID3D11Texture2D, captured_us: u64, key: bool) -> Result<()> {
        unsafe {
            if key {
                self.codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into())?;
            }
            let b = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)?;
            b.SetCurrentLength(b.GetMaxLength()?)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(captured_us as i64 * 10)?;
            s.SetSampleDuration(self.frame_time)?;
            {
                let mut st = self.shared.0.lock().unwrap();
                st.wanted = st.wanted.saturating_sub(1);
                st.in_flight += 1;
            }
            self.mft.ProcessInput(0, &s, 0)
        }
    }

    pub fn set_bitrate(&self, bps: u32) {
        if let Err(e) = unsafe { self.codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bps.into()) } {
            log!("bitrate change refused: {e}");
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                _ = s.Shutdown(); // unblocks GetEvent
            }
        }
        if let Some(t) = self.thread.take() {
            _ = t.join();
        }
    }
}

fn pump(ev: &Events, shared: &Shared, sink: &mut Sink) -> Result<()> {
    let mut header: Vec<u8> = vec![];
    loop {
        let e = unsafe { ev.1.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))? };
        match MF_EVENT_TYPE(unsafe { e.GetType()? } as i32) {
            METransformNeedInput => {
                shared.0.lock().unwrap().wanted += 1;
                shared.1.notify_all();
            }
            METransformHaveOutput => {
                let out = output(&ev.0, &mut header)?;
                {
                    let mut s = shared.0.lock().unwrap();
                    s.in_flight = s.in_flight.saturating_sub(1);
                }
                shared.1.notify_all();
                if let Some((data, key, t)) = out {
                    sink(data, key, t);
                }
            }
            MEError => return unsafe { e.GetStatus()? }.ok(),
            _ => {}
        }
    }
}

fn output(mft: &IMFTransform, header: &mut Vec<u8>) -> Result<Option<(Vec<u8>, bool, u64)>> {
    unsafe {
        let info = mft.GetOutputStreamInfo(0)?;
        let mut buf = [MFT_OUTPUT_DATA_BUFFER::default()];
        if info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 == 0 {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
            buf[0].pSample = std::mem::ManuallyDrop::new(Some(s));
        }
        let mut status = 0;
        let r = mft.ProcessOutput(0, &mut buf, &mut status);
        let sample = std::mem::ManuallyDrop::take(&mut buf[0].pSample);
        drop(std::mem::ManuallyDrop::take(&mut buf[0].pEvents));
        match r {
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                mft.SetOutputType(0, &mft.GetOutputAvailableType(0, 0)?, 0)?;
                return Ok(None);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            r => r?,
        }
        let Some(sample) = sample else { return Ok(None) };
        let b = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut n))?;
        let mut data = std::slice::from_raw_parts(p, n as usize).to_vec();
        b.Unlock()?;
        let types: Vec<u8> = nal_types(&data);
        let key = types.contains(&5);
        if key && !types.contains(&7) {
            // Decoders can only start at a keyframe that carries its headers.
            if header.is_empty() {
                let t = mft.GetOutputCurrentType(0)?;
                if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    header.resize(n as usize, 0);
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, header, None)?;
                }
            }
            data = [header.as_slice(), &data].concat();
        }
        Ok(Some((data, key, sample.GetSampleTime()? as u64 / 10)))
    }
}

/// NAL unit types in an Annex B stream.
fn nal_types(d: &[u8]) -> Vec<u8> {
    let mut v = vec![];
    let mut i = 0;
    while i + 3 < d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            let t = d[i + 3] & 31;
            v.push(t);
            if t == 1 || t == 5 {
                break; // picture data follows; no need to scan it
            }
            i += 3;
        }
        i += 1;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;
    use swiftscreen_core::util::now_us;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
    use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    /// Writes tests/windows-nvenc.bin, which the Linux client's test plays.
    /// Needs a hardware encoder: `cargo test -p swiftscreen-host sample_for -- --ignored`
    #[test]
    #[ignore]
    fn sample_for_other_systems() {
        unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap();
        }
        let gpu = Gpu::new(None).unwrap();
        let luid = crate::os::capture::primary_adapter_luid().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Box::new(move |d: Vec<u8>, key: bool, _: u64| tx.send((d, key)).unwrap());
        let enc = Encoder::new(&gpu, luid, sample::SIZE, 60, 6_000_000, sink).unwrap();
        let mut file = vec![];
        for i in 0..sample::FRAMES {
            while !enc.ready(Duration::from_millis(100)).unwrap() {}
            let t = gpu.texture(sample::SIZE.0, sample::SIZE.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET).unwrap();
            let p = sample::picture(i);
            unsafe { gpu.context.UpdateSubresource(&t, 0, None, p.as_ptr() as _, sample::SIZE.0, 0) };
            enc.encode(&t, now_us(), i == 0).unwrap();
            let (d, key) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(key, i == 0);
            sample::add(&mut file, &d);
        }
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/windows-nvenc.bin"), file).unwrap();
    }

    #[test]
    fn finds_nals() {
        assert_eq!(super::nal_types(&[0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x68, 0, 0, 1, 0x65, 1, 0, 0, 1, 0x61]), [7, 8, 5]);
        assert_eq!(super::nal_types(&[0, 0, 1]), [0u8; 0]);
    }
}
