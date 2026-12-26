//! Frozen shared domain types for Marey (Tracks A, B, and C share this contract).

#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: f64,
    /// Top-down BGRA8 pixel buffer (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct TrackedSample {
    pub frame_idx: usize,
    pub t_ms: f64,
    pub dt_ms: f64,
    pub diff_energy: f32,
    pub cx: f32,
    pub cy: f32,
    pub norm_u: f64,
    pub is_dropped: bool,
    pub is_duplicate: bool,
}

#[derive(Clone, Debug)]
pub struct SpringFit {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
    pub r_squared: f64,
    pub rmse: f64,
    pub overshoot_pct: f64,
    pub peak_frame: usize,
    pub peak_ms: f64,
}

#[derive(Clone, Debug)]
pub struct BezierFit {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub r_squared: f64,
    pub rmse: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    Spring,
    CubicBezier,
    LowDisplacement,
}

impl ModelKind {
    pub fn label(self) -> &'static str {
        match self {
            ModelKind::Spring => "Spring (damped harmonic)",
            ModelKind::CubicBezier => "Cubic-Bezier easing",
            ModelKind::LowDisplacement => "Low spatial motion",
        }
    }
}

#[derive(Clone, Debug)]
pub struct WitnessProof {
    /// Source-to-target decimation ratio (typically 4 for 120 -> 30 fps, or 2 for 60 -> 30 fps).
    pub ratio: usize,
    /// First source frame index of the active cue / peak event.
    pub cue_start: usize,
    /// Natural cue width in source ticks before virtual hold.
    pub base_cue_ticks: usize,
    /// Extra virtual hold ticks added by user (0..=8) to test 30fps recording survival.
    pub virtual_hold_ticks: usize,
    /// For each camera phase (0..ratio, up to 4), the first kept frame index that caught the cue.
    pub phase_caught: [Option<usize>; 4],
    /// Number of phases (out of `active_phases`) that caught the cue.
    pub caught_count: usize,
    /// Number of modeled witness cameras (4 for 120->30, 2 for 60->30).
    pub active_phases: usize,
    /// Whether the underlying source timestamps are regular enough for symmetric phase proof.
    pub is_uniform_clock: bool,
    pub source_fps: f64,
    pub target_fps: f64,
}

impl WitnessProof {
    pub fn total_cue_ticks(&self) -> usize {
        self.base_cue_ticks + self.virtual_hold_ticks
    }
}

#[derive(Clone, Debug)]
pub struct MotionReport {
    pub total_frames: usize,
    pub active_start: usize,
    pub active_end: usize,
    pub duration_ms: f64,
    pub nominal_dt_ms: f64,
    pub effective_fps: f64,
    pub dropped_count: usize,
    pub duplicate_count: usize,
    pub confidence: f64,
    pub roi_center: Option<(f32, f32)>,
    pub samples: Vec<TrackedSample>,
    pub spring: SpringFit,
    pub bezier: BezierFit,
    pub recommended_model: ModelKind,
    pub witness: WitnessProof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LensMode {
    Chronophoto,
    MotionHeat,
    FourWitnesses,
}

impl LensMode {
    pub fn title(self) -> &'static str {
        match self {
            LensMode::Chronophoto => "Chronophotograph",
            LensMode::MotionHeat => "Motion Heat",
            LensMode::FourWitnesses => "30fps Proof",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecimenKind {
    SpringCard,
    BezierDrawer,
    JankyScroll,
    HitConfirmFlash,
}

impl SpecimenKind {
    pub fn label(self) -> &'static str {
        match self {
            SpecimenKind::SpringCard => "Specimen 01 · Spring Card (120 Hz)",
            SpecimenKind::BezierDrawer => "Specimen 02 · Bezier Drawer (120 Hz)",
            SpecimenKind::JankyScroll => "Specimen 03 · Janky Detent (Drops + Stalls)",
            SpecimenKind::HitConfirmFlash => "Specimen 04 · 1-Tick Confirm Flash",
        }
    }

    pub fn short_tag(self) -> &'static str {
        match self {
            SpecimenKind::SpringCard => "M-01 / SPRING CARD",
            SpecimenKind::BezierDrawer => "M-02 / BEZIER DRAWER",
            SpecimenKind::JankyScroll => "M-03 / JANKY DETENT",
            SpecimenKind::HitConfirmFlash => "M-04 / HIT-CONFIRM FLASH",
        }
    }

    pub fn next(self) -> Self {
        match self {
            SpecimenKind::SpringCard => SpecimenKind::BezierDrawer,
            SpecimenKind::BezierDrawer => SpecimenKind::JankyScroll,
            SpecimenKind::JankyScroll => SpecimenKind::HitConfirmFlash,
            SpecimenKind::HitConfirmFlash => SpecimenKind::SpringCard,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Specimen(SpecimenKind),
    LiveWindow { title: String, hwnd: isize },
    LiveScreen { label: String },
    ImageSequence { dir_name: String, count: usize },
    Empty,
}

impl SourceKind {
    pub fn display_label(&self) -> String {
        match self {
            SourceKind::Specimen(s) => s.label().to_string(),
            SourceKind::LiveWindow { title, .. } => format!("Window · {}", truncate_title(title, 34)),
            SourceKind::LiveScreen { label } => format!("Screen · {}", label),
            SourceKind::ImageSequence { dir_name, count } => {
                format!("Sequence · {} ({} f)", truncate_title(dir_name, 22), count)
            }
            SourceKind::Empty => "No capture loaded — press Space or W".to_string(),
        }
    }

    pub fn plate_tag(&self) -> String {
        match self {
            SourceKind::Specimen(s) => s.short_tag().to_string(),
            SourceKind::LiveWindow { title, .. } => format!("WIN / {}", truncate_title(title, 26).to_uppercase()),
            SourceKind::LiveScreen { label } => format!("SCR / {}", label.to_uppercase()),
            SourceKind::ImageSequence { dir_name, .. } => format!("SEQ / {}", truncate_title(dir_name, 26).to_uppercase()),
            SourceKind::Empty => "EMPTY PLATE".to_string(),
        }
    }
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeFormat {
    Css,
    SwiftUi,
    FramerMotion,
    RustSpring,
}

impl CodeFormat {
    pub const ALL: [CodeFormat; 4] = [
        CodeFormat::Css,
        CodeFormat::SwiftUi,
        CodeFormat::FramerMotion,
        CodeFormat::RustSpring,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CodeFormat::Css => "CSS",
            CodeFormat::SwiftUi => "SwiftUI",
            CodeFormat::FramerMotion => "Framer",
            CodeFormat::RustSpring => "Rust",
        }
    }

    pub fn next(self) -> Self {
        match self {
            CodeFormat::Css => CodeFormat::SwiftUi,
            CodeFormat::SwiftUi => CodeFormat::FramerMotion,
            CodeFormat::FramerMotion => CodeFormat::RustSpring,
            CodeFormat::RustSpring => CodeFormat::Css,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WindowTarget {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureStatus {
    Ready,
    Capturing { captured: usize, target: usize },
    Notice(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct UndoSnapshot {
    pub roi_center: Option<(f32, f32)>,
    pub witness_cue_start: usize,
    pub witness_hold_ticks: usize,
    pub stride: usize,
    pub focus_idx: usize,
    pub lens: LensMode,
}
