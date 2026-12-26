# Marey

Marey turns a Windows UI animation into a sequence of exposures you can inspect for stutters, missed cues and the spring or easing curve behind the motion.

![Windows 11 native x64](https://img.shields.io/badge/Windows%2011-native_x64-2367A2)
![Rust + Direct2D 1.1](https://img.shields.io/badge/Rust-Direct2D_1.1-B9471B)
![Standalone executable, about 820 KB](https://img.shields.io/badge/standalone_.exe-~820_KB-454542)
[![MIT License](https://img.shields.io/badge/license-MIT-35705B)](LICENSE)
[![CI](https://github.com/tuanpham21/marey/actions/workflows/ci.yml/badge.svg)](https://github.com/tuanpham21/marey/actions/workflows/ci.yml)

![Marey Live Demo](docs/media/marey-demo.gif)

*The optical bench in motion, recorded directly from the Windows app.*

## Why Marey?

- **Did a frame go missing?** A skipped exposure and a repeated frame can feel like the same hitch. The cadence ruler marks timing gaps and stalls separately.
- **Will the recording catch it?** A confirmation flash visible for one tick at 120 Hz disappears in three of the four possible start phases at 30 fps. Compare all four side by side.
- **What made that card settle just right?** Track its position, estimate stiffness and damping, then flick the test puck to try the fit. A tray tool shouldn't need a 300 MB Electron install.

## Quick start

Download `marey-windows-x64.exe` from **Releases** and run it on Windows 11 x64. No installer is required. To check the download, compare `(Get-FileHash .\marey-windows-x64.exe -Algorithm SHA256).Hash` in PowerShell with `SHA256SUMS.txt`.

**Try the disappearing flash first.** Press `F4`, then `3`. Only one camera row catches the flash. Press `→` three times to add three ticks of **Simulated hold**. Now all four rows catch it. Press `←` to shorten the hold again. The original frames never change.

**Inspect your own animation.** Focus the target window, press `Ctrl+Alt+Shift+W` and trigger the motion during the burst. In lens `1`, click a distinctive edge to track it. Press `A` to return to automatic tracking.

### System tray controls

Closing the window or pressing `Esc` normally hides Marey in the tray. Launching it again brings back the same instance. To start there at sign-in, choose **View → Start with Windows (in Tray)**.

| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+Shift+M` | Show or hide Marey from any app |
| `Ctrl+Alt+Shift+W` | Capture the active foreground window from any app |
| `Ctrl+Q` | Quit completely, or choose **Exit Marey** from the tray menu |

### At the bench

| Control | Action |
| --- | --- |
| `W` / `R` | Pick a window / capture a centered screen region |
| `Ctrl+O` | Open a folder of PNG, BMP, JPEG or GIF frames. You can also drop the folder onto Marey. |
| `F1`–`F4` | Load Spring Card, Bezier Drawer, Janky Detent or 1-Tick Confirm Flash |
| `1` / `2` / `3` | Switch between Chronophotograph, Motion Heat and 30 fps Proof |
| `←` / `→` | Step through frames in lenses 1–2 or change the simulated hold in lens 3 |
| `[` / `]` | Move the start of the cue by one tick |
| `+` / `-` / `S` | Change exposure spacing or toggle time shear |
| `Space` | Flick the spring puck. Drag it mid-flight to interrupt the motion. |
| `F`, then `Ctrl+C` | Cycle through CSS, SwiftUI, Framer Motion and Rust, then copy the selected snippet |
| `Ctrl+S` | Save the current proof sheet as a PNG |
| `T` / `M` / `F11` | Toggle the theme, sound or full screen |

## Real screenshots

| Chronophotograph · light | Chronophotograph · dark |
| --- | --- |
| [![Overlaid positions of a spring card and its fitted curve](docs/screenshots/01-light-chronophoto.png)](docs/screenshots/01-light-chronophoto.png) | [![The same motion on the dark optical bench](docs/screenshots/02-dark-chronophoto.png)](docs/screenshots/02-dark-chronophoto.png) |
| **Motion Heat · gaps and stalls** | **Live capture · another app's window** |
| [![Three-frame heat trail and cadence marks](docs/screenshots/03-motion-heat-jank.png)](docs/screenshots/03-motion-heat-jank.png) | [![Motion captured from a running window](docs/screenshots/06-live-window-capture.png)](docs/screenshots/06-live-window-capture.png) |
| **30 fps · one phase sees the flash** | **30 fps · all four phases see it** |
| [![One-tick flash in one camera row](docs/screenshots/04-witness-30fps-1of4.png)](docs/screenshots/04-witness-30fps-1of4.png) | [![Simulated hold extends the cue across all four rows](docs/screenshots/05-witness-30fps-4of4.png)](docs/screenshots/05-witness-30fps-4of4.png) |

[Compact layout at 780 × 540](docs/screenshots/07-tiny-780x540.png)

## Build from source

Use Windows 11 x64, Git, Rust via rustup and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. The build script looks for the SDK's `rc.exe` to embed the icon. Set `RC_EXE` to its full path if the SDK is installed elsewhere.

```powershell
git clone https://github.com/tuanpham21/marey.git
cd marey
rustup toolchain install stable-x86_64-pc-windows-msvc --component clippy
rustup override set stable-x86_64-pc-windows-msvc
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
.\target\release\marey.exe --specimen 4 --lens 3
```

### Launch options

Quit an existing tray instance with `Ctrl+Q` before trying a different startup view.

| Flags | Purpose |
| --- | --- |
| `--tray` or `--background` | Start hidden in the system tray |
| `--enable-autostart` / `--disable-autostart` | Add or remove the current user's sign-in entry, then exit |
| `--specimen <1..4>` / `--lens <1..3>` | Select the initial specimen and lens |
| `--seq <folder>` / `--empty` | Load an image sequence or start with an empty plate |
| `--light` / `--dark` / `--size <WxH>` | Override the theme or window size, e.g. `--dark --size 1260x790` |
| `--silent` / `--reduce-motion` / `--full-motion` | Disable audio or override the system motion preference |
| `--no-vsync` | Present without waiting for vertical sync |
| `--capture-dir <folder>` / `--smoke-json <file>` | Run a separate diagnostic instance with a snapshot destination or a JSON report on exit. Add `--tray-close-hides` to retain close-to-tray behavior. |

## Strengths and known limits

- **Timing:** The ruler describes the frames Marey received. A gap can come from capture itself. Window capture waits on the target app's repaint speed; try `R` for visible desktop motion. Imported images are spaced at an assumed 120 Hz.
- **Curve fitting:** One clear transition works best. A round trip can score below zero on R² (goodness of fit), and a flash may have too little displacement to fit at all. A close match does not identify the original source code.
- **Recording proof:** The four rows are exact for evenly spaced 120 Hz frames sampled every fourth tick. Variable capture intervals, blending and encoder behavior can change a real recording.
- **Platform:** Marey uses Windows APIs directly. High-refresh desktop capture, scaling across mixed-DPI displays and audio levels still need checks on a wider range of hardware.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the measurement model and [LICENSE](LICENSE) for the MIT terms.

## Companion instrument

[Milne](https://github.com/tuanpham21/milne) is a native Windows 11 black-box seismograph for the moments before a stutter.<br>
It shares Marey's Braun and Swiss design influences and the same Win32 + Direct2D 1.1 construction.
