#![windows_subsystem = "windows"]

mod analysis;
mod audio;
mod capture;
mod model;
mod render;

use analysis::{analyze_sequence, format_code_snippet, generate_specimen, recompute_witness};
use audio::{TactileAudio, TactileCue};
use capture::{
    capture_screen_burst, capture_window_burst, detect_reduce_motion, detect_windows_dark_theme,
    enumerate_capturable_windows, foreground_capturable_window, is_windows_autostart_enabled,
    load_image_sequence_dir, pick_export_png_dialog, pick_sequence_folder_dialog,
    set_windows_autostart, write_clipboard_text,
};
use model::*;
use render::{fit_aspect, hit, Layout, RenderState, Renderer};
use std::{
    cell::RefCell,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE},
            Gdi::*,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{
            Accessibility::NotifyWinEvent,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{
                DragAcceptFiles, DragFinish, DragQueryFileW, Shell_NotifyIconW, HDROP, NIF_ICON,
                NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
            },
            WindowsAndMessaging::*,
        },
    },
};

const WM_APP_CAPTURE_DONE: u32 = WM_APP + 1;
const WM_APP_SNAPSHOT: u32 = WM_APP + 2;
const WM_APP_EXPORT_PROOF: u32 = WM_APP + 3;
const WM_APP_ACTIVATE: u32 = WM_APP + 4;
const WM_APP_TRAY: u32 = WM_APP + 5;
const TIMER_TOAST: usize = 1;
const TRAY_UID: u32 = 1;
const HOTKEY_SHOW_TOGGLE: i32 = 1;
const HOTKEY_CAPTURE_ACTIVE: i32 = 2;

// Native Win32 dark-mode menu bar UAH messages (Windows 10/11 standard)
const WM_UAHDRAWMENU: u32 = 0x0091;
const WM_UAHDRAWMENUITEM: u32 = 0x0092;

#[repr(C)]
struct UahMenu {
    hmenu: HMENU,
    hdc: HDC,
    dw_flags: u32,
}

#[repr(C)]
struct RawDrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: HWND,
    hdc: HDC,
    rc_item: RECT,
    item_data: usize,
}

#[repr(C)]
struct UahDrawMenuItem {
    dis: RawDrawItemStruct,
    um: UahMenu,
    i_position: i32,
}

unsafe fn paint_dark_menu_bar_bg(hwnd: HWND, hdc: HDC) {
    let mut mbi = MENUBARINFO {
        cbSize: std::mem::size_of::<MENUBARINFO>() as u32,
        ..Default::default()
    };
    if GetMenuBarInfo(hwnd, OBJID_MENU, 0, &mut mbi).is_err() {
        return;
    }
    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err() {
        return;
    }
    let rc = RECT {
        left: mbi.rcBar.left - wr.left,
        top: mbi.rcBar.top - wr.top,
        right: mbi.rcBar.right - wr.left,
        bottom: mbi.rcBar.bottom - wr.top + 1,
    };
    let brush = CreateSolidBrush(COLORREF(0x00191B1A)); // #1A1B19 Braun dark chassis
    FillRect(hdc, &rc, brush);
    let _ = DeleteObject(brush.into());
}

unsafe fn paint_dark_menu_item(hwnd: HWND, udmi: *const UahDrawMenuItem) {
    let state = std::ptr::addr_of!((*udmi).dis.item_state).read();
    let hdc = std::ptr::addr_of!((*udmi).dis.hdc).read();
    let rc_item = std::ptr::addr_of!((*udmi).dis.rc_item).read();
    let hmenu = std::ptr::addr_of!((*udmi).um.hmenu).read();
    let i_position = std::ptr::addr_of!((*udmi).i_position).read();
    if i_position < 0 {
        return;
    }

    let hot = (state & (0x0040 | 0x0001)) != 0; // ODS_HOTLIGHT | ODS_SELECTED
    let inactive = (state & 0x0080) != 0; // ODS_INACTIVE
    let no_accel = (state & 0x0100) != 0; // ODS_NOACCEL

    let bg = CreateSolidBrush(COLORREF(if hot { 0x00272926 } else { 0x00191B1A }));
    FillRect(hdc, &rc_item, bg);
    let _ = DeleteObject(bg.into());

    let mut label = [0u16; 128];
    let len = GetMenuStringW(
        hmenu,
        i_position as u32,
        Some(&mut label),
        MF_BYPOSITION,
    ) as usize;
    if len == 0 {
        return;
    }

    let mut ncm = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    let dpi = GetDpiForWindow(hwnd).max(96);
    let hfont = if SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        ncm.cbSize,
        Some(&mut ncm as *mut _ as *mut _),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
    .is_ok()
    {
        ncm.lfMenuFont.lfHeight = -(12 * dpi as i32 / 96);
        CreateFontIndirectW(&ncm.lfMenuFont)
    } else {
        HFONT::default()
    };

    let old_font = if !hfont.is_invalid() {
        Some(SelectObject(hdc, hfont.into()))
    } else {
        None
    };
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(if inactive { 0x00909A9C } else { 0x00E0E9EC }));
    let mut rc = rc_item;
    let mut flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
    if no_accel {
        flags |= DT_HIDEPREFIX;
    }
    let _ = DrawTextW(hdc, &mut label[..len], &mut rc, flags);
    if let Some(old) = old_font {
        SelectObject(hdc, old);
        let _ = DeleteObject(hfont.into());
    }
}

unsafe fn paint_dark_menu_bottom_seam(hwnd: HWND) {
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err() || GetClientRect(hwnd, &mut cr).is_err() {
        return;
    }
    let mut tl = POINT { x: 0, y: 0 };
    if !ClientToScreen(hwnd, &mut tl).as_bool() {
        return;
    }
    let line_y = tl.y - wr.top - 1;
    if line_y <= 0 {
        return;
    }
    let hdc = GetWindowDC(Some(hwnd));
    if hdc.is_invalid() {
        return;
    }
    let seam = RECT {
        left: tl.x - wr.left,
        top: line_y - 1,
        right: (tl.x - wr.left) + (cr.right - cr.left),
        bottom: line_y + 1,
    };
    let brush = CreateSolidBrush(COLORREF(0x00303533)); // #333530 Braun dark hairline
    FillRect(hdc, &seam, brush);
    let _ = DeleteObject(brush.into());
    ReleaseDC(Some(hwnd), hdc);
}

// Native Win32 Menu Command IDs
const CMD_FILE_OPEN_SEQ: usize = 1001;
const CMD_FILE_EXPORT_PNG: usize = 1002;
const CMD_FILE_CLEAR: usize = 1003;
const CMD_FILE_HIDE_TRAY: usize = 1004;
const CMD_FILE_EXIT: usize = 1005;

const CMD_CAP_WINDOW: usize = 2001;
const CMD_CAP_SCREEN: usize = 2002;
const CMD_CAP_ACTIVE_WIN: usize = 2003;
const CMD_SPEC_1: usize = 2011;
const CMD_SPEC_2: usize = 2012;
const CMD_SPEC_3: usize = 2013;
const CMD_SPEC_4: usize = 2014;

const CMD_EDIT_COPY: usize = 3001;
const CMD_EDIT_CYCLE_FMT: usize = 3002;
const CMD_EDIT_RESET_ROI: usize = 3003;
const CMD_EDIT_UNDO: usize = 3004;
const CMD_EDIT_REDO: usize = 3005;

const CMD_LENS_CHRONO: usize = 4001;
const CMD_LENS_HEAT: usize = 4002;
const CMD_LENS_WITNESS: usize = 4003;
const CMD_LENS_SHEAR: usize = 4004;
const CMD_LENS_STRIDE_UP: usize = 4005;
const CMD_LENS_STRIDE_DN: usize = 4006;

const CMD_VIEW_THEME: usize = 5001;
const CMD_VIEW_MUTE: usize = 5002;
const CMD_VIEW_REDUCE_MOTION: usize = 5003;
const CMD_VIEW_FULLSCREEN: usize = 5004;
const CMD_VIEW_AUTOSTART: usize = 5005;
const CMD_TRAY_OPEN: usize = 5101;

struct CliOptions {
    silent: bool,
    start_in_tray: bool,
    tray_close_hides: bool,
    dark_override: Option<bool>,
    reduce_motion_override: Option<bool>,
    specimen: SpecimenKind,
    lens: LensMode,
    start_empty: bool,
    seq_dir: Option<PathBuf>,
    size: (i32, i32),
    smoke_capture_dir: Option<PathBuf>,
    smoke_json: Option<PathBuf>,
    present_no_vsync: bool,
    autostart_action: Option<bool>,
}

