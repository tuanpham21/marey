//! Blocking capture/import operations: dispatch from the shell's capture worker. No screen
//! access is used as a fallback for a window lock. Titles are returned to the picker only.
use crate::model::{CapturedFrame, WindowTarget};
use std::{
    cmp::Ordering,
    ffi::{OsStr, OsString},
    fs,
    io::{BufWriter, Write},
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering as AO},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, Error, Interface, BOOL, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dwm::*,
            Dxgi::{Common::*, *},
            Gdi::*,
            Imaging::*,
        },
        System::{Com::*, DataExchange::*, Memory::*, Performance::*, Registry::*},
        UI::{
            Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::*,
        },
    },
};
type R<T> = std::result::Result<T, String>;
const NO_OUTPUT:&str="No active physical display output in this session — use Window Lock [W], Built-in Specimens [1-4], or PNG Folder [Ctrl+O].";
const MAX_BURST: usize = 256 * 1024 * 1024;
const TICK: Duration = Duration::from_nanos(8_333_333);
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
fn bytes(w: u32, h: u32, channels: usize) -> R<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(channels))
        .filter(|&n| n > 0 && n <= MAX_BURST)
        .ok_or_else(|| "Image dimensions exceed the capture memory budget.".into())
}
fn fit(w: u32, h: u32, mw: u32, mh: u32) -> R<(u32, u32)> {
    if w == 0 || h == 0 || mw == 0 || mh == 0 {
        return Err("Invalid image dimensions.".into());
    }
    let scale = (mw as f64 / w as f64).min(mh as f64 / h as f64).min(1.);
    Ok((
        ((w as f64 * scale).round() as u32).clamp(1, mw),
        ((h as f64 * scale).round() as u32).clamp(1, mh),
    ))
}
fn deadline(ms: u64) -> Instant {
    Instant::now() + Duration::from_millis(ms.min(60_000))
}
fn remaining(end: Instant) -> Duration {
    end.saturating_duration_since(Instant::now())
}
fn pace(t: Instant, end: Instant) {
    let wait = (t + TICK)
        .min(end)
        .saturating_duration_since(Instant::now());
    if !wait.is_zero() {
        thread::sleep(wait)
    }
}
struct Clock {
    freq: i64,
    base: Option<i64>,
}
impl Clock {
    fn new() -> R<Self> {
        let mut freq = 0;
        unsafe { QueryPerformanceFrequency(&mut freq) }
            .map_err(|_| "Performance clock unavailable.")?;
        Ok(Self { freq, base: None })
    }
    fn stamp(&mut self) -> R<f64> {
        let mut t = 0;
        unsafe { QueryPerformanceCounter(&mut t) }.map_err(|_| "Performance clock unavailable.")?;
        Ok((t - *self.base.get_or_insert(t)) as f64 * 1000. / self.freq as f64)
    }
}
fn black(p: &[u8]) -> bool {
    p.as_chunks::<4>().0.iter().all(|v| v[0] | v[1] | v[2] == 0)
}
fn ready(v: Vec<CapturedFrame>) -> R<Vec<CapturedFrame>> {
    if v.is_empty() || v.iter().all(|f| black(&f.bgra)) {
        Err(
            "No visible pixels captured. The window may be protected, blank, or unavailable."
                .into(),
        )
    } else {
        Ok(v)
    }
}
fn budget_count(n: usize, w: u32, h: u32) -> R<usize> {
    let cap = MAX_BURST / bytes(w, h, 4)?;
    if cap < 4 {
        return Err("Capture area is too large; choose a smaller region.".into());
    }
    Ok(n.clamp(4, 180).min(cap))
}
unsafe fn dimensions(h: HWND) -> R<(u32, u32)> {
    if !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() {
        return Err("Window closed or minimized. Select a visible window again.".into());
    }
    let mut r = RECT::default();
    GetWindowRect(h, &mut r).map_err(|_| "Cannot read the window bounds.")?;
    let w = r.right.saturating_sub(r.left);
    let h = r.bottom.saturating_sub(r.top);
    if w < 1 || h < 1 {
        return Err("Empty window bounds.".into());
    }
    Ok((w as u32, h as u32))
}
struct Picker {
    exclude: u32,
    items: Vec<WindowTarget>,
}
unsafe extern "system" fn enumerate(h: HWND, l: LPARAM) -> BOOL {
    let p = &mut *(l.0 as *mut Picker);
    let mut pid = 0;
    GetWindowThreadProcessId(h, Some(&mut pid));
    if pid == 0 || pid == p.exclude || !IsWindowVisible(h).as_bool() {
        return true.into();
    }
    let mut cloak = 0u32;
    if DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloak as *mut u32).cast(), 4).is_err()
        || cloak != 0
    {
        return true.into();
    }
    if let Ok((w, hgt)) = dimensions(h) {
        if w >= 120 && hgt >= 80 {
            let mut buf = [0u16; 512];
            let len = GetWindowTextW(h, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if !title.trim().is_empty() {
                    let area = w as i64 * hgt as i64;
                    let at = p
                        .items
                        .partition_point(|v| i64::from(v.width) * i64::from(v.height) >= area);
                    if at < 32 {
                        p.items.insert(
                            at,
                            WindowTarget {
                                hwnd: h.0 as isize,
                                pid,
                                title,
                                width: w as i32,
                                height: hgt as i32,
                            },
                        );
                        p.items.truncate(32);
                    }
                }
            }
        }
    }
    true.into()
}
pub fn enumerate_capturable_windows(exclude_pid: u32) -> Vec<WindowTarget> {
    let mut p = Picker {
        exclude: exclude_pid,
        items: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enumerate), LPARAM(&mut p as *mut Picker as isize));
    }
    p.items
}

