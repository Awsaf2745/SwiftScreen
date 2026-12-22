//! Small window that changes on every display refresh: a load for measuring
//! streaming frame rate. `cargo run --example motion -- [seconds] [x]`
use swiftscreen_core::{gfx::Gpu, util::now_us};
use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn main() -> Result<()> {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    // Optional second argument: desktop x position, to land on another monitor.
    let x0: i32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(40);
    unsafe {
        // Top-most and never focused, so it doesn't disturb whoever is at the PC.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("SwiftScreen motion test"),
            WS_POPUP | WS_VISIBLE,
            x0, 40, 480, 270, None, None, None, None,
        )?;
        let gpu = Gpu::new(None)?;
        let f: IDXGIFactory2 = gpu.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        let d = DXGI_SWAP_CHAIN_DESC1 {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let swap = f.CreateSwapChainForHwnd(&gpu.device, hwnd, &d, None, None)?;
        let ctx: ID3D11DeviceContext1 = gpu.context.cast()?;
        let start = now_us();
        let mut n = 0i32;
        while now_us() - start < secs * 1_000_000 {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            let mut v = None;
            gpu.device.CreateRenderTargetView(&back, None, Some(&mut v))?;
            let v = v.unwrap();
            ctx.ClearRenderTargetView(&v, &[0.08, 0.09, 0.11, 1.0]);
            let x = n * 6 % 480;
            ctx.ClearView(&v, &[0.3, 0.76, 0.63, 1.0], Some(&[RECT { left: x, top: 0, right: x + 40, bottom: 270 }]));
            swap.Present(1, DXGI_PRESENT(0)).ok()?;
            n += 1;
        }
        println!("{:.1} fps drawn", n as f64 * 1e6 / (now_us() - start) as f64);
    }
    Ok(())
}