impl CliOptions {
    fn parse() -> Self {
        let mut opts = Self {
            silent: false,
            start_in_tray: false,
            tray_close_hides: false,
            dark_override: None,
            reduce_motion_override: None,
            specimen: SpecimenKind::SpringCard,
            lens: LensMode::Chronophoto,
            start_empty: false,
            seq_dir: None,
            size: (1260, 790),
            smoke_capture_dir: None,
            smoke_json: None,
            present_no_vsync: false,
            autostart_action: None,
        };
        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--silent" => opts.silent = true,
                "--tray" | "--background" => opts.start_in_tray = true,
                "--tray-close-hides" => opts.tray_close_hides = true,
                "--enable-autostart" => opts.autostart_action = Some(true),
                "--disable-autostart" => opts.autostart_action = Some(false),
                "--dark" => opts.dark_override = Some(true),
                "--light" => opts.dark_override = Some(false),
                "--reduce-motion" => opts.reduce_motion_override = Some(true),
                "--full-motion" => opts.reduce_motion_override = Some(false),
                "--empty" => opts.start_empty = true,
                "--no-vsync" => opts.present_no_vsync = true,
                "--specimen" if i + 1 < args.len() => {
                    i += 1;
                    opts.specimen = match args[i].as_str() {
                        "2" => SpecimenKind::BezierDrawer,
                        "3" => SpecimenKind::JankyScroll,
                        "4" => SpecimenKind::HitConfirmFlash,
                        _ => SpecimenKind::SpringCard,
                    };
                }
                "--lens" if i + 1 < args.len() => {
                    i += 1;
                    opts.lens = match args[i].as_str() {
                        "2" | "heat" => LensMode::MotionHeat,
                        "3" | "witness" => LensMode::FourWitnesses,
                        _ => LensMode::Chronophoto,
                    };
                }
                "--seq" if i + 1 < args.len() => {
                    i += 1;
                    opts.seq_dir = Some(PathBuf::from(&args[i]));
                }
                "--size" if i + 1 < args.len() => {
                    i += 1;
                    if let Some((ws, hs)) = args[i].split_once('x') {
                        if let (Ok(w), Ok(h)) = (ws.parse::<i32>(), hs.parse::<i32>()) {
                            opts.size = (w.clamp(780, 3840), h.clamp(540, 2160));
                        }
                    }
                }
                "--capture-dir" if i + 1 < args.len() => {
                    i += 1;
                    opts.smoke_capture_dir = Some(PathBuf::from(&args[i]));
                }
                "--smoke-json" if i + 1 < args.len() => {
                    i += 1;
                    opts.smoke_json = Some(PathBuf::from(&args[i]));
                }
                _ => {}
            }
            i += 1;
        }
        opts
    }

    fn is_qa_mode(&self) -> bool {
        self.smoke_capture_dir.is_some() || self.smoke_json.is_some()
    }
}

enum CaptureJobResult {
    Success {
        source: SourceKind,
        frames: Vec<CapturedFrame>,
        notice: Option<String>,
    },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragMode {
    None,
    ScrubRuler,
    ScrubCurve,
    DragPuck,
    DragWitnessHold,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingDialog {
    OpenSequence,
    ExportPng,
    TrayMenu,
}

struct App {
    hwnd: HWND,
    menu: HMENU,
    icon: HICON,
    renderer: Renderer,
    audio: TactileAudio,
    dark: bool,
    reduce_motion: bool,
    fullscreen: bool,
    close_to_tray: bool,
    hidden_in_tray: bool,
    tray_installed: bool,
    autostart_enabled: bool,
    saved_placement: WINDOWPLACEMENT,
    saved_style: u32,
    source: SourceKind,
    lens: LensMode,
    code_format: CodeFormat,
    frames: Vec<CapturedFrame>,
    report: MotionReport,
    focus_idx: usize,
    stride: usize,
    time_shear: bool,
    roi_center: Option<(f32, f32)>,
    witness_cue_override: Option<usize>,
    witness_hold_ticks: usize,
    puck_pos: f32,
    puck_vel: f32,
    puck_target: f32,
    drag: DragMode,
    status: CaptureStatus,
    toast: Option<(String, Instant)>,
    focus_ring_idx: Option<usize>,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    window_picker_open: bool,
    window_targets: Vec<WindowTarget>,
    window_selected: usize,
    plate_revision: u64,
    dirty: bool,
    capture_tx: Sender<CaptureJobResult>,
    capture_rx: Receiver<CaptureJobResult>,
    pending_snapshot_path: Option<PathBuf>,
    pending_dialog: Option<PendingDialog>,
    capture_dir: Option<PathBuf>,
    smoke_json_path: Option<PathBuf>,
    present_no_vsync: bool,
    frames_presented: u64,
    events_log: Vec<String>,
    last_tick: Instant,
}

static DARK_CHROME: AtomicBool = AtomicBool::new(false);
static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static APP_CELL: RefCell<Option<App>> = const { RefCell::new(None) };
}

impl App {
    fn new(hwnd: HWND, menu: HMENU, icon: HICON, renderer: Renderer, opts: &CliOptions) -> Self {
        let dark = opts.dark_override.unwrap_or_else(detect_windows_dark_theme);
        let reduce_motion = opts.reduce_motion_override.unwrap_or_else(detect_reduce_motion);
        let close_to_tray = !opts.is_qa_mode() || opts.tray_close_hides;
        let autostart_enabled = is_windows_autostart_enabled();
        let audio = TactileAudio::new(opts.silent);
        let (capture_tx, capture_rx) = mpsc::channel();

        let (source, frames, status) = if let Some(ref seq) = opts.seq_dir {
            match load_image_sequence_dir(seq, 120.0) {
                Ok((f, name)) => {
                    let count = f.len();
                    let folder_name = seq
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&name)
                        .to_string();
                    (SourceKind::ImageSequence { dir_name: folder_name, count }, f, CaptureStatus::Ready)
                }
                Err(err) => (SourceKind::Empty, Vec::new(), CaptureStatus::Error(err)),
            }
        } else if opts.start_empty {
            (SourceKind::Empty, Vec::new(), CaptureStatus::Ready)
        } else {
            let f = generate_specimen(opts.specimen, 560, 280);
            (SourceKind::Specimen(opts.specimen), f, CaptureStatus::Ready)
        };

        let report = analyze_sequence(&frames, None, None, 0);
        let focus_idx = if report.recommended_model == ModelKind::Spring {
            report.spring.peak_frame.min(frames.len().saturating_sub(1))
        } else if !frames.is_empty() {
            report.witness.cue_start.min(frames.len() - 1)
        } else {
            0
        };