// user32 exposes PrintWindow; windows-rs projects it under Storage::Xps, not in the frozen features.
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> BOOL;
}
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    mem: *mut u8,
    len: usize,
}
impl Dib {
    unsafe fn new(w: u32, h: u32) -> R<Self> {
        let len = bytes(w, h, 4)?;
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return Err("Cannot allocate capture DC.".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(_) => {
                let _ = DeleteDC(dc);
                return Err("Cannot allocate capture bitmap.".into());
            }
        };
        let old = SelectObject(dc, bmp.into());
        if bits.is_null() || old.is_invalid() {
            let _ = DeleteDC(dc);
            let _ = DeleteObject(bmp.into());
            return Err("Cannot select capture bitmap.".into());
        }
        Ok(Self {
            dc,
            bmp,
            old,
            mem: bits.cast(),
            len,
        })
    }
    unsafe fn pixels(&self) -> R<Vec<u8>> {
        GdiFlush().ok().map_err(|_| "GDI capture failed.")?;
        let mut v = std::slice::from_raw_parts(self.mem, self.len).to_vec();
        for a in v.iter_mut().skip(3).step_by(4) {
            *a = 255
        }
        Ok(v)
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
static PRINT_BUSY: AtomicBool = AtomicBool::new(false);
/// Synchronous worker API. A wedged foreign WM_PRINT cannot be cancelled safely. Isolate it
/// with its DCs; return at the deadline and admit no further print worker until it unwinds.
pub fn capture_window_burst(
    hwnd: isize,
    max_frames: usize,
    max_duration_ms: u64,
    max_w: u32,
    max_h: u32,
) -> R<Vec<CapturedFrame>> {
    let end = deadline(max_duration_ms);
    let h = HWND(hwnd as _);
    let (w, hgt) = unsafe { dimensions(h) }?;
    let (tw, th) = fit(w, hgt, max_w, max_h)?;
    if tw < 64 || th < 64 {
        return Err("Window cannot fit the requested bounds at 64 × 64 or larger.".into());
    }
    let count = budget_count(max_frames, tw, th)?;
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if tid == 0 {
        return Err("Window closed.".into());
    }
    if PRINT_BUSY.swap(true, AO::AcqRel) {
        return Err("A window is still responding to the previous capture.".into());
    }
    // Send each completed frame independently. A slow final paint must not discard an
    // otherwise valid burst. Producer memory stays bounded by budget_count.
    let (tx, rx) = mpsc::channel::<R<CapturedFrame>>();
    let spawned = thread::Builder::new()
        .name("marey-window-print".into())
        .spawn(move || {
            struct Free;
            impl Drop for Free {
                fn drop(&mut self) {
                    PRINT_BUSY.store(false, AO::Release)
                }
            }
            let _busy = Free;
            let result = (|| unsafe {
                let h = HWND(hwnd as _);
                let src = Dib::new(w, hgt)?;
                let dst = if (w, hgt) != (tw, th) {
                    let d = Dib::new(tw, th)?;
                    SetStretchBltMode(d.dc, HALFTONE);
                    let _ = SetBrushOrgEx(d.dc, 0, 0, None);
                    Some(d)
                } else {
                    None
                };
                let mut clock = Clock::new()?;
                for index in 0..count {
                    if Instant::now() >= end {
                        break;
                    }
                    let start = Instant::now();
                    let mut owner = 0;
                    if GetWindowThreadProcessId(h, Some(&mut owner)) != tid
                        || owner != pid
                        || dimensions(h)? != (w, hgt)
                    {
                        return Err("Window changed, closed, or resized during capture.".into());
                    }
                    if !PrintWindow(h, src.dc, 2).as_bool() {
                        return Err("Window did not provide a printable frame.".into());
                    }
                    let stamp = clock.stamp()?;
                    let pixels = if let Some(d) = &dst {
                        StretchBlt(
                            d.dc,
                            0,
                            0,
                            tw as i32,
                            th as i32,
                            Some(src.dc),
                            0,
                            0,
                            w as i32,
                            hgt as i32,
                            SRCCOPY,
                        )
                        .ok()
                        .map_err(|_| "Window scaling failed.")?;
                        d.pixels()?
                    } else {
                        src.pixels()?
                    };
                    if tx
                        .send(Ok(CapturedFrame {
                            width: tw,
                            height: th,
                            timestamp_ms: stamp,
                            bgra: pixels,
                        }))
                        .is_err()
                    {
                        break;
                    }
                    if index + 1 < count {
                        let wait = (start + TICK).saturating_duration_since(Instant::now());
                        if remaining(end) <= wait + Duration::from_millis(2) {
                            break;
                        }
                        pace(start, end)
                    }
                }
                Ok::<(), String>(())
            })();
            if let Err(e) = result {
                let _ = tx.send(Err(e));
            }
        });
    if spawned.is_err() {
        PRINT_BUSY.store(false, AO::Release);
        return Err("Cannot start window capture worker.".into());
    }
    let mut frames = Vec::new();
    loop {
        match rx.recv_timeout(remaining(end)) {
            Ok(Ok(frame)) => frames.push(frame),
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) if frames.is_empty() => {
                return Err(
                    "Window capture timed out; try a responsive window or a longer burst.".into(),
                )
            }
            Err(_) => break,
        }
    }
    ready(frames)
}

struct DisplayDc(HDC);
impl Drop for DisplayDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}
unsafe fn gdi_screen(n: usize, end: Instant, rw: u32, rh: u32) -> R<(Vec<CapturedFrame>, String)> {
    let dc = DisplayDc(GetDC(None));
    if dc.0.is_invalid() {
        return Err(NO_OUTPUT.into());
    }
    let sw = GetSystemMetrics(SM_CXSCREEN).max(0) as u32;
    let sh = GetSystemMetrics(SM_CYSCREEN).max(0) as u32;
    gdi_crop(dc.0, (sw, sh), n, end, (rw, rh))
}
unsafe fn gdi_crop(
    source: HDC,
    (sw, sh): (u32, u32),
    n: usize,
    end: Instant,
    (rw, rh): (u32, u32),
) -> R<(Vec<CapturedFrame>, String)> {
    let (w, h) = (rw.min(sw), rh.min(sh));
    if w == 0 || h == 0 {
        return Err(NO_OUTPUT.into());
    }
    let count = budget_count(n, w, h)?;
    let d = Dib::new(w, h)?;
    let mut clock = Clock::new()?;
    let mut frames = Vec::new();
    while frames.len() < count && Instant::now() < end {
        let t = Instant::now();
        BitBlt(
            d.dc,
            0,
            0,
            w as i32,
            h as i32,
            Some(source),
            ((sw - w) / 2) as i32,
            ((sh - h) / 2) as i32,
            SRCCOPY,
        )
        .map_err(|_| NO_OUTPUT)?;
        let timestamp_ms = clock.stamp()?;
        let bgra = d.pixels()?;
        if frames.is_empty() && black(&bgra) {
            return Err(NO_OUTPUT.into());
        }
        frames.push(CapturedFrame {
            width: w,
            height: h,
            timestamp_ms,
            bgra,
        });
        if frames.len() < count {
            pace(t, end)
        }
    }
    if frames.is_empty() {
        return Err(NO_OUTPUT.into());
    }
    Ok((frames, format!("GDI · centered {w} × {h}")))
}
struct Acquired<'a>(&'a IDXGIOutputDuplication);
impl Drop for Acquired<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}
struct Mapped<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        unsafe { self.0.Unmap(self.1, 0) }
    }
}
unsafe fn dx_burst(
    ad: &IDXGIAdapter1,
    out: &IDXGIOutput1,
    n: usize,
    end: Instant,
    first_budget: Duration,
    rw: u32,
    rh: u32,
) -> R<Vec<CapturedFrame>> {
    let err = |_: Error| "Desktop duplication unavailable.";
    let mut dev = None;
    let mut ctx = None;
    D3D11CreateDevice(
        ad,
        D3D_DRIVER_TYPE_UNKNOWN,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
    )
    .map_err(err)?;
    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
    let dup = out.DuplicateOutput(&dev).map_err(err)?;
    let first_end = (Instant::now() + first_budget).min(end);
    let desc = dup.GetDesc();
    let rot = desc.Rotation;
    let swapped = rot == DXGI_MODE_ROTATION_ROTATE90 || rot == DXGI_MODE_ROTATION_ROTATE270;
    let mut clock = Clock::new()?;
    let mut frames: Vec<CapturedFrame> = Vec::new();
    let mut staging = None;
    let mut staging_dims = None;
    let mut cap = n.clamp(4, 180);
    while frames.len() < cap && Instant::now() < end {
        let t = Instant::now();
        let mut meta = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        let first = frames.is_empty();
        let timeout = if first {
            remaining(first_end).as_millis().min(20) as u32
        } else {
            0
        };
        if first && timeout == 0 {
            break;
        }
        match dup.AcquireNextFrame(timeout, &mut meta, &mut res) {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if let Some(prev) = frames.last() {
                    let mut f = prev.clone();
                    f.timestamp_ms = clock.stamp()?;
                    frames.push(f)
                }
            }
            Err(_) => return Err("Display connection changed during capture.".into()),
            Ok(()) => {
                let _frame = Acquired(&dup);
                let timestamp_ms = clock.stamp()?;
                let tex: ID3D11Texture2D = res.ok_or("No desktop surface.")?.cast().map_err(err)?;
                let mut td = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut td);
                if td.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                    return Err("Unsupported desktop pixel format.".into());
                }
                let (w, h) = if swapped {
                    (rw.min(td.Height), rh.min(td.Width))
                } else {
                    (rw.min(td.Width), rh.min(td.Height))
                };
                let (cw, ch) = if swapped { (h, w) } else { (w, h) };
                cap = budget_count(n, w, h)?;
                if staging_dims.get_or_insert((cw, ch)) != &(cw, ch) {
                    return Err("Display resized during capture.".into());
                }
                if staging.is_none() {
                    td.BindFlags = 0;
                    td.Usage = D3D11_USAGE_STAGING;
                    td.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    td.MiscFlags = 0;
                    let sd = D3D11_TEXTURE2D_DESC {
                        Width: cw,
                        Height: ch,
                        ArraySize: 1,
                        MipLevels: 1,
                        ..td
                    };
                    dev.CreateTexture2D(&sd, None, Some(&mut staging))
                        .map_err(err)?
                }
                let st = staging.as_ref().unwrap();
                let left = (td.Width - cw) / 2;
                let top = (td.Height - ch) / 2;
                let area = D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: left + cw,
                    bottom: top + ch,
                    back: 1,
                };
                ctx.CopySubresourceRegion(st, 0, 0, 0, 0, &tex, 0, Some(&area));
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut map))
                    .map_err(err)?;
                let _mapped = Mapped(&ctx, st);
                if map.pData.is_null() || map.RowPitch < cw * 4 {
                    return Err("Invalid desktop staging surface.".into());
                }
                let mut bgra = vec![255; bytes(w, h, 4)?];
                for y in 0..h {
                    if !swapped && rot != DXGI_MODE_ROTATION_ROTATE180 {
                        let row = std::slice::from_raw_parts(
                            (map.pData as *const u8).add(y as usize * map.RowPitch as usize),
                            w as usize * 4,
                        );
                        let dest = &mut bgra
                            [y as usize * w as usize * 4..(y + 1) as usize * w as usize * 4];
                        dest.copy_from_slice(row);
                        for a in dest.iter_mut().skip(3).step_by(4) {
                            *a = 255
                        }
                    } else {
                        for x in 0..w {
                            let (ix, iy) = if rot == DXGI_MODE_ROTATION_ROTATE90 {
                                (y, ch - 1 - x)
                            } else if rot == DXGI_MODE_ROTATION_ROTATE270 {
                                (cw - 1 - y, x)
                            } else {
                                (cw - 1 - x, ch - 1 - y)
                            };
                            let from = (map.pData as *const u8)
                                .add(iy as usize * map.RowPitch as usize + ix as usize * 4);
                            ptr::copy_nonoverlapping(
                                from,
                                bgra.as_mut_ptr().add(((y * w + x) * 4) as usize),
                                3,
                            );
                        }
                    }
                }
                if first && black(&bgra) {
                    // Do not burn the whole burst deadline cloning an empty first surface.
                    // Leave time to try the next output or the independent GDI sanity probe.
                    clock.base = None;
                } else {
                    frames.push(CapturedFrame {
                        width: w,
                        height: h,
                        timestamp_ms,
                        bgra,
                    });
                }
            }
        }
        if frames.len() < cap {
            pace(t, end)
        }
    }
    ready(frames)
}
/// Explicit screen-region action only. Enumerate all adapters (including hybrid GPU setups).
pub fn capture_screen_burst(
    max_frames: usize,
    max_duration_ms: u64,
    region_w: u32,
    region_h: u32,
) -> R<(Vec<CapturedFrame>, String)> {
    if region_w == 0 || region_h == 0 {
        return Err("Select a non-empty capture region.".into());
    }
    let end = deadline(max_duration_ms);
    unsafe {
        let mut outputs = Vec::new();
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            for i in 0.. {
                let Ok(ad) = factory.EnumAdapters1(i) else {
                    break;
                };
                for j in 0.. {
                    let Ok(out) = ad.EnumOutputs(j) else { break };
                    if let Ok(d) = out.GetDesc() {
                        if d.AttachedToDesktop.as_bool() {
                            if let Ok(o) = out.cast::<IDXGIOutput1>() {
                                outputs.push((ad.clone(), o))
                            }
                        }
                    }
                }
            }
        }
        let probe_budget = (remaining(end) / 3).min(Duration::from_millis(180));
        let slice = probe_budget / (outputs.len().max(1) as u32);
        for (ad, out) in outputs {
            if Instant::now() >= end {
                break;
            }
            if let Ok(frames) = dx_burst(&ad, &out, max_frames, end, slice, region_w, region_h) {
                let (w, h) = (frames[0].width, frames[0].height);
                return Ok((frames, format!("DXGI · centered {w} × {h}")));
            }
        }
        gdi_screen(max_frames, end, region_w, region_h)
    }
}

