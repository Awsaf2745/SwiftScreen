# SwiftScreen

Use another PC as a second screen over your network, at that PC's own refresh rate
(60, 120, 144 Hz…) instead of 30 fps. Host and client each run on Windows, macOS and Linux,
in any combination.

- **SwiftScreen Host** runs on the PC whose desktop you want to extend.
- **SwiftScreen Client** runs on the laptop or PC that becomes the extra screen.

Each has its own small installer that brings along everything it needs. Use the same version
on both sides.

## Download

Get the installers from the [latest release](https://github.com/Awsaf2745/SwiftScreen/releases/latest):

| | PC whose desktop you extend | PC that becomes the screen |
|---|---|---|
| **Windows** 10, 11 | `SwiftScreen-Host-Setup-….exe` | `SwiftScreen-Client-Setup-….exe` |
| **macOS** 12.3 and newer | `SwiftScreen-Host-….pkg` | `SwiftScreen-Client-….pkg` |
| **Ubuntu, Mint, Debian** | `swiftscreen-host_…_amd64.deb` | `swiftscreen-client_…_amd64.deb` |

The installers aren't signed with a paid certificate, so browsers, Windows and macOS warn about
them. GitHub builds them from the code you see here, and `SHA256SUMS.txt` in each release lets
you check your download. If Windows says it protected your PC, choose *More info*, *Run anyway*;
for a Mac see below.

SwiftScreen is young. The Linux and Mac versions have been tested on virtual machines, but hardly
on real ones, so [reports](https://github.com/Awsaf2745/SwiftScreen/issues) are welcome, best with
the log (see [If something doesn't work](#if-something-doesnt-work)).

## Set up on Windows

1. **PC whose desktop you extend:** run `SwiftScreen-Host-Setup`. If the driver for the extra
   screen is missing, the installer gets it and Windows asks for your permission to install it.
   If Windows Firewall asks, allow the app on private networks.
2. **PC that becomes the screen:** run `SwiftScreen-Client-Setup`, pick the host, and type the
   PIN the host shows. That is needed only once.
3. Arrange the new screen in Windows' display settings like any other monitor.

The driver is Parsec's free
[Virtual Display Driver](https://support.parsec.app/hc/en-us/sections/32361161093780-Virtual-Display-Driver-VDD).
It makes Windows believe that a second monitor is plugged in. SwiftScreen adds the monitor when
a client connects and removes it when the client leaves. The installer downloads it from Parsec
and checks that it is the file we know. Without it you can still share a monitor that exists. If
you said no, the host's window has a button to install it later. It stays when you uninstall
SwiftScreen, as other programs may use it, and has its own entry in Windows' list of apps.

The screen runs in the client's own resolution and refresh rate. If the driver has no exact
match it uses an even multiple (240 Hz thinned to 120 stays perfectly smooth). If there is
no good match at all, the host shows a button that adds the mode, which needs admin rights
once per mode.

## Set up on a Mac

For macOS 12.3 and newer, on Apple and Intel processors. macOS brings everything that is needed,
so there is no driver to install.

1. Open `SwiftScreen-Host` or `SwiftScreen-Client` (`.pkg`). These files aren't registered with
   Apple, so macOS refuses at first. Open System Settings, Privacy & Security, scroll down, and
   choose **Open Anyway**.
2. If macOS asks whether the app may find devices on your local network, choose **Allow**.
3. **On a Mac host:** the app's window has a button for each permission it needs. *Screen
   Recording* lets it show the screen; macOS then wants to quit and reopen the app. *Accessibility*
   lets the other PC's mouse and keyboard work here.
4. Arrange the new screen in System Settings, Displays.

The apps live in the menu bar. After an update, macOS wants the permissions of a host again,
because it can't tell that both versions come from the same maker. Newer versions of macOS also
ask about once a month whether the host may go on recording the screen.

macOS has no official way to add a display. The host uses one that is built in but not
documented, so a future macOS may break it. Mirroring the main screen would go on working.
While a client is connected, a second `swiftscreen-host` process holds the new display, so that
it goes away whatever happens to the first.

To remove an app, turn off *Start when I log in* in its settings, quit it, and move it from
Applications to the Trash.

## Set up on Linux

For Ubuntu 22.04, Linux Mint 21, Debian 12 and anything newer, on desktops that run on X11
(Cinnamon, XFCE, MATE…). In a terminal, in the folder with the files:

```
sudo apt install ./swiftscreen-host_*_amd64.deb     # on the PC whose desktop you extend
sudo apt install ./swiftscreen-client_*_amd64.deb   # on the PC that becomes the screen
```

Then open it from the menu. If you use the `ufw` firewall:

- on the host, run `sudo ufw allow "SwiftScreen Host"`;
- on the client, hosts may not show up in the list. Type the host's address instead.

**The second screen on a Linux host.** Desktops accept a monitor only on a port that something
is plugged into. So the host marks an unused HDMI, DisplayPort, DVI or VGA port as connected
while a client is there. A helper that does only this runs as root through polkit, without a
password, for whoever sits at the PC. It undoes the change even if the host is killed. If no
port can be used, the host makes the desktop itself larger, except on Cinnamon and GNOME, which
don't allow that. If neither works (NVIDIA's own driver ignores marked ports), use an HDMI dummy
plug and share that monitor. `--second-screen port` or `area` allows only one of the two ways.

**Wayland.** The host needs an X11 session, which you can pick at the login screen. The
client also works on Wayland, through XWayland.

## After the first time

- Both apps start when you sign in and wait in the notification area. Closing the window keeps
  them running; right-click the icon and choose Quit to stop them.
  On a Linux desktop without such an area, open the app again to get its window back.
- When a paired host appears on the network and the client's screen is on, the client connects
  by itself. If you disconnect on purpose, it waits until the host has been away or you select it.
- While connected, the client's screen stays on. If you close the lid or put it to sleep, the
  second screen goes away and comes back on waking.
- Starting at sign-in and connecting automatically can each be turned off in Settings.

## Keys on the client

| Keys | Action |
| --- | --- |
| F11 | Window or full screen |
| Ctrl+Alt+S | Show frame rate, delay and packet loss |
| Ctrl+Alt+Q, Alt+F4 | Disconnect |

On a Mac: Control+Option+F, Control+Option+S and Control+Option+Q.

If the client has several screens, the picture fills the one that the app's window is on. To move
it, press F11, drag the window over, and press F11 again.

Everything else you type or click goes to the host. You can turn that off in the
host's settings. Keys keep their place on the keyboard, so Command on a Mac is the Windows key
on a PC, and the other way round.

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

On Linux, the host copies the changed part of the screen through the X server and encodes with
NVENC, VA-API (Intel, AMD) or, without either, the CPU. The client decodes with the same choices
and draws with OpenGL. It checks that each way really shows a picture and moves on to the next
one otherwise.

On a Mac, the host records with ScreenCaptureKit and encodes with VideoToolbox. The client decodes
with VideoToolbox and draws with Metal.

On Windows and the Mac, pictures never leave the GPU uncompressed. The cursor travels separately,
so moving it doesn't need a video frame. Lost packets are resent individually; a new keyframe is
only a last resort, and bitrate backs off when loss persists.

Pairing uses SPAKE2, so the PIN is never sent and can't be guessed offline. All traffic
after that is AES-256-GCM. Settings and pairing secrets live in `%APPDATA%\SwiftScreen`,
`~/Library/Application Support/SwiftScreen` or `~/.config/SwiftScreen`.

## If something doesn't work

Both apps write down what they do. *Open the log* in their settings shows it; the files are
`host.log` and `client.log` in the folders above. The client's log says how it decodes and draws,
and which ways it gave up on.

- **Connected, but no picture on Linux:** in a terminal, run `swiftscreen-client --quit` and then
  `swiftscreen-client --cpu`. From then on the client leaves the graphics card alone, also after
  the next sign-in. If that helps, the card's driver is at fault. `--gpu` goes back.
- **The host isn't in the list:** both have to be in the same network. Guest networks often keep
  devices apart. You can also type the host's address.
- **Nothing happens on a Mac after an update:** look at the host's window; a permission is probably
  missing.

## Limits

- Windows 10/11, macOS 12.3 or a Linux desktop as above. A Windows host needs a GPU with a hardware
  H.264 encoder; elsewhere that is only recommended.
- A Mac host's extra screen has at most 4096×2304 pixels. Larger clients enlarge it.
- One client at a time. No audio.
- Colour is 4:2:0 video, so thin coloured text looks slightly softer than on a real cable.
- A Windows host can't control admin windows for you unless it runs as admin itself.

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

The `.deb` files are built and tested on GitHub (`.github/workflows/linux.yml`). By hand, on
Ubuntu 22.04 with the packages listed there:

```
sh installer/linux/build-ffmpeg.sh ~/swiftscreen-ffmpeg
PKG_CONFIG_PATH=~/swiftscreen-ffmpeg/lib/pkgconfig cargo build --release --workspace --bins
sh installer/linux/build-deb.sh ~/swiftscreen-ffmpeg
```

The `.pkg` files for the Mac come from GitHub too (`.github/workflows/mac.yml`). By hand, on a Mac
with Xcode's command line tools:

```
cargo build --release --target aarch64-apple-darwin --target x86_64-apple-darwin
bash installer/mac/build-pkg.sh
```

With certificates from Apple's developer program in the keychain, set `SIGN_APP` and `SIGN_PKG` to
their names. After having the result notarized, macOS opens it without the detour through its settings.

For measuring: `cargo run --example motion -- 20 1960` draws a window that changes on every
refresh for 20 seconds, at desktop x position 1960 (the second screen). Both apps accept
`--log <file>`; the client also takes `--connect <address>`, `--pin`, `--window`, `--stats`,
`--fast`, `--hz <n>` and `--drop <percent>` (simulated packet loss). The host takes `--headless`,
`--source main`, `--port` and `--bind`.
On Linux, `--encoder nvenc|vaapi|cpu` and the client's `--cpu` get around a faulty graphics driver.
On a Mac, the host takes `--encoder steady|usual|cpu`.

## License

[MIT](LICENSE). The apps contain open-source software by others, listed with its licenses in
[THIRD-PARTY.txt](THIRD-PARTY.txt); `installer/licenses.sh` updates that list. Parsec's display
driver isn't part of SwiftScreen. The installer gets it from Parsec, under Parsec's own terms.