        let mut app = Self {
            hwnd,
            menu,
            icon,
            renderer,
            audio,
            dark,
            reduce_motion,
            fullscreen: false,
            close_to_tray,
            hidden_in_tray: opts.start_in_tray,
            tray_installed: false,
            autostart_enabled,
            saved_placement: WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            },
            saved_style: 0,
            source,
            lens: opts.lens,
            code_format: CodeFormat::Css,
            frames,
            report,
            focus_idx,
            stride: 3,
            time_shear: true,
            roi_center: None,
            witness_cue_override: None,
            witness_hold_ticks: 0,
            puck_pos: 0.0,
            puck_vel: 0.0,
            puck_target: 1.0,
            drag: DragMode::None,
            status,
            toast: None,
            focus_ring_idx: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            window_picker_open: false,
            window_targets: Vec::new(),
            window_selected: 0,
            plate_revision: 1,
            dirty: true,
            capture_tx,
            capture_rx,
            pending_snapshot_path: None,
            pending_dialog: None,
            capture_dir: opts.smoke_capture_dir.clone(),
            smoke_json_path: opts.smoke_json.clone(),
            present_no_vsync: opts.present_no_vsync,
            frames_presented: 0,
            events_log: Vec::new(),
            last_tick: Instant::now(),
        };
        if app.reduce_motion || app.hidden_in_tray {
            app.puck_pos = app.puck_target;
        }
        unsafe {
            app.apply_dwm_chrome();
            app.update_window_title();
            app.sync_autostart_menu_check();
            if !opts.is_qa_mode() || opts.start_in_tray || opts.tray_close_hides {
                app.install_tray_icon();
            }
        }
        app
    }

    unsafe fn make_notify_data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = "Marey — UI Motion Microscope (Ctrl+Alt+Shift+M)";
        for (slot, ch) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *slot = ch;
        }
        nid
    }

    unsafe fn install_tray_icon(&mut self) {
        let nid = self.make_notify_data();
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            self.tray_installed = true;
        }
    }

    unsafe fn remove_tray_icon(&mut self) {
        if self.tray_installed {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            self.tray_installed = false;
        }
    }

    unsafe fn sync_autostart_menu_check(&self) {
        let flag = if self.autostart_enabled { MF_CHECKED.0 } else { MF_UNCHECKED.0 };
        let _ = CheckMenuItem(self.menu, CMD_VIEW_AUTOSTART as u32, MF_BYCOMMAND.0 | flag);
    }

    fn toggle_autostart(&mut self) {
        let target = !self.autostart_enabled;
        match std::env::current_exe()
            .map_err(|_| "Cannot resolve executable path.".to_string())
            .and_then(|exe| set_windows_autostart(target, &exe))
        {
            Ok(()) => {
                self.autostart_enabled = target;
                unsafe { self.sync_autostart_menu_check(); }
                self.set_toast(if target {
                    "Auto-start in Tray enabled (runs on Windows login)"
                } else {
                    "Auto-start with Windows disabled"
                });
            }
            Err(e) => {
                self.set_toast(e);
                self.audio.trigger(TactileCue::FaultPing);
            }
        }
    }

    fn hide_to_tray(&mut self) {
        self.window_picker_open = false;
        self.hidden_in_tray = true;
        self.renderer.clear_caches();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn show_from_tray(&mut self) {
        self.hidden_in_tray = false;
        self.dirty = true;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.render_now();
    }

    fn toggle_tray_visibility(&mut self) {
        let is_fg = unsafe { GetForegroundWindow() == self.hwnd };
        if self.hidden_in_tray || !is_fg {
            self.show_from_tray();
        } else {
            self.hide_to_tray();
        }
    }

    fn capture_active_window_now(&mut self) {
        let my_pid = std::process::id();
        if let Some(target) = foreground_capturable_window(my_pid) {
            self.show_from_tray();
            self.start_window_capture(target);
        } else {
            self.show_from_tray();
            self.open_window_picker();
            self.set_toast("No active external window found — pick one or press F1–F4");
        }
    }

    fn request_true_exit(&mut self) {
        self.close_to_tray = false;
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    unsafe fn apply_dwm_chrome(&self) {
        DARK_CHROME.store(self.dark, Ordering::Relaxed);
        let dark_val: BOOL = if self.dark { BOOL(1) } else { BOOL(0) };
        let _ = DwmSetWindowAttribute(
            self.hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
        let corner: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            self.hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DrawMenuBar(self.hwnd);
        let _ = RedrawWindow(
            Some(self.hwnd),
            None,
            None,
            RDW_FRAME | RDW_INVALIDATE,
        );
    }

    unsafe fn update_window_title(&self) {
        let title = format!("Marey — {} · {}", self.source.display_label(), self.lens.title());
        let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        NotifyWinEvent(EVENT_OBJECT_NAMECHANGE, self.hwnd, OBJID_CLIENT.0, CHILDID_SELF as i32);
    }

    fn current_layout(&self) -> Layout {
        let (dw, dh) = self.renderer.dip_size();
        let win_start = self.report.witness.cue_start.saturating_sub(9);
        let rel_start = self.report.witness.cue_start.saturating_sub(win_start);
        Layout::compute(dw, dh, rel_start, self.report.witness.total_cue_ticks(), 24)
    }

    fn snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            roi_center: self.roi_center,
            witness_cue_start: self.report.witness.cue_start,
            witness_hold_ticks: self.witness_hold_ticks,
            stride: self.stride,
            focus_idx: self.focus_idx,
            lens: self.lens,
        }
    }

    fn push_undo(&mut self) {
        let snap = self.snapshot();
        if self.undo_stack.last() != Some(&snap) {
            self.undo_stack.push(snap);
            if self.undo_stack.len() > 64 {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
        }
    }

    fn apply_snapshot(&mut self, snap: UndoSnapshot) {
        let roi_changed = self.roi_center != snap.roi_center;
        self.roi_center = snap.roi_center;
        self.witness_cue_override = Some(snap.witness_cue_start);
        self.witness_hold_ticks = snap.witness_hold_ticks;
        self.stride = snap.stride;
        self.focus_idx = snap.focus_idx.min(self.frames.len().saturating_sub(1));
        self.lens = snap.lens;
        if roi_changed {
            self.reanalyze();
        } else {
            self.report.witness = recompute_witness(
                &self.frames,
                &self.report,
                snap.witness_cue_start,
                self.witness_hold_ticks,
            );
        }
        self.bump_plate();
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo_stack.pop() {
            let cur = self.snapshot();
            self.redo_stack.push(cur);
            self.apply_snapshot(prev);
            self.set_toast("Undid last adjustment");
            self.audio.trigger(TactileCue::VernierTick);
        } else {
            self.set_toast("Nothing to undo");
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            let cur = self.snapshot();
            self.undo_stack.push(cur);
            self.apply_snapshot(next);
            self.set_toast("Redid adjustment");
            self.audio.trigger(TactileCue::VernierTick);
        } else {
            self.set_toast("Nothing to redo");
        }
    }

    fn reset_roi(&mut self) {
        if self.roi_center.is_some() {
            self.push_undo();
            self.roi_center = None;
            self.reanalyze();
            self.set_toast("Tracker reset to auto-detect");
            self.audio.trigger(TactileCue::VernierTick);
        }
    }

    unsafe fn sync_renderer_size(&mut self, dpi_override: Option<u32>) {
        let mut cr = RECT::default();
        let _ = GetClientRect(self.hwnd, &mut cr);
        let dpi = dpi_override.unwrap_or_else(|| GetDpiForWindow(self.hwnd));
        let _ = self.renderer.resize(
            (cr.right - cr.left).max(64) as u32,
            (cr.bottom - cr.top).max(64) as u32,
            dpi,
        );
    }

    fn bump_plate(&mut self) {
        self.plate_revision = self.plate_revision.wrapping_add(1);
        self.dirty = true;
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_millis(2400)));
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_TOAST, 2450, None);
        }
        self.dirty = true;
    }

    fn reanalyze(&mut self) {
        self.report = analyze_sequence(
            &self.frames,
            self.roi_center,
            self.witness_cue_override,
            self.witness_hold_ticks,
        );
        if !self.frames.is_empty() {
            self.focus_idx = self.focus_idx.min(self.frames.len() - 1);
        } else {
            self.focus_idx = 0;
        }
        self.bump_plate();
    }

    fn load_specimen(&mut self, kind: SpecimenKind) {
        self.window_picker_open = false;
        self.toast = None;
        self.frames = generate_specimen(kind, 560, 280);
        self.source = SourceKind::Specimen(kind);
        self.roi_center = None;
        self.witness_cue_override = None;
        self.witness_hold_ticks = 0;
        self.status = CaptureStatus::Ready;
        self.report = analyze_sequence(&self.frames, None, None, 0);
        self.focus_idx = match kind {
            SpecimenKind::SpringCard => self.report.spring.peak_frame.min(self.frames.len() - 1),
            SpecimenKind::HitConfirmFlash => self.report.witness.cue_start.min(self.frames.len() - 1),
            _ => (self.report.active_start + self.report.active_end) / 2,
        };
        self.flick_puck();
        self.audio.trigger(TactileCue::ShutterFreeze);
        self.bump_plate();
        unsafe { self.update_window_title(); }
        self.events_log.push(format!("specimen:{:?}", kind));
    }

    fn load_sequence_path(&mut self, dir: &Path) {
        self.window_picker_open = false;
        match load_image_sequence_dir(dir, 120.0) {
            Ok((frames, name)) => {
                let count = frames.len();
                let folder_name = dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&name)
                    .to_string();
                self.frames = frames;
                self.source = SourceKind::ImageSequence { dir_name: folder_name.clone(), count };
                self.roi_center = None;
                self.witness_cue_override = None;
                self.witness_hold_ticks = 0;
                self.status = CaptureStatus::Ready;
                self.report = analyze_sequence(&self.frames, None, None, 0);
                self.focus_idx = self.report.witness.cue_start.min(self.frames.len().saturating_sub(1));
                self.set_toast(format!("Loaded {} frames from {}", count, folder_name));
                self.audio.trigger(TactileCue::ShutterFreeze);
                self.bump_plate();
                unsafe { self.update_window_title(); }
            }
            Err(err) => {
                if self.frames.is_empty() {
                    self.status = CaptureStatus::Error(err);
                    self.dirty = true;
                } else {
                    self.set_toast(err);
                }
                self.audio.trigger(TactileCue::FaultPing);
            }
        }
    }

    fn clear_plate(&mut self) {
        self.frames.clear();
        self.source = SourceKind::Empty;
        self.roi_center = None;
        self.witness_cue_override = None;
        self.witness_hold_ticks = 0;
        self.status = CaptureStatus::Ready;
        self.report = analyze_sequence(&self.frames, None, None, 0);
        self.focus_idx = 0;
        self.bump_plate();
        unsafe { self.update_window_title(); }
    }

    fn open_window_picker(&mut self) {
        let my_pid = std::process::id();
        self.window_targets = enumerate_capturable_windows(my_pid);
        self.window_selected = 0;
        self.window_picker_open = true;
        self.dirty = true;
        self.events_log.push("open_window_picker".to_string());
    }

    fn start_window_capture(&mut self, target: WindowTarget) {
        self.window_picker_open = false;
        self.status = CaptureStatus::Capturing { captured: 0, target: 60 };
        self.dirty = true;
        let tx = self.capture_tx.clone();
        let hwnd_raw = self.hwnd.0 as isize;
        thread::spawn(move || {
            let res = match capture_window_burst(target.hwnd, 60, 1100, 640, 360) {
                Ok(frames) => CaptureJobResult::Success {
                    source: SourceKind::LiveWindow { title: target.title.clone(), hwnd: target.hwnd },
                    frames,
                    notice: Some(format!("Captured live window: {}", target.title)),
                },
                Err(e) => CaptureJobResult::Failed(e),
            };
            let _ = tx.send(res);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_APP_CAPTURE_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn start_screen_capture(&mut self) {
        self.window_picker_open = false;
        self.status = CaptureStatus::Capturing { captured: 0, target: 60 };
        self.dirty = true;
        let tx = self.capture_tx.clone();
        let hwnd_raw = self.hwnd.0 as isize;
        thread::spawn(move || {
            let res = match capture_screen_burst(60, 1000, 560, 280) {
                Ok((frames, label)) => CaptureJobResult::Success {
                    source: SourceKind::LiveScreen { label: label.clone() },
                    frames,
                    notice: Some(format!("Captured screen region via {}", label)),
                },
                Err(e) => CaptureJobResult::Failed(e),
            };
            let _ = tx.send(res);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_APP_CAPTURE_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn poll_capture_jobs(&mut self) {
        while let Ok(res) = self.capture_rx.try_recv() {
            match res {
                CaptureJobResult::Success { source, frames, notice } => {
                    self.frames = frames;
                    self.source = source;
                    self.roi_center = None;
                    self.witness_cue_override = None;
                    self.witness_hold_ticks = 0;
                    self.status = CaptureStatus::Ready;
                    self.report = analyze_sequence(&self.frames, None, None, 0);
                    self.focus_idx = (self.report.active_start + self.report.active_end) / 2;
                    if let Some(n) = notice {
                        self.set_toast(n);
                    }
                    self.audio.trigger(TactileCue::ShutterFreeze);
                    self.bump_plate();
                    unsafe { self.update_window_title(); }
                }
                CaptureJobResult::Failed(msg) => {
                    self.status = CaptureStatus::Notice(msg.clone());
                    self.set_toast(msg);
                    self.audio.trigger(TactileCue::FaultPing);
                    self.dirty = true;
                }
            }
        }
    }

    fn flick_puck(&mut self) {
        self.puck_target = if self.puck_target > 0.5 { 0.0 } else { 1.0 };
        if self.reduce_motion {
            self.puck_pos = self.puck_target;
            self.puck_vel = 0.0;
        }
        self.dirty = true;
    }

    fn set_lens(&mut self, lens: LensMode) {
        if self.lens != lens {
            self.push_undo();
            self.toast = None;
            self.lens = lens;
            self.audio.trigger(TactileCue::VernierTick);
            self.bump_plate();
            unsafe { self.update_window_title(); }
            self.events_log.push(format!("lens:{:?}", lens));
        }
    }

    fn toggle_theme(&mut self) {
        self.dark = !self.dark;
        unsafe { self.apply_dwm_chrome(); }
        self.dirty = true;
        self.events_log.push(format!("theme:{}", if self.dark { "dark" } else { "light" }));
    }

    fn toggle_mute(&mut self) {
        let next = !self.audio.is_muted();
        self.audio.set_muted(next);
        self.set_toast(if next { "Shutter audio muted" } else { "Shutter audio enabled" });
        self.dirty = true;
    }

    fn copy_snippet(&mut self) {
        if self.frames.is_empty() || self.report.recommended_model == ModelKind::LowDisplacement {
            self.set_toast("No spatial motion curve to copy — load a moving capture");
            self.audio.trigger(TactileCue::FaultPing);
            return;
        }
        let snippet = format_code_snippet(&self.report, self.code_format);
        match write_clipboard_text(&snippet) {
            Ok(()) => {
                self.set_toast(format!("Copied {} snippet to clipboard", self.code_format.label()));
                self.audio.trigger(TactileCue::WitnessCaught);
            }
            Err(e) => {
                self.set_toast(format!("Clipboard failed: {}", e));
                self.audio.trigger(TactileCue::FaultPing);
            }
        }
    }

    fn export_proof_sheet_to(&mut self, path: PathBuf) {
        // Render fresh frame and read back between EndDraw and Present (valid under FLIP_DISCARD).
        self.pending_snapshot_path = Some(path.clone());
        match self.render_frame() {
            Ok(()) => {
                self.set_toast(format!(
                    "Exported proof sheet: {}",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("PNG")
                ));
                self.audio.trigger(TactileCue::ShutterFreeze);
            }
            Err(e) => self.set_toast(format!("Export failed: {}", e)),
        }
    }

    fn toggle_fullscreen(&mut self) {
        unsafe {
            if !self.fullscreen {
                let _ = GetWindowPlacement(self.hwnd, &mut self.saved_placement);
                self.saved_style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
                let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    SetWindowLongW(self.hwnd, GWL_STYLE, (self.saved_style & !WS_OVERLAPPEDWINDOW.0) as i32);
                    let r = mi.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                    );
                    self.sync_renderer_size(None);
                    self.fullscreen = true;
                }
            } else {
                SetWindowLongW(self.hwnd, GWL_STYLE, self.saved_style as i32);
                let _ = SetWindowPlacement(self.hwnd, &self.saved_placement);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
                self.sync_renderer_size(None);
                self.fullscreen = false;
            }
        }
        self.dirty = true;
    }

    fn step_physics_and_timers(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.05);
        self.last_tick = now;

        if let Some((_, expiry)) = &self.toast {
            if now >= *expiry {
                self.toast = None;
                unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_TOAST); }
                self.dirty = true;
            }
        }

        if !self.reduce_motion && self.drag != DragMode::DragPuck {
            let k = (self.report.spring.stiffness as f32).clamp(40.0, 900.0);
            let c = (self.report.spring.damping as f32).clamp(4.0, 80.0);
            let disp = self.puck_pos - self.puck_target;
            if disp.abs() > 0.0006 || self.puck_vel.abs() > 0.002 {
                // Sub-stepped semi-implicit Euler for unconditional 120Hz stability
                let sub = 4;
                let h = dt / (sub as f32);
                for _ in 0..sub {
                    let acc = -k * (self.puck_pos - self.puck_target) - c * self.puck_vel;
                    self.puck_vel += acc * h;
                    self.puck_pos += self.puck_vel * h;
                }
                self.dirty = true;
            } else if disp != 0.0 || self.puck_vel != 0.0 {
                self.puck_pos = self.puck_target;
                self.puck_vel = 0.0;
                self.dirty = true;
            }
        }
    }

    fn is_animating(&self) -> bool {
        if self.hidden_in_tray || self.reduce_motion || self.drag == DragMode::DragPuck {
            return false;
        }
        (self.puck_pos - self.puck_target).abs() > 0.0006 || self.puck_vel.abs() > 0.002
    }

    fn render_frame(&mut self) -> Result<()> {
        let layout = self.current_layout();
        let toast_str = self.toast.as_ref().map(|(s, _)| s.as_str());
        let st = RenderState {
            dark: self.dark,
            reduce_motion: self.reduce_motion,
            muted: self.audio.is_muted(),
            audio_label: self.audio.backend_label(),
            source: &self.source,
            lens: self.lens,
            code_format: self.code_format,
            frames: &self.frames,
            report: &self.report,
            focus_idx: self.focus_idx,
            stride: self.stride,
            time_shear: self.time_shear,
            puck_pos: self.puck_pos,
            puck_target: self.puck_target,
            status: &self.status,
            toast_msg: toast_str,
            focus_ring_idx: self.focus_ring_idx,
            window_picker_open: self.window_picker_open,
            window_targets: &self.window_targets,
            window_selected: self.window_selected,
            plate_revision: self.plate_revision,
        };
        let cap = self.pending_snapshot_path.take();
        let sync = if self.present_no_vsync { 0 } else { 1 };
        self.dirty = false;
        unsafe {
            let _ = self.renderer.draw(&st, &layout, sync, cap.as_deref())?;
            self.frames_presented += 1;
        }
        Ok(())
    }

    fn render_now(&mut self) {
        let _ = self.render_frame();
    }

    fn handle_key(&mut self, vk: u16) {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
        let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };

        // Modal keyboard handling first
        if self.window_picker_open {
            match VIRTUAL_KEY(vk) {
                VK_ESCAPE => {
                    self.window_picker_open = false;
                    self.dirty = true;
                }
                VK_UP => {
                    self.window_selected = self.window_selected.saturating_sub(1);
                    self.dirty = true;
                }
                VK_DOWN => {
                    if !self.window_targets.is_empty() {
                        self.window_selected = (self.window_selected + 1).min(self.window_targets.len().min(8) - 1);
                        self.dirty = true;
                    }
                }
                VK_RETURN => {
                    if let Some(t) = self.window_targets.get(self.window_selected).cloned() {
                        self.start_window_capture(t);
                    }
                }
                _ if vk == 0x52 => {
                    // 'R' refreshes window list live
                    self.window_targets = enumerate_capturable_windows(std::process::id());
                    self.window_selected = 0;
                    self.dirty = true;
                }
                _ => {}
            }
            return;
        }

        if ctrl {
            match vk {
                0x43 => self.copy_snippet(),                                     // Ctrl+C
                0x4F => self.pending_dialog = Some(PendingDialog::OpenSequence), // Ctrl+O
                0x51 => self.request_true_exit(),                                // Ctrl+Q (true quit)
                0x53 => self.pending_dialog = Some(PendingDialog::ExportPng),    // Ctrl+S
                0x5A => self.undo(),                                             // Ctrl+Z
                0x59 => self.redo(),                                             // Ctrl+Y
                _ => {}
            }
            return;
        }

        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => {
                if self.close_to_tray {
                    self.hide_to_tray();
                } else {
                    self.request_true_exit();
                }
            }
            VK_TAB => {
                let count = 13usize;
                self.focus_ring_idx = Some(match self.focus_ring_idx {
                    None => 0,
                    Some(i) if shift => (i + count - 1) % count,
                    Some(i) => (i + 1) % count,
                });
                self.dirty = true;
            }
            VK_RETURN => {
                if let Some(idx) = self.focus_ring_idx {
                    self.activate_focused_control(idx);
                }
            }
            VK_SPACE => {
                self.flick_puck();
                self.audio.trigger(TactileCue::VernierTick);
                self.events_log.push("space:flick".to_string());
            }
            VK_F1 => self.load_specimen(SpecimenKind::SpringCard),
            VK_F2 => self.load_specimen(SpecimenKind::BezierDrawer),
            VK_F3 => self.load_specimen(SpecimenKind::JankyScroll),
            VK_F4 => self.load_specimen(SpecimenKind::HitConfirmFlash),
            VK_F11 => self.toggle_fullscreen(),
            VK_LEFT => {
                if self.lens == LensMode::FourWitnesses {
                    if self.witness_hold_ticks > 0 {
                        self.push_undo();
                        self.witness_hold_ticks -= 1;
                        self.report.witness = recompute_witness(
                            &self.frames,
                            &self.report,
                            self.report.witness.cue_start,
                            self.witness_hold_ticks,
                        );
                        self.audio.trigger(TactileCue::VernierTick);
                        self.dirty = true;
                    }
                } else if !self.frames.is_empty() {
                    self.focus_idx = self.focus_idx.saturating_sub(1);
                    self.audio.trigger(TactileCue::VernierTick);
                    self.bump_plate();
                }
            }
            VK_RIGHT => {
                if self.lens == LensMode::FourWitnesses {
                    if self.witness_hold_ticks < 8 {
                        self.push_undo();
                        self.witness_hold_ticks += 1;
                        self.report.witness = recompute_witness(
                            &self.frames,
                            &self.report,
                            self.report.witness.cue_start,
                            self.witness_hold_ticks,
                        );
                        let cue = if self.report.witness.caught_count == self.report.witness.active_phases {
                            TactileCue::WitnessCaught
                        } else {
                            TactileCue::VernierTick
                        };
                        self.audio.trigger(cue);
                        self.dirty = true;
                    }
                } else if !self.frames.is_empty() {
                    self.focus_idx = (self.focus_idx + 1).min(self.frames.len() - 1);
                    self.audio.trigger(TactileCue::VernierTick);
                    self.bump_plate();
                }
            }
            VK_OEM_4 => {
                // '[' shift witness cue left
                if !self.frames.is_empty() {
                    self.push_undo();
                    let next = self.report.witness.cue_start.saturating_sub(1);
                    self.witness_cue_override = Some(next);
                    self.report.witness = recompute_witness(&self.frames, &self.report, next, self.witness_hold_ticks);
                    self.audio.trigger(TactileCue::VernierTick);
                    self.bump_plate();
                }
            }
            VK_OEM_6 => {
                // ']' shift witness cue right
                if !self.frames.is_empty() {
                    self.push_undo();
                    let next = (self.report.witness.cue_start + 1).min(self.frames.len() - 1);
                    self.witness_cue_override = Some(next);
                    self.report.witness = recompute_witness(&self.frames, &self.report, next, self.witness_hold_ticks);
                    self.audio.trigger(TactileCue::VernierTick);
                    self.bump_plate();
                }
            }
            VK_OEM_PLUS | VK_ADD => {
                self.push_undo();
                self.stride = (self.stride + 1).min(8);
                self.bump_plate();
            }
            VK_OEM_MINUS | VK_SUBTRACT => {
                self.push_undo();
                self.stride = self.stride.saturating_sub(1).max(1);
                self.bump_plate();
            }
            _ => match vk {
                0x31 => self.set_lens(LensMode::Chronophoto),   // '1'
                0x32 => self.set_lens(LensMode::MotionHeat),    // '2'
                0x33 => self.set_lens(LensMode::FourWitnesses), // '3'
                0x54 => self.toggle_theme(),                    // 'T'
                0x4D => self.toggle_mute(),                     // 'M'
                0x53 => {
                    self.time_shear = !self.time_shear;
                    self.bump_plate();
                } // 'S'
                0x50 => self.flick_puck(),                      // 'P'
                0x46 => {
                    self.code_format = self.code_format.next();
                    self.dirty = true;
                } // 'F'
                0x57 => self.open_window_picker(),              // 'W'
                0x52 => self.start_screen_capture(),            // 'R'
                0x41 => self.reset_roi(),                       // 'A'
                _ => {}
            },
        }
    }

    fn activate_focused_control(&mut self, idx: usize) {
        match idx {
            0 => {
                let next = match self.source {
                    SourceKind::Specimen(k) => k.next(),
                    _ => SpecimenKind::SpringCard,
                };
                self.load_specimen(next);
            }
            1 => self.open_window_picker(),
            2 => self.start_screen_capture(),
            3 => self.pending_dialog = Some(PendingDialog::OpenSequence),
            4 => self.set_lens(LensMode::Chronophoto),
            5 => self.set_lens(LensMode::MotionHeat),
            6 => self.set_lens(LensMode::FourWitnesses),
            7 => self.toggle_theme(),
            8 => self.toggle_mute(),
            9 => self.pending_dialog = Some(PendingDialog::ExportPng),
            10 => self.flick_puck(),
            11 => self.copy_snippet(),
            12 => self.set_lens(LensMode::FourWitnesses),
            _ => {}
        }
    }

    fn handle_menu(&mut self, cmd: usize) {
        match cmd {
            CMD_FILE_OPEN_SEQ => self.pending_dialog = Some(PendingDialog::OpenSequence),
            CMD_FILE_EXPORT_PNG => self.pending_dialog = Some(PendingDialog::ExportPng),
            CMD_FILE_CLEAR => self.clear_plate(),
            CMD_FILE_HIDE_TRAY => self.hide_to_tray(),
            CMD_FILE_EXIT => self.request_true_exit(),
            CMD_TRAY_OPEN => self.show_from_tray(),
            CMD_CAP_WINDOW => {
                self.show_from_tray();
                self.open_window_picker();
            }
            CMD_CAP_ACTIVE_WIN => self.capture_active_window_now(),
            CMD_CAP_SCREEN => {
                self.show_from_tray();
                self.start_screen_capture();
            }
            CMD_SPEC_1 => self.load_specimen(SpecimenKind::SpringCard),
            CMD_SPEC_2 => self.load_specimen(SpecimenKind::BezierDrawer),
            CMD_SPEC_3 => self.load_specimen(SpecimenKind::JankyScroll),
            CMD_SPEC_4 => self.load_specimen(SpecimenKind::HitConfirmFlash),
            CMD_EDIT_COPY => self.copy_snippet(),
            CMD_EDIT_CYCLE_FMT => {
                self.code_format = self.code_format.next();
                self.dirty = true;
            }
            CMD_EDIT_RESET_ROI => self.reset_roi(),
            CMD_EDIT_UNDO => self.undo(),
            CMD_EDIT_REDO => self.redo(),
            CMD_LENS_CHRONO => self.set_lens(LensMode::Chronophoto),
            CMD_LENS_HEAT => self.set_lens(LensMode::MotionHeat),
            CMD_LENS_WITNESS => self.set_lens(LensMode::FourWitnesses),
            CMD_LENS_SHEAR => {
                self.time_shear = !self.time_shear;
                self.bump_plate();
            }
            CMD_LENS_STRIDE_UP => {
                self.push_undo();
                self.stride = (self.stride + 1).min(8);
                self.bump_plate();
            }
            CMD_LENS_STRIDE_DN => {
                self.push_undo();
                self.stride = self.stride.saturating_sub(1).max(1);
                self.bump_plate();
            }
            CMD_VIEW_THEME => self.toggle_theme(),
            CMD_VIEW_MUTE => self.toggle_mute(),
            CMD_VIEW_REDUCE_MOTION => {
                self.reduce_motion = !self.reduce_motion;
                if self.reduce_motion {
                    self.puck_pos = self.puck_target;
                    self.puck_vel = 0.0;
                }
                self.set_toast(if self.reduce_motion { "Reduce Motion ON" } else { "Reduce Motion OFF" });
                self.dirty = true;
            }
            CMD_VIEW_FULLSCREEN => self.toggle_fullscreen(),
            CMD_VIEW_AUTOSTART => self.toggle_autostart(),
            _ => {}
        }
    }

    fn handle_mouse_down(&mut self, px: i32, py: i32) {
        let x = px as f32 * 96.0 / self.renderer.dpi;
        let y = py as f32 * 96.0 / self.renderer.dpi;
        self.focus_ring_idx = None;
        let layout = self.current_layout();

        if self.window_picker_open {
            if hit(layout.modal_refresh_btn, x, y) {
                self.window_targets = enumerate_capturable_windows(std::process::id());
                self.window_selected = 0;
                self.dirty = true;
                return;
            }
            if self.window_targets.is_empty() && hit(layout.modal_example_btn, x, y) {
                self.load_specimen(SpecimenKind::SpringCard);
                return;
            }
            if hit(layout.modal_close_btn, x, y) || !hit(layout.modal_rect, x, y) {
                self.window_picker_open = false;
                self.dirty = true;
                return;
            }
            for (i, row) in layout.modal_rows.iter().enumerate() {
                if hit(*row, x, y) {
                    if let Some(target) = self.window_targets.get(i).cloned() {
                        self.start_window_capture(target);
                    }
                    return;
                }
            }
            return;
        }

        // Top bar controls
        if hit(layout.source_btn, x, y) {
            let next = match self.source {
                SourceKind::Specimen(k) => k.next(),
                _ => SpecimenKind::SpringCard,
            };
            self.load_specimen(next);
            return;
        }
        if hit(layout.win_btn, x, y) { self.open_window_picker(); return; }
        if hit(layout.screen_btn, x, y) { self.start_screen_capture(); return; }
        if hit(layout.seq_btn, x, y) { self.pending_dialog = Some(PendingDialog::OpenSequence); return; }
        if hit(layout.lens_btns[0], x, y) { self.set_lens(LensMode::Chronophoto); return; }
        if hit(layout.lens_btns[1], x, y) { self.set_lens(LensMode::MotionHeat); return; }
        if hit(layout.lens_btns[2], x, y) { self.set_lens(LensMode::FourWitnesses); return; }
        if hit(layout.theme_btn, x, y) { self.toggle_theme(); return; }
        if hit(layout.mute_btn, x, y) { self.toggle_mute(); return; }
        if hit(layout.export_btn, x, y) { self.pending_dialog = Some(PendingDialog::ExportPng); return; }
        if hit(layout.witness_badge_btn, x, y) { self.set_lens(LensMode::FourWitnesses); return; }

        // Code format pills & Copy button
        for (i, b) in layout.fmt_btns.iter().enumerate() {
            if hit(*b, x, y) {
                self.code_format = CodeFormat::ALL[i];
                self.audio.trigger(TactileCue::VernierTick);
                self.dirty = true;
                return;
            }
        }
        if hit(layout.copy_btn, x, y) {
            self.copy_snippet();
            return;
        }

        // Live spring test puck rail (drag or click to interrupt mid-flight!)
        if hit(layout.puck_rail_rect, x, y) {
            self.drag = DragMode::DragPuck;
            self.update_drag(x, y);
            unsafe { SetCapture(self.hwnd); }
            return;
        }

        // Bottom Cadence Ruler scrubbing
        if hit(layout.ruler_rect, x, y) {
            self.drag = DragMode::ScrubRuler;
            self.update_drag(x, y);
            unsafe { SetCapture(self.hwnd); }
            return;
        }

        // Displacement Curve scrubbing
        if hit(layout.curve_rect, x, y) {
            self.drag = DragMode::ScrubCurve;
            self.update_drag(x, y);
            unsafe { SetCapture(self.hwnd); }
            return;
        }

        // Actionable recovery buttons on Empty / Error optical plate
        if self.frames.is_empty() && !matches!(self.status, CaptureStatus::Capturing { .. }) {
            if hit(layout.plate_primary_btn, x, y) {
                self.load_specimen(SpecimenKind::SpringCard);
                return;
            }
            if hit(layout.plate_secondary_btn, x, y) {
                self.pending_dialog = Some(PendingDialog::OpenSequence);
                return;
            }
        }

        // Lens-specific controls inside optical aperture
        if self.lens == LensMode::FourWitnesses {
            if hit(layout.witness_handle_rect, x, y) || hit(layout.witness_strip_rect, x, y) {
                self.push_undo();
                self.drag = DragMode::DragWitnessHold;
                self.update_drag(x, y);
                unsafe { SetCapture(self.hwnd); }
            }
        } else {
            if hit(layout.stride_minus_btn, x, y) {
                self.push_undo();
                self.stride = self.stride.saturating_sub(1).max(1);
                self.audio.trigger(TactileCue::VernierTick);
                self.bump_plate();
                return;
            }
            if hit(layout.stride_plus_btn, x, y) {
                self.push_undo();
                self.stride = (self.stride + 1).min(8);
                self.audio.trigger(TactileCue::VernierTick);
                self.bump_plate();
                return;
            }
            if hit(layout.shear_btn, x, y) {
                self.time_shear = !self.time_shear;
                self.audio.trigger(TactileCue::VernierTick);
                self.bump_plate();
                return;
            }
            // Click directly on the optical plate to retarget pixel tracker ROI!
            if hit(layout.plate_img_rect, x, y) && !self.frames.is_empty() {
                let bw = self.frames[0].width as f32;
                let bh = self.frames[0].height as f32;
                let dst = fit_aspect(layout.plate_img_rect, bw, bh);
                if hit(dst, x, y) {
                    let rx = ((x - dst.left) / (dst.right - dst.left).max(1.0) * bw).clamp(0.0, bw - 1.0);
                    let ry = ((y - dst.top) / (dst.bottom - dst.top).max(1.0) * bh).clamp(0.0, bh - 1.0);
                    self.push_undo();
                    self.roi_center = Some((rx, ry));
                    self.reanalyze();
                    if self.report.recommended_model == ModelKind::LowDisplacement {
                        self.set_toast("Low contrast at target — click moving UI or press [A] Auto-Track");
                    } else {
                        self.set_toast(format!("Tracking ({:.0}, {:.0}) · press [A] for Auto-Track", rx, ry));
                    }
                    self.audio.trigger(TactileCue::VernierTick);
                }
            }
        }
    }

    fn update_drag(&mut self, x: f32, _y: f32) {
        let layout = self.current_layout();
        match self.drag {
            DragMode::ScrubRuler if !self.frames.is_empty() => {
                let x0 = layout.ruler_rect.left + 14.0;
                let x1 = layout.ruler_rect.right - 14.0;
                let frac = ((x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 0.9999);
                let idx = (frac * self.frames.len() as f32) as usize;
                if idx != self.focus_idx {
                    self.focus_idx = idx.min(self.frames.len() - 1);
                    self.bump_plate();
                }
            }
            DragMode::ScrubCurve if !self.frames.is_empty() => {
                let x0 = layout.curve_rect.left + 32.0;
                let x1 = layout.curve_rect.right - 8.0;
                let frac = ((x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0);
                let span = self.report.active_end.saturating_sub(self.report.active_start);
                let idx = self.report.active_start + (frac * span as f32).round() as usize;
                let idx = idx.min(self.frames.len() - 1);
                if idx != self.focus_idx {
                    self.focus_idx = idx;
                    self.bump_plate();
                }
            }
            DragMode::DragPuck => {
                let x0 = layout.puck_rail_rect.left + 20.0;
                let x1 = layout.puck_rail_rect.right - 20.0;
                let norm = ((x - x0) / (x1 - x0).max(1.0)).clamp(0.0, 1.0);
                self.puck_pos = norm;
                self.puck_vel = 0.0;
                self.dirty = true;
            }
            DragMode::DragWitnessHold if !self.frames.is_empty() => {
                let strip = layout.witness_strip_rect;
                let cell_w = (strip.right - strip.left) / 24.0;
                let win_start = self.report.witness.cue_start.saturating_sub(9);
                let cue_rel = self.report.witness.cue_start.saturating_sub(win_start);
                let cursor_cell = ((x - strip.left) / cell_w).round().max(0.0) as usize;
                let total_desired = cursor_cell.saturating_sub(cue_rel).clamp(1, 9);
                let hold = total_desired.saturating_sub(self.report.witness.base_cue_ticks).min(8);
                if hold != self.witness_hold_ticks {
                    self.witness_hold_ticks = hold;
                    self.report.witness = recompute_witness(
                        &self.frames,
                        &self.report,
                        self.report.witness.cue_start,
                        self.witness_hold_ticks,
                    );
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn handle_mouse_up(&mut self) {
        if self.drag == DragMode::DragPuck {
            self.puck_target = if self.puck_pos < 0.5 { 1.0 } else { 0.0 };
            if self.reduce_motion {
                self.puck_pos = self.puck_target;
            }
            self.audio.trigger(TactileCue::VernierTick);
        }
        if self.drag != DragMode::None {
            self.drag = DragMode::None;
            unsafe { let _ = ReleaseCapture(); }
            self.dirty = true;
        }
    }

    fn handle_wheel(&mut self, delta: i16) {
        if self.frames.is_empty() {
            return;
        }
        if delta > 0 {
            self.focus_idx = (self.focus_idx + 1).min(self.frames.len() - 1);
        } else {
            self.focus_idx = self.focus_idx.saturating_sub(1);
        }
        self.audio.trigger(TactileCue::VernierTick);
        self.bump_plate();
    }

    fn write_smoke_telemetry(&self) {
        if let Some(ref path) = self.smoke_json_path {
            let doc = serde_json::json!({
                "adapter": self.renderer.adapter_name,
                "size_px": [self.renderer.width_px, self.renderer.height_px],
                "dpi": self.renderer.dpi,
                "dark": self.dark,
                "reduce_motion": self.reduce_motion,
                "source": self.source.display_label(),
                "lens": self.lens.title(),
                "frames_loaded": self.frames.len(),
                "frames_presented": self.frames_presented,
                "focus_idx": self.focus_idx,
                "recommended_model": self.report.recommended_model.label(),
                "spring_k": self.report.spring.stiffness,
                "spring_c": self.report.spring.damping,
                "spring_r2": self.report.spring.r_squared,
                "dropped_count": self.report.dropped_count,
                "duplicate_count": self.report.duplicate_count,
                "witness_caught": self.report.witness.caught_count,
                "witness_phases": self.report.witness.active_phases,
                "events": self.events_log,
            });
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, serde_json::to_string_pretty(&doc).unwrap_or_default());
        }
    }
}

unsafe fn build_menu_bar() -> Result<HMENU> {
    let menubar = CreateMenu()?;

    let file_m = CreatePopupMenu()?;
    AppendMenuW(file_m, MF_STRING, CMD_FILE_OPEN_SEQ, w!("&Open PNG Sequence Folder...\tCtrl+O"))?;
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXPORT_PNG, w!("&Export Proof Sheet PNG...\tCtrl+S"))?;
    AppendMenuW(file_m, MF_SEPARATOR, 0, PCWSTR::null())?;
    AppendMenuW(file_m, MF_STRING, CMD_FILE_CLEAR, w!("&Clear Optical Plate"))?;
    AppendMenuW(file_m, MF_STRING, CMD_FILE_HIDE_TRAY, w!("&Hide to Tray\tEsc"))?;
    AppendMenuW(file_m, MF_STRING, CMD_FILE_EXIT, w!("E&xit Marey\tCtrl+Q"))?;
    AppendMenuW(menubar, MF_POPUP, file_m.0 as usize, w!("&File"))?;

    let cap_m = CreatePopupMenu()?;
    AppendMenuW(cap_m, MF_STRING, CMD_CAP_WINDOW, w!("Capture Live &Window...\tW"))?;
    AppendMenuW(cap_m, MF_STRING, CMD_CAP_ACTIVE_WIN, w!("Capture &Active Window\tCtrl+Alt+Shift+W"))?;
    AppendMenuW(cap_m, MF_STRING, CMD_CAP_SCREEN, w!("Capture &Screen Region\tR"))?;
    AppendMenuW(cap_m, MF_SEPARATOR, 0, PCWSTR::null())?;
    AppendMenuW(cap_m, MF_STRING, CMD_SPEC_1, w!("Specimen 01: Spring Card\tF1"))?;
    AppendMenuW(cap_m, MF_STRING, CMD_SPEC_2, w!("Specimen 02: Bezier Drawer\tF2"))?;
    AppendMenuW(cap_m, MF_STRING, CMD_SPEC_3, w!("Specimen 03: Janky Detent\tF3"))?;
    AppendMenuW(cap_m, MF_STRING, CMD_SPEC_4, w!("Specimen 04: 1-Tick Confirm Flash\tF4"))?;
    AppendMenuW(menubar, MF_POPUP, cap_m.0 as usize, w!("&Capture"))?;

    let edit_m = CreatePopupMenu()?;
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_COPY, w!("&Copy Extracted Code\tCtrl+C"))?;
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_CYCLE_FMT, w!("Cycle Code &Format\tF"))?;
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_RESET_ROI, w!("&Reset Tracker to Auto-Detect\tA"))?;
    AppendMenuW(edit_m, MF_SEPARATOR, 0, PCWSTR::null())?;
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_UNDO, w!("&Undo\tCtrl+Z"))?;
    AppendMenuW(edit_m, MF_STRING, CMD_EDIT_REDO, w!("&Redo\tCtrl+Y"))?;
    AppendMenuW(menubar, MF_POPUP, edit_m.0 as usize, w!("&Edit"))?;

    let lens_m = CreatePopupMenu()?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_CHRONO, w!("1 · &Chronophotograph\t1"))?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_HEAT, w!("2 · Motion &Heat\t2"))?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_WITNESS, w!("3 · 30fps &Proof\t3"))?;
    AppendMenuW(lens_m, MF_SEPARATOR, 0, PCWSTR::null())?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_SHEAR, w!("Toggle Time &Shear\tS"))?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_STRIDE_UP, w!("Increase Exposure Stride\t+"))?;
    AppendMenuW(lens_m, MF_STRING, CMD_LENS_STRIDE_DN, w!("Decrease Exposure Stride\t-"))?;
    AppendMenuW(menubar, MF_POPUP, lens_m.0 as usize, w!("&Lens"))?;

    let view_m = CreatePopupMenu()?;
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_THEME, w!("Toggle Light / Dark &Theme\tT"))?;
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_MUTE, w!("Toggle Shutter &Audio\tM"))?;
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_REDUCE_MOTION, w!("Toggle &Reduce Motion"))?;
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_FULLSCREEN, w!("&Full Screen\tF11"))?;
    AppendMenuW(view_m, MF_SEPARATOR, 0, PCWSTR::null())?;
    AppendMenuW(view_m, MF_STRING, CMD_VIEW_AUTOSTART, w!("Start with &Windows (in Tray)"))?;
    AppendMenuW(menubar, MF_POPUP, view_m.0 as usize, w!("&View"))?;

    Ok(menubar)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_UAHDRAWMENU => {
            if DARK_CHROME.load(Ordering::Relaxed) {
                let udm = lparam.0 as *const UahMenu;
                if !udm.is_null() {
                    paint_dark_menu_bar_bg(hwnd, (*udm).hdc);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_UAHDRAWMENUITEM => {
            if DARK_CHROME.load(Ordering::Relaxed) {
                let udmi = lparam.0 as *const UahDrawMenuItem;
                if !udmi.is_null() && udmi.is_aligned() {
                    paint_dark_menu_item(hwnd, udmi);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCPAINT | WM_NCACTIVATE => {
            let res = DefWindowProcW(hwnd, msg, wparam, lparam);
            if DARK_CHROME.load(Ordering::Relaxed) {
                paint_dark_menu_bottom_seam(hwnd);
            }
            res
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TOAST {
                let _ = KillTimer(Some(hwnd), TIMER_TOAST);
                APP_CELL.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(app) = guard.as_mut() {
                            app.toast = None;
                            app.dirty = true;
                            app.render_now();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        let dx = x as f32 * 96.0 / app.renderer.dpi;
                        let dy = y as f32 * 96.0 / app.renderer.dpi;
                        let layout = app.current_layout();
                        if !app.window_picker_open
                            && app.lens != LensMode::FourWitnesses
                            && hit(layout.plate_img_rect, dx, dy)
                        {
                            app.reset_roi();
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_EXPORT_PROOF => {
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        if let Some(ref dir) = app.capture_dir {
                            let out = dir.join("exported_proof_sheet.png");
                            app.export_proof_sheet_to(out);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = lparam.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                (*mmi).ptMinTrackSize.x = 780;
                (*mmi).ptMinTrackSize.y = 540;
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            if w > 0 && h > 0 {
                APP_CELL.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(app) = guard.as_mut() {
                            let dpi = GetDpiForWindow(hwnd);
                            let _ = app.renderer.resize(w, h, dpi);
                            app.dirty = true;
                            app.render_now();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xffff) as u32;
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        app.sync_renderer_size(Some(dpi));
                        app.dirty = true;
                    }
                }
            });
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xffff;
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.handle_menu(cmd);
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.handle_key((wparam.0 & 0xffff) as u16);
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.handle_mouse_down(x, y);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    if app.drag != DragMode::None {
                        let dx = x as f32 * 96.0 / app.renderer.dpi;
                        let dy = y as f32 * 96.0 / app.renderer.dpi;
                        app.update_drag(dx, dy);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.handle_mouse_up();
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16;
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    app.handle_wheel(delta);
                }
            });
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let mut buf = vec![0u16; 1024];
            let len = DragQueryFileW(hdrop, 0, Some(&mut buf));
            DragFinish(hdrop);
            if len > 0 {
                let path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
                let dir = if path.is_dir() {
                    path
                } else {
                    path.parent().map(|p| p.to_path_buf()).unwrap_or(path)
                };
                APP_CELL.with(|cell| {
                    if let Some(app) = cell.borrow_mut().as_mut() {
                        app.load_sequence_path(&dir);
                    }
                });
            }
            LRESULT(0)
        }
        WM_APP_CAPTURE_DONE => {
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        app.poll_capture_jobs();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_SNAPSHOT => {
            let slot = wparam.0;
            APP_CELL.with(|cell| {
                if let Some(app) = cell.borrow_mut().as_mut() {
                    if let Some(ref dir) = app.capture_dir {
                        app.pending_snapshot_path = Some(dir.join(format!("snap_{:02}.png", slot)));
                        app.dirty = true;
                        app.render_now();
                    }
                }
            });
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        app.dirty = true;
                        app.render_now();
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_APP_ACTIVATE => {
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        app.show_from_tray();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let evt = (lparam.0 & 0xffff) as u32;
            match evt {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    APP_CELL.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(app) = guard.as_mut() {
                                app.show_from_tray();
                            }
                        }
                    });
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    APP_CELL.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(app) = guard.as_mut() {
                                app.pending_dialog = Some(PendingDialog::TrayMenu);
                            }
                        }
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        match wparam.0 as i32 {
                            HOTKEY_SHOW_TOGGLE => app.toggle_tray_visibility(),
                            HOTKEY_CAPTURE_ACTIVE => app.capture_active_window_now(),
                            _ => {}
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let hide = APP_CELL.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        if app.close_to_tray {
                            app.hide_to_tray();
                            return true;
                        }
                        app.write_smoke_telemetry();
                        app.remove_tray_icon();
                    }
                }
                false
            });
            if !hide {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_SHOW_TOGGLE);
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_CAPTURE_ACTIVE);
            APP_CELL.with(|cell| {
                if let Some(mut app) = cell.borrow_mut().take() {
                    app.remove_tray_icon();
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let tbc = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
            if tbc != 0 && msg == tbc {
                APP_CELL.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(app) = guard.as_mut() {
                            app.install_tray_icon();
                        }
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn show_tray_context_menu(hwnd: HWND) {
    let autostart = APP_CELL.with(|c| {
        c.borrow().as_ref().map(|a| a.autostart_enabled).unwrap_or_else(is_windows_autostart_enabled)
    });
    let Ok(popup) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(popup, MF_STRING, CMD_TRAY_OPEN, w!("Open Marey\tCtrl+Alt+Shift+M"));
    let _ = SetMenuDefaultItem(popup, CMD_TRAY_OPEN as u32, 0);
    let _ = AppendMenuW(popup, MF_STRING, CMD_CAP_ACTIVE_WIN, w!("Capture Active Window\tCtrl+Alt+Shift+W"));
    let _ = AppendMenuW(popup, MF_STRING, CMD_CAP_WINDOW, w!("Pick Window to Capture..."));
    let _ = AppendMenuW(popup, MF_STRING, CMD_CAP_SCREEN, w!("Capture Screen Region"));
    let _ = AppendMenuW(popup, MF_SEPARATOR, 0, PCWSTR::null());
    let auto_flags = MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(popup, auto_flags, CMD_VIEW_AUTOSTART, w!("Start with Windows (in Tray)"));
    let _ = AppendMenuW(popup, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(popup, MF_STRING, CMD_FILE_EXIT, w!("Exit Marey"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(popup, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(popup);
}

fn drain_pending_dialog(hwnd: HWND) {
    let dialog = APP_CELL.with(|c| c.borrow_mut().as_mut().and_then(|a| a.pending_dialog.take()));
    let Some(kind) = dialog else { return };
    // Run modal dialogs/menus strictly OUTSIDE any APP_CELL borrow so nested Win32 messages never panic!
    match kind {
        PendingDialog::OpenSequence => {
            if let Some(dir) = pick_sequence_folder_dialog(hwnd.0 as isize) {
                APP_CELL.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        app.load_sequence_path(&dir);
                    }
                });
            }
        }
        PendingDialog::ExportPng => {
            if let Some(path) = pick_export_png_dialog(hwnd.0 as isize, "marey-proof-sheet.png") {
                APP_CELL.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        app.export_proof_sheet_to(path);
                    }
                });
            }
        }
        PendingDialog::TrayMenu => unsafe {
            show_tray_context_menu(hwnd);
        },
    }
}

struct MutexGuard(HANDLE);
impl Drop for MutexGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn main() -> Result<()> {
    let opts = CliOptions::parse();
    if let Some(enable) = opts.autostart_action {
        if let Ok(exe) = std::env::current_exe() {
            let _ = set_windows_autostart(enable, &exe);
        }
        return Ok(());
    }
    unsafe {
        // Single-instance guard for interactive/tray sessions (bypassed in QA mode so automated runs stay isolated).
        let _instance_guard = if !opts.is_qa_mode() {
            let h = CreateMutexW(None, false, w!("Local\\MareyOpticalBenchSingleton"))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                if let Ok(existing) = FindWindowW(w!("MareyOpticalBenchWnd"), PCWSTR::null()) {
                    if !existing.is_invalid() {
                        let _ = PostMessageW(Some(existing), WM_APP_ACTIVATE, WPARAM(0), LPARAM(0));
                    }
                }
                return Ok(());
            }
            Some(MutexGuard(h))
        } else {
            None
        };

        WM_TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let cls = w!("MareyOpticalBenchWnd");
        let icon = LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance::<u16>(1)))
            .unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hIcon: icon,
            hIconSm: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let menu = build_menu_bar()?;
        let mut wr = RECT { left: 0, top: 0, right: opts.size.0, bottom: opts.size.1 };
        let _ = AdjustWindowRectEx(&mut wr, WS_OVERLAPPEDWINDOW, true, WINDOW_EX_STYLE(0));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            cls,
            w!("Marey — Motion Instrument"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            wr.right - wr.left,
            wr.bottom - wr.top,
            None,
            Some(menu),
            Some(hinst),
            None,
        )?;
        DragAcceptFiles(hwnd, true);

        // Register global hotkeys in interactive mode (Ctrl+Alt+Shift+M = Show/Hide, Ctrl+Alt+Shift+W = Capture Active Window)
        if !opts.is_qa_mode() {
            let mods = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
            let _ = RegisterHotKey(Some(hwnd), HOTKEY_SHOW_TOGGLE, mods, 0x4D);    // M
            let _ = RegisterHotKey(Some(hwnd), HOTKEY_CAPTURE_ACTIVE, mods, 0x57); // W
        }

        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let dpi = GetDpiForWindow(hwnd);
        let renderer = Renderer::new(hwnd, (cr.right - cr.left) as u32, (cr.bottom - cr.top) as u32, dpi)?;
        let app = App::new(hwnd, menu, icon, renderer, &opts);
        APP_CELL.with(|c| *c.borrow_mut() = Some(app));

        if !opts.start_in_tray {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
        }

        // Zero-idle-CPU Win32 message loop: blocks in GetMessageW when calm, ticks smoothly at 120Hz while animating.
        let mut msg = MSG::default();
        loop {
            let animating = APP_CELL.with(|c| c.borrow().as_ref().map(|a| a.is_animating()).unwrap_or(false));
            if animating {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return Ok(());
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                drain_pending_dialog(hwnd);
                APP_CELL.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        app.poll_capture_jobs();
                        app.step_physics_and_timers();
                        if app.dirty {
                            app.render_now();
                        }
                    }
                });
                thread::sleep(Duration::from_millis(8));
            } else {
                let ret = GetMessageW(&mut msg, None, 0, 0);
                if ret.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                drain_pending_dialog(hwnd);
                APP_CELL.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        app.poll_capture_jobs();
                        app.step_physics_and_timers();
                        if app.dirty {
                            app.render_now();
                        }
                    }
                });
            }
        }
    }
    Ok(())
}