struct Apartment(bool);
impl Apartment {
    unsafe fn new(model: COINIT, reuse: bool) -> windows::core::Result<Self> {
        let hr = CoInitializeEx(None, model);
        if reuse && hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            hr.ok()?;
            Ok(Self(true))
        }
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}
// Compare whole digit runs without ever parsing an integer (including very long runs).
fn natural(a: &str, b: &str) -> Ordering {
    let (aa, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < aa.len() && j < bb.len() {
        if aa[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let (s, t) = (i, j);
            while i < aa.len() && aa[i].is_ascii_digit() {
                i += 1
            }
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1
            }
            let mut x = s;
            let mut y = t;
            while x < i && aa[x] == b'0' {
                x += 1
            }
            while y < j && bb[y] == b'0' {
                y += 1
            }
            let c = (i - x).cmp(&(j - y)).then_with(|| aa[x..i].cmp(&bb[y..j]));
            if c != Ordering::Equal {
                return c;
            }
        } else {
            let c = aa[i].to_ascii_lowercase().cmp(&bb[j].to_ascii_lowercase());
            if c != Ordering::Equal {
                return c;
            }
            i += 1;
            j += 1;
        }
    }
    (aa.len() - i).cmp(&(bb.len() - j)).then_with(|| aa.cmp(bb))
}
// Retain the first N natural-sort paths while enumerating, not a Vec of every path.
const MAX_SEQUENCE_FRAMES: usize = 240;
fn gather(dir: &Path) -> R<(Vec<PathBuf>, usize)> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut total = 0usize;
    for entry in fs::read_dir(dir)
        .map_err(|_| "Cannot open this folder. Choose an existing folder you can read.")?
    {
        let entry = entry.map_err(|_| "Cannot read an image folder entry.")?;
        let p = entry.path();
        let ext = p.extension().and_then(OsStr::to_str).unwrap_or("");
        if !["png", "bmp", "jpg", "jpeg", "gif"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
            || !entry
                .file_type()
                .map_err(|_| "Cannot inspect an image file.")?
                .is_file()
        {
            continue;
        }
        total += 1;
        let name = entry.file_name();
        let at = files.partition_point(|v| {
            let a = v.file_name().unwrap_or_default();
            natural(&a.to_string_lossy(), &name.to_string_lossy()).then_with(|| a.cmp(&name))
                != Ordering::Greater
        });
        if at < MAX_SEQUENCE_FRAMES {
            files.insert(at, p);
            files.truncate(MAX_SEQUENCE_FRAMES);
        }
    }
    if files.len() < 2 {
        Err(format!("Need at least 2 frames to inspect motion; found {total}. Choose a folder with PNG, BMP, JPEG, or GIF images."))
    } else {
        Ok((files, total))
    }
}
unsafe fn decode(
    factory: &IWICImagingFactory,
    p: &Path,
    ms: f64,
    first: Option<(u32, u32)>,
) -> R<CapturedFrame> {
    let bad = |_: Error| {
        "Cannot decode this image. It may be damaged or unsupported; replace it and reopen the folder."
    };
    let name = wide(p.as_os_str());
    let decoder = factory
        .CreateDecoderFromFilename(
            PCWSTR(name.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
        .map_err(bad)?;
    let frame = decoder.GetFrame(0).map_err(bad)?;
    let (mut w, mut h) = (0, 0);
    frame.GetSize(&mut w, &mut h).map_err(bad)?;
    // Bound a codec's expanded BGRA input as well as the retained output frames.
    if u64::from(w) * u64::from(h) > (MAX_BURST / 4) as u64 {
        return Err("Source image is too large. Resize it before importing.".into());
    }
    let (tw, th) = fit(w, h, 640, 360)?;
    if let Some((fw, fh)) = first {
        if (fw, fh) != (tw, th) {
            return Err(format!("Size mismatch: expected {fw}×{fh} after scaling, got {tw}×{th}. Export every frame at the same size."));
        }
    }
    let mut source: IWICBitmapSource = frame.cast().map_err(bad)?;
    if (w, h) != (tw, th) {
        let scale = factory.CreateBitmapScaler().map_err(bad)?;
        scale
            .Initialize(&source, tw, th, WICBitmapInterpolationModeFant)
            .map_err(bad)?;
        source = scale.cast().map_err(bad)?
    }
    let convert = factory.CreateFormatConverter().map_err(bad)?;
    convert
        .Initialize(
            &source,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )
        .map_err(bad)?;
    let mut bgra = vec![0; bytes(tw, th, 4)?];
    convert
        .CopyPixels(ptr::null(), tw * 4, &mut bgra)
        .map_err(bad)?;
    Ok(CapturedFrame {
        width: tw,
        height: th,
        timestamp_ms: ms,
        bgra,
    })
}
/// Read-only; one image (the first GIF page) per input file. Reject rather than distort
/// differently sized frames. Retain at most 240 × 640 × 360 × 4 = 221,184,000 bytes of
/// decoded pixels (excluding codec scratch); report truncation without exposing filenames.
pub fn load_image_sequence_dir(dir: &Path, assumed_fps: f64) -> R<(Vec<CapturedFrame>, String)> {
    let (files, total) = gather(dir)?;
    if !assumed_fps.is_finite() {
        return Err("Frame rate must be finite.".into());
    }
    let dt = 1000. / assumed_fps.max(1.);
    unsafe {
        let _com = Apartment::new(COINIT_MULTITHREADED, true)
            .map_err(|_| "Windows imaging unavailable.")?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| "Windows imaging unavailable.")?;
        let mut first = None;
        let mut frames = Vec::with_capacity(files.len());
        for (i, p) in files.iter().enumerate() {
            let f = decode(&factory, p, i as f64 * dt, first)
                .map_err(|e| format!("Frame {}: {e}", i + 1))?;
            first = Some((f.width, f.height));
            frames.push(f)
        }
        let label = if total > files.len() {
            format!("WIC sequence · first {} of {total} frames", files.len())
        } else {
            format!("WIC sequence · {total} frames")
        };
        Ok((frames, label))
    }
}
/// Only call following an explicit save action. Never truncate a pre-existing .part.
pub fn export_png_rgb(path: &Path, width: u32, height: u32, rgb: &[u8]) -> R<()> {
    if bytes(width, height, 3)? != rgb.len() {
        return Err("Invalid RGB dimensions or buffer length.".into());
    }
    let mut dest = path.as_os_str().to_os_string();
    dest.push(".part");
    let part = PathBuf::from(dest);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .map_err(|_| {
            "Cannot create export staging file; check the folder or an existing .part file."
        })?;
    let r = (|| -> R<()> {
        let mut buf = BufWriter::new(&mut file);
        {
            let mut png = png::Encoder::new(&mut buf, width, height);
            png.set_color(png::ColorType::Rgb);
            png.set_depth(png::BitDepth::Eight);
            let mut w = png.write_header().map_err(|_| "PNG header write failed.")?;
            w.write_image_data(rgb)
                .map_err(|_| "PNG pixel write failed.")?;
            w.finish().map_err(|_| "PNG encoding failed.")?;
        }
        buf.flush().map_err(|_| "PNG flush failed.")?;
        drop(buf);
        file.sync_all().map_err(|_| "PNG save failed.")?;
        Ok(())
    })();
    drop(file);
    let r = r.and_then(|_| {
        fs::rename(&part, path).map_err(|_| "Cannot replace the destination PNG.".into())
    });
    if r.is_err() {
        let _ = fs::remove_file(part);
    }
    r
}
struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
struct Owner(HWND);
impl Drop for Owner {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}
/// System owns the moveable allocation only after SetClipboardData succeeds.
pub fn write_clipboard_text(text: &str) -> R<()> {
    if text.contains('\0') {
        return Err("Clipboard text contains an embedded NUL.".into());
    }
    let data: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let owner = Owner(
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .map_err(|_| "Cannot create clipboard owner.")?,
        );
        let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2)
            .map_err(|_| "Clipboard allocation failed.")?;
        let result = (|| -> R<()> {
            let p = GlobalLock(mem);
            if p.is_null() {
                return Err("Clipboard allocation failed.".into());
            }
            ptr::copy_nonoverlapping(data.as_ptr(), p.cast::<u16>(), data.len());
            let _ = GlobalUnlock(mem);
            OpenClipboard(Some(owner.0)).map_err(|_| "Clipboard busy; try copying again.")?;
            let _clip = Clipboard;
            EmptyClipboard().map_err(|_| "Cannot empty clipboard.")?;
            SetClipboardData(13, Some(HANDLE(mem.0)))
                .map_err(|_| "Cannot set Unicode clipboard text.")?;
            Ok(())
        })();
        if result.is_err() {
            let _ = GlobalFree(Some(mem));
        }
        result
    }
}
pub fn detect_windows_dark_theme() -> bool {
    unsafe {
        let mut v = 1u32;
        let mut len = 4;
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut len),
        )
        .is_ok()
            && v == 0
    }
}
pub fn detect_reduce_motion() -> bool {
    unsafe {
        let mut enabled = BOOL(1);
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && !enabled.as_bool()
    }
}

