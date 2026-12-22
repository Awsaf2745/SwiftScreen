# SwiftScreen

Use another Windows PC as a second screen over your network, at that PC's own
refresh rate (60, 120, 144 Hz…) instead of 30 fps.

- **SwiftScreen Host** runs on the PC whose desktop you want to extend.
- **SwiftScreen Client** runs on the laptop or PC that becomes the extra screen.

Each has its own small installer, and needs no administrator rights.

## Set up

1. **Host PC, once:** install Parsec's free
   [Virtual Display Driver](https://support.parsec.app/hc/en-us/sections/32361161093780-Virtual-Display-Driver-VDD).
   It is what makes Windows believe a second monitor is plugged in. SwiftScreen
   adds the monitor when a client connects and removes it when the client leaves.
   You can skip this if you only want to mirror an existing monitor.
2. **Host PC:** install `SwiftScreen-Host-Setup`. If Windows Firewall asks, allow it on
   private networks.
3. **Other PC:** install `SwiftScreen-Client-Setup`, pick the host, and type the PIN the
   host shows. That is needed only once.
4. Arrange the new screen in Windows' display settings like any other monitor.

The screen runs in the client's own resolution and refresh rate. If the driver has no exact
match it uses an even multiple (240 Hz thinned to 120 stays perfectly smooth). If there is
no good match at all, the host shows a button that adds the mode, which needs admin rights
once per mode.

### After the first time

- Both apps start with Windows and wait in the notification area. Closing the window keeps
  them running; right-click the icon and choose Quit to stop them.
- When a paired host appears on the network and the client's screen is on, the client connects
  by itself. If you disconnect on purpose, it waits until the host has been away or you select it.
- While connected, the client's screen stays on. If you close the lid or put it to sleep, the
  second screen goes away and comes back on waking.
- Starting with Windows and connecting automatically can each be turned off in Settings.

### Keys on the client

| Keys | Action |
| --- | --- |
| F11 | Window or full screen |
| Ctrl+Alt+S | Show frame rate, delay and packet loss |
| Ctrl+Alt+Q, Alt+F4 | Disconnect |

Everything else you type or click goes to the host. You can turn that off in the
host's settings.

## Getting the smoothest picture

- Use a cable or 5 GHz / 6 GHz Wi-Fi. Balanced quality peaks around 24 Mbps for
  1080p60 and 40 Mbps for 1080p120, and typically uses far less.
- "Smoothest" may hold one frame to hide network jitter. "Lowest delay" always
  shows the newest frame.
- Frames are sent only when the picture changes, so a still screen costs nothing.

## How it works

```
Host                                              Client
virtual monitor                                   UDP -> reorder, request resends
  -> Desktop Duplication (GPU texture)              -> hardware H.264 decode
  -> GPU converts to NV12                           -> one frame per display refresh
  -> hardware H.264 (NVENC / AMF / Quick Sync)      -> cursor drawn on top
  -> encrypted UDP  ----------------------------->
```

Pictures never leave the GPU uncompressed. The cursor travels separately, so moving it
doesn't need a video frame. Lost packets are resent individually; a new keyframe is
only a last resort, and bitrate backs off when loss persists.

Pairing uses SPAKE2, so the PIN is never sent and can't be guessed offline. All traffic
after that is AES-256-GCM. Settings and pairing secrets live in `%APPDATA%\SwiftScreen`.

## Limits

- Windows 10/11 on both ends, and a GPU with a hardware H.264 encoder on the host.
- One client at a time. No audio.
- Colour is 4:2:0 video, so thin coloured text looks slightly softer than on a real cable.
- The host can't control admin windows for you unless it runs as admin itself.

## Build

```
cargo build --release      # small, optimized
cargo build --profile fast # quick rebuilds while developing
cargo test --workspace
```

Installers (needs [NSIS](https://nsis.sourceforge.io)); results go to `dist`:

```
powershell -ExecutionPolicy Bypass -File installer\build-installers.ps1
```

Add `-Thumbprint <certificate>` to sign the apps and installers with a code signing
certificate. Unsigned downloads get a SmartScreen warning.

For measuring: `cargo run --example motion -- 20 1960` draws a window that changes on every
refresh for 20 seconds, at desktop x position 1960 (the second screen). Both apps accept `--log <file>`; the client also takes `--connect <address>`,
`--pin`, `--window`, `--stats`, `--fast`, `--hz <n>` and `--drop <percent>` (simulated
packet loss). The host takes `--headless`, `--source main`, `--port` and `--bind`.