pub fn foreground_capturable_window(my_pid: u32) -> Option<WindowTarget> {
    let fg = unsafe { GetForegroundWindow() };
    let list = enumerate_capturable_windows(my_pid);
    if !fg.is_invalid() {
        let fg_raw = fg.0 as isize;
        if let Some(found) = list.iter().find(|w| w.hwnd == fg_raw) {
            return Some(found.clone());
        }
    }
    list.into_iter().next()
}

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("Marey");

pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\" --tray", exe_path.display())
}

pub fn is_windows_autostart_enabled() -> bool {
    unsafe {
        let mut len = 0u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            RUN_VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut len),
        )
        .is_ok()
            && len > 2
    }
}

pub fn set_windows_autostart(enabled: bool, exe_path: &Path) -> R<()> {
    struct RegGuard(HKEY);
    impl Drop for RegGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            Some(0),
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            &mut key,
        )
        .ok()
        .map_err(|_| "Cannot open Windows Startup registry key.")?;
        let _guard = RegGuard(key);
        if enabled {
            let cmd = format_autostart_command(exe_path);
            let wide_cmd: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            let bytes = std::slice::from_raw_parts(wide_cmd.as_ptr().cast::<u8>(), wide_cmd.len() * 2);
            RegSetValueExW(key, RUN_VALUE_NAME, Some(0), REG_SZ, Some(bytes))
                .ok()
                .map_err(|_| "Cannot write Windows Startup entry.")?;
        } else {
            let err = RegDeleteValueW(key, RUN_VALUE_NAME);
            if err != ERROR_SUCCESS && err != ERROR_FILE_NOT_FOUND {
                return Err("Cannot remove Windows Startup entry.".into());
            }
        }
        Ok(())
    }
}
unsafe fn picked(d: &IFileDialog, owner: isize) -> Option<PathBuf> {
    d.Show(if owner == 0 {
        None
    } else {
        Some(HWND(owner as _))
    })
    .ok()?;
    let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let p = PathBuf::from(OsString::from_wide(name.as_wide()));
    CoTaskMemFree(Some(name.0.cast()));
    Some(p)
}
/// Modal STA picker (native Show pumps the owner thread); capture and decode happen separately.
pub fn pick_sequence_folder_dialog(owner_hwnd: isize) -> Option<PathBuf> {
    unsafe {
        let _com = Apartment::new(COINIT_APARTMENTTHREADED, false).ok()?;
        let d: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(
            d.GetOptions().ok()?
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_DONTADDTORECENT
                | FOS_NOCHANGEDIR,
        )
        .ok()?;
        picked(&d, owner_hwnd)
    }
}
pub fn pick_export_png_dialog(owner_hwnd: isize, default_name: &str) -> Option<PathBuf> {
    unsafe {
        let _com = Apartment::new(COINIT_APARTMENTTHREADED, false).ok()?;
        let d: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(
            d.GetOptions().ok()?
                | FOS_FORCEFILESYSTEM
                | FOS_OVERWRITEPROMPT
                | FOS_DONTADDTORECENT
                | FOS_NOCHANGEDIR
                | FOS_STRICTFILETYPES,
        )
        .ok()?;
        d.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG image"),
            pszSpec: w!("*.png"),
        }])
        .ok()?;
        d.SetDefaultExtension(w!("png")).ok()?;
        let name = wide(OsStr::new(default_name));
        d.SetFileName(PCWSTR(name.as_ptr())).ok()?;
        picked(&d, owner_hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            loop {
                let p = std::env::temp_dir().join(format!(
                    "marey-c-test-{}-{}",
                    std::process::id(),
                    ID.fetch_add(1, AO::Relaxed)
                ));
                match fs::create_dir(&p) {
                    Ok(()) => return Self(p),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("Cannot create test directory: {e}"),
                }
            }
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn natural_numeric_order_and_limit() {
        let mut v = [
            "f10a3",
            "f2a9",
            "f0002a1",
            "f1000000000000000000000000",
            "f2a11",
        ];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(
            v,
            [
                "f0002a1",
                "f2a9",
                "f2a11",
                "f10a3",
                "f1000000000000000000000000"
            ]
        );
        let t = Temp::new();
        for i in (0..244).rev() {
            fs::write(t.0.join(format!("f{i}.PNG")), []).unwrap()
        }
        fs::write(t.0.join("notes.txt"), []).unwrap();
        let (list, total) = gather(&t.0).unwrap();
        assert_eq!(total, 244);
        assert_eq!(list.len(), MAX_SEQUENCE_FRAMES);
        assert_eq!(list[239].file_name().unwrap(), "f239.PNG");
    }
    #[test]
    fn wic_roundtrip_order_timing_bgra_and_scaling() {
        let t = Temp::new();
        for (n, rgb) in [("frame-10.png", [1, 2, 3]), ("frame-2.png", [210, 44, 7])] {
            export_png_rgb(&t.0.join(n), 800, 400, &rgb.repeat(800 * 400)).unwrap()
        }
        let (v, _) = load_image_sequence_dir(&t.0, 50.).unwrap();
        assert_eq!(v.len(), 2);
        for f in &v {
            assert_eq!((f.width, f.height, f.bgra.len()), (640, 320, 640 * 320 * 4));
        }
        assert_eq!(v[0].timestamp_ms, 0.);
        assert_eq!(v[1].timestamp_ms, 20.);
        assert_eq!(&v[0].bgra[0..4], &[7, 44, 210, 255]);
        assert_eq!(&v[1].bgra[0..4], &[3, 2, 1, 255]);
        assert!(v[1].bgra.as_chunks::<4>().0.iter().all(|p| p == &[3, 2, 1, 255]));
    }
    #[test]
    fn missing_empty_one_corrupt_mismatched() {
        let t = Temp::new();
        assert!(load_image_sequence_dir(&t.0.join("missing"), 60.).is_err());
        assert!(load_image_sequence_dir(&t.0, 60.).is_err());
        let first = t.0.join("a.png");
        let second = t.0.join("b.png");
        export_png_rgb(&first, 1, 1, &[0; 3]).unwrap();
        assert!(load_image_sequence_dir(&t.0, 60.).is_err());
        fs::write(&second, b"not an image").unwrap();
        assert!(load_image_sequence_dir(&t.0, 60.).is_err());
        export_png_rgb(&second, 2, 1, &[0; 6]).unwrap();
        assert!(load_image_sequence_dir(&t.0, 60.).is_err());
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
    }
    #[test]
    fn atomic_export_preserves_files_on_failure() {
        let t = Temp::new();
        let p = t.0.join("frame.png");
        let part = t.0.join("frame.png.part");
        export_png_rgb(&p, 1, 1, &[1, 2, 3]).unwrap();
        let first = fs::read(&p).unwrap();
        assert!(!part.exists());
        assert!(export_png_rgb(&p, u32::MAX, u32::MAX, &[]).is_err());
        assert!(export_png_rgb(&p, 1, 1, &[0; 2]).is_err());
        fs::write(&part, b"another writer").unwrap();
        assert!(export_png_rgb(&p, 1, 1, &[4, 5, 6]).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"another writer");
        assert_eq!(fs::read(&p).unwrap(), first);
        fs::remove_file(&part).unwrap();
        export_png_rgb(&p, 1, 1, &[4, 5, 6]).unwrap();
        assert_ne!(fs::read(p).unwrap(), first);
        assert!(!part.exists());
    }
    #[test]
    fn settings_and_window_metadata_only() {
        let _ = (
            detect_windows_dark_theme(),
            detect_reduce_motion(),
            is_windows_autostart_enabled(),
        );
        assert_eq!(
            format_autostart_command(Path::new(r"C:\Apps\marey.exe")),
            "\"C:\\Apps\\marey.exe\" --tray"
        );
        let pid = std::process::id();
        let list = enumerate_capturable_windows(pid);
        assert!(list.len() <= 32);
        assert!(list.iter().all(|w| w.pid != pid
            && w.width >= 120
            && w.height >= 80
            && !w.title.trim().is_empty()));
        assert!(list
            .windows(2)
            .all(|p| i64::from(p[0].width) * i64::from(p[0].height)
                >= i64::from(p[1].width) * i64::from(p[1].height)));
    }
    #[test]
    fn bitblt_fallback_detects_black_then_crops_center_without_desktop_access() {
        unsafe {
            let source = Dib::new(16, 12).unwrap();
            let buf = std::slice::from_raw_parts_mut(source.mem, source.len);
            buf.fill(0);
            let run = || gdi_crop(source.dc, (16, 12), 4, deadline(900), (4, 2));
            assert_eq!(run().unwrap_err(), NO_OUTPUT);
            for y in 0..12 {
                for x in 0..16 {
                    let i = (y * 16 + x) * 4;
                    buf[i..i + 4].copy_from_slice(&[x as u8, y as u8, 73, 0]);
                }
            }
            let (v, label) = run().unwrap();
            assert_eq!(v.len(), 4);
            assert!(label.starts_with("GDI"));
            for f in v {
                assert_eq!((f.width, f.height), (4, 2));
                assert_eq!(f.bgra[..4], [6, 5, 73, 255]);
                assert_eq!(f.bgra[28..], [9, 6, 73, 255]);
            }
        }
    }
    #[test]
    fn rejects_invalid_requests_and_blank_alpha() {
        assert!(capture_window_burst(0, 4, 100, 160, 100).is_err());
        assert!(capture_screen_burst(4, 100, 0, 90).is_err());
        assert!(black(&[0, 0, 0, 255]));
        assert!(!black(&[0, 1, 0, 255]));
        assert!(ready(vec![]).is_err());
        assert_eq!(fit(3840, 2160, 640, 360).unwrap(), (640, 360));
        assert!(write_clipboard_text("invalid\0text").is_err());
    }
    // The QA assets live outside the shipped package. Run these two opt-in tests after
    // generating the fixtures / compiling LiveTargetApp.exe; no dependency on them in CI.
    #[test]
    #[ignore = "run make_stress_fixtures.py first"]
    fn qa_generated_sequences() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/qa/fixtures");
        for (name, expected) in [
            ("corrupt", "Frame 1: Cannot decode"),
            ("single_frame", "Need at least 2 frames"),
            ("mismatched", "Frame 5: Size mismatch"),
        ] {
            let e = load_image_sequence_dir(&root.join(name), 120.).unwrap_err();
            assert!(e.starts_with(expected), "{e}");
            eprintln!("{name}: {e}");
        }
        let mut times = Vec::new();
        for _ in 0..3 {
            let t = Instant::now();
            let (v, _) = load_image_sequence_dir(&root.join("huge_200"), 120.).unwrap();
            times.push(t.elapsed());
            assert_eq!(v.len(), 200);
            assert!(v
                .iter()
                .all(|f| (f.width, f.height, f.bgra.len()) == (320, 180, 230400)));
            assert!(v[0].bgra != v[25].bgra);
            assert!((v[199].timestamp_ms - 199. * 1000. / 120.).abs() < 0.001);
        }
        eprintln!("huge_200: load times {times:?}; 46,080,000 decoded pixel bytes");
        assert!(times.iter().all(|t| *t < Duration::from_millis(1500)));
    }
    struct TestProcess(std::process::Child);
    impl TestProcess {
        fn exit_ok(&mut self, limit: Duration) {
            let end = Instant::now() + limit;
            loop {
                if let Some(s) = self.0.try_wait().unwrap() {
                    assert!(s.success(), "test child exit: {s}");
                    return;
                }
                assert!(Instant::now() < end, "test child timeout");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    impl Drop for TestProcess {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    #[test]
    #[ignore = "compile .scratch/qa/LiveTargetApp.exe first"]
    fn qa_cross_process_spring_target() {
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch/qa/LiveTargetApp.exe");
        let mut child = TestProcess(
            std::process::Command::new(exe)
                .args(["--duration-ms", "12000", "--qa-offscreen"])
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        let end = Instant::now() + Duration::from_secs(4);
        let h = loop {
            if let Some(t) = enumerate_capturable_windows(std::process::id())
                .into_iter()
                .find(|t| t.pid == pid && t.title == "Marey Live Spring Target")
            {
                break t.hwnd;
            }
            assert!(Instant::now() < end, "target missing from window picker");
            thread::sleep(Duration::from_millis(20));
        };
        let frames = capture_window_burst(h, 80, 1200, 640, 360).unwrap();
        unsafe { PostMessageW(Some(HWND(h as _)), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
        child.exit_ok(Duration::from_secs(2));
        assert!(frames.len() >= 4);
        assert_eq!(frames[0].timestamp_ms, 0.);
        assert!(frames
            .windows(2)
            .all(|v| v[0].timestamp_ms < v[1].timestamp_ms));
        let (mut lo, mut hi) = (640., 0.);
        for f in &frames {
            assert_eq!((f.width, f.height), (640, 360));
            let (mut sum, mut n) = (0usize, 0usize);
            for (i, p) in f.bgra.as_chunks::<4>().0.iter().enumerate() {
                if p[2] > 220 && (80..106).contains(&p[1]) && (26..52).contains(&p[0]) {
                    sum += i % 640;
                    n += 1;
                }
            }
            assert!(n > 500, "orange marker missing");
            let cx = sum as f64 / n as f64;
            lo = f64::min(lo, cx);
            hi = f64::max(hi, cx);
        }
        eprintln!(
            "PrintWindow: {} frames, {:.1} ms, orange centroid {:.1}..{:.1} px; WM_CLOSE exit 0",
            frames.len(),
            frames.last().unwrap().timestamp_ms,
            lo,
            hi
        );
        assert!(hi - lo > 30.);
    }
    fn read_clipboard_text() -> R<String> {
        unsafe {
            OpenClipboard(None).map_err(|_| "Clipboard busy.")?;
            let _clip = Clipboard;
            let raw = GetClipboardData(13).map_err(|_| "Unicode text unavailable.")?;
            let mem = HGLOBAL(raw.0);
            let n = GlobalSize(mem) / 2;
            if !(1..=65536).contains(&n) {
                return Err("Invalid clipboard test text size.".into());
            }
            let data = GlobalLock(mem).cast::<u16>();
            if data.is_null() {
                return Err("Cannot lock clipboard text.".into());
            }
            let s = std::slice::from_raw_parts(data, n);
            let result = s
                .iter()
                .position(|&c| c == 0)
                .and_then(|i| String::from_utf16(&s[..i]).ok());
            let _ = GlobalUnlock(mem);
            result.ok_or_else(|| "Invalid UTF-16 text.".into())
        }
    }
    // Opt-in acceptance check for a QA login/VM. Ordinary unit tests must not overwrite
    // a developer's multiformat clipboard. This gate is separate from the fixture tests.
    #[test]
    #[ignore = "requires a disposable Windows clipboard and MAREY_QA_DISPOSABLE_CLIPBOARD=1"]
    fn disposable_unicode_clipboard_roundtrip() {
        assert_eq!(
            std::env::var("MAREY_QA_DISPOSABLE_CLIPBOARD").as_deref(),
            Ok("1"),
            "Refusing to replace the user's clipboard"
        );
        let expected = "Marey · lò xo 🟠\r\nCSS { damping: 18; }";
        write_clipboard_text(expected).unwrap();
        assert!(
            read_clipboard_text().unwrap() == expected,
            "Unicode copy/readback mismatch"
        );
    }
    #[test]
    fn busy_clipboard_preserves_existing_contents() {
        // Only acquire the lock, never read/clear the contents. Keep it on a distinct thread.
        let (locked, ready) = mpsc::sync_channel(1);
        let (release, held) = mpsc::sync_channel(1);
        let holder = thread::spawn(move || unsafe {
            let limit = Instant::now() + Duration::from_millis(500);
            loop {
                if OpenClipboard(None).is_ok() {
                    break;
                }
                assert!(
                    Instant::now() < limit,
                    "clipboard test could not acquire lock"
                );
                thread::sleep(Duration::from_millis(5));
            }
            let _guard = Clipboard;
            locked.send(()).unwrap();
            // Do not time out and unlock in front of a delayed writer. The sender also
            // disconnects on unwind; the outer test runner bounds the process lifetime.
            let _ = held.recv();
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let result = write_clipboard_text("QA · blocked");
        let _ = release.send(());
        holder.join().unwrap();
        assert_eq!(result.unwrap_err(), "Clipboard busy; try copying again.");
    }
    // Ask only our own off-screen, non-activating tool window to print its client.
    #[test]
    fn print_own_offscreen_hwnd_scaled_burst() {
        let (tx, rx) = mpsc::sync_channel(1);
        let (stop, done) = mpsc::channel();
        let worker = thread::spawn(move || unsafe {
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                None,
                WS_POPUP | WINDOW_STYLE(6), // SS_WHITERECT
                GetSystemMetrics(SM_XVIRTUALSCREEN).saturating_sub(1024),
                GetSystemMetrics(SM_YVIRTUALSCREEN).saturating_sub(1024),
                256,
                128,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _owner = Owner(h);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(h);
            // Warm up the offscreen test window's DWM surface so frame 0 isn't raced under parallel test load.
            if let Ok(warm_dib) = Dib::new(256, 128) {
                let warm = Instant::now() + Duration::from_millis(120);
                while Instant::now() < warm {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    if PrintWindow(h, warm_dib.dc, 2).as_bool() {
                        if let Ok(px) = warm_dib.pixels() {
                            if !black(&px) {
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            tx.send(h.0 as isize).unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            while done.try_recv().is_err() && Instant::now() < end {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
        let h = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let result = capture_window_burst(h, 4, 900, 128, 64);
        let _ = stop.send(());
        worker.join().unwrap();
        let v = result.unwrap();
        assert_eq!(v.len(), 4);
        assert_eq!(v[0].timestamp_ms, 0.);
        assert!(v.windows(2).all(|w| w[1].timestamp_ms > w[0].timestamp_ms));
        for (i, f) in v.iter().enumerate() {
            assert_eq!((f.width, f.height), (128, 64), "frame {i} size mismatch");
            assert!(!black(&f.bgra), "frame {i} was all black");
            assert!(f.bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "frame {i} bad alpha");
        }
    }
}
