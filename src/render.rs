//! Native Direct2D 1.1 + DirectWrite renderer implementing Direction B (Braun / Leica Optical Bench).

use crate::analysis::{
    composite_chronophoto, composite_motion_heat, eval_cubic_bezier, eval_spring,
    format_code_snippet,
};
use crate::model::*;
use std::path::Path;
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
};
use windows_numerics::Vector2;

fn rgba(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a,
    }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

fn rrect(l: f32, t: f32, r: f32, b: f32, rad: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect(l, t, r, b), radiusX: rad, radiusY: rad }
}

fn pt(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn hit(r: D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

#[derive(Clone, Copy)]
struct Palette {
    chassis_bg: u32,
    chassis_recess: u32,
    hairline: u32,
    aperture_bg: u32,
    aperture_grid: u32,
    ink_primary: u32,
    ink_secondary: u32,
    ink_muted: u32,
    accent_signal: u32,
    accent_stall: u32,
    switch_active_bg: u32,
    switch_active_fg: u32,
    keycap_bg: u32,
    screw_fill: u32,
}

const PALETTE_LIGHT: Palette = Palette {
    chassis_bg: 0xEBE8DF,
    chassis_recess: 0xE1DDD2,
    hairline: 0xC7C2B6,
    aperture_bg: 0x131412,
    aperture_grid: 0x222420,
    ink_primary: 0x191A18,
    ink_secondary: 0x56544D,
    ink_muted: 0x7D796F,
    accent_signal: 0xD9521E,
    accent_stall: 0xA67C2E,
    switch_active_bg: 0x191A18,
    switch_active_fg: 0xF4F1E8,
    keycap_bg: 0xE4E0D5,
    screw_fill: 0xBDB8AC,
};

const PALETTE_DARK: Palette = Palette {
    chassis_bg: 0x1A1B19,
    chassis_recess: 0x222421,
    hairline: 0x333530,
    aperture_bg: 0x0F100E,
    aperture_grid: 0x1D1F1C,
    ink_primary: 0xECE9E0,
    ink_secondary: 0x9C9A90,
    ink_muted: 0x6F6D65,
    accent_signal: 0xEC6430,
    accent_stall: 0xCFA24A,
    switch_active_bg: 0xECE9E0,
    switch_active_fg: 0x141513,
    keycap_bg: 0x242623,
    screw_fill: 0x3B3E38,
};

/// Responsive layout geometry in DIPs, shared identically by renderer and hit-testing.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub top_bar_h: f32,
    pub source_btn: D2D_RECT_F,
    pub win_btn: D2D_RECT_F,
    pub screen_btn: D2D_RECT_F,
    pub seq_btn: D2D_RECT_F,
    pub lens_btns: [D2D_RECT_F; 3],
    pub theme_btn: D2D_RECT_F,
    pub mute_btn: D2D_RECT_F,
    pub export_btn: D2D_RECT_F,
    pub plate_rect: D2D_RECT_F,
    pub plate_img_rect: D2D_RECT_F,
    pub shear_btn: D2D_RECT_F,
    pub stride_minus_btn: D2D_RECT_F,
    pub stride_plus_btn: D2D_RECT_F,
    pub witness_strip_rect: D2D_RECT_F,
    pub witness_handle_rect: D2D_RECT_F,
    pub curve_rect: D2D_RECT_F,
    pub puck_rail_rect: D2D_RECT_F,
    pub spec_rect: D2D_RECT_F,
    pub fmt_btns: [D2D_RECT_F; 4],
    pub copy_btn: D2D_RECT_F,
    pub ruler_rect: D2D_RECT_F,
    pub witness_badge_btn: D2D_RECT_F,
    pub modal_rect: D2D_RECT_F,
    pub modal_rows: [D2D_RECT_F; 8],
    pub modal_close_btn: D2D_RECT_F,
    pub modal_refresh_btn: D2D_RECT_F,
    pub modal_example_btn: D2D_RECT_F,
    pub plate_primary_btn: D2D_RECT_F,
    pub plate_secondary_btn: D2D_RECT_F,
}

impl Layout {
    pub fn compute(w: f32, h: f32, cue_start: usize, cue_len: usize, total_ticks: usize) -> Self {
        let w = w.max(760.0);
        let h = h.max(520.0);
        let compact_w = w < 960.0;
        let pad = (w * 0.022).clamp(16.0, 28.0);
        let top_bar_h = 78.0;

        // Top bar horizontal zones (proportional, zero clipping even at 780px)
        let brand_w = if compact_w { 114.0 } else { 134.0 };
        let out_w = if compact_w { 184.0 } else { (w * 0.21).clamp(206.0, 258.0) };
        let lens_w = if compact_w { 236.0 } else { (w * 0.30).clamp(288.0, 396.0) };
        let src_x = pad + brand_w;
        let out_x = w - pad - out_w;
        let lens_x = (out_x - 14.0 - lens_w).max(src_x + 178.0);
        let src_w = (lens_x - 14.0 - src_x).max(168.0);

        let source_btn = rect(src_x, 18.0, src_x + src_w, 45.0);
        let sub_w = (src_w - 8.0) / 3.0;
        let win_btn = rect(src_x, 50.0, src_x + sub_w, 70.0);
        let screen_btn = rect(src_x + sub_w + 4.0, 50.0, src_x + 2.0 * sub_w + 4.0, 70.0);
        let seq_btn = rect(src_x + 2.0 * sub_w + 8.0, 50.0, src_x + src_w, 70.0);

        let lw = lens_w / 3.0;
        let lens_btns = [
            rect(lens_x, 22.0, lens_x + lw, 58.0),
            rect(lens_x + lw, 22.0, lens_x + 2.0 * lw, 58.0),
            rect(lens_x + 2.0 * lw, 22.0, lens_x + lens_w, 58.0),
        ];

        let ob_w = (out_w - 12.0) / 3.0;
        let theme_btn = rect(out_x, 22.0, out_x + ob_w, 58.0);
        let mute_btn = rect(out_x + ob_w + 6.0, 22.0, out_x + 2.0 * ob_w + 6.0, 58.0);
        let export_btn = rect(out_x + 2.0 * ob_w + 12.0, 22.0, out_x + out_w, 58.0);

        // Main 2-column bench + bottom cadence rail
        let bottom_h = (h * 0.20).clamp(116.0, 148.0);
        let main_top = top_bar_h + 10.0;
        let main_bottom = h - bottom_h - 10.0;
        let col_gap = if compact_w { 18.0 } else { 26.0 };
        let left_w = ((w - pad * 2.0 - col_gap) * 0.565).max(380.0);
        let right_x = pad + left_w + col_gap;
        let right_w = (w - pad - right_x).max(260.0);

        let plate_top = main_top + 46.0;
        let plate_rect = rect(pad, plate_top, pad + left_w, main_bottom);
        let plate_img_rect = rect(
            plate_rect.left + 40.0,
            plate_rect.top + 50.0,
            plate_rect.right - 20.0,
            plate_rect.bottom - 58.0,
        );

        // Plate bottom micro controls (inside dark aperture footer, responsive at narrow widths)
        let pf_y0 = plate_rect.bottom - 42.0;
        let pf_y1 = plate_rect.bottom - 14.0;
        let (sm_x, shear_w) = if left_w < 500.0 { (104.0, 96.0) } else { (142.0, 132.0) };
        let stride_minus_btn = rect(plate_rect.left + sm_x, pf_y0, plate_rect.left + sm_x + 24.0, pf_y1);
        let stride_plus_btn = rect(stride_minus_btn.right + 4.0, pf_y0, stride_minus_btn.right + 28.0, pf_y1);
        let shear_btn = rect(stride_plus_btn.right + 12.0, pf_y0, stride_plus_btn.right + 12.0 + shear_w, pf_y1);

        // Lens 3 (Four Witnesses) strip inside plate_rect
        let witness_strip_rect = rect(
            plate_rect.left + 22.0,
            plate_rect.top + 84.0,
            plate_rect.right - 22.0,
            plate_rect.top + 118.0,
        );
        let ticks = total_ticks.clamp(12, 32);
        let cell_w = (witness_strip_rect.right - witness_strip_rect.left) / (ticks as f32);
        let handle_idx = (cue_start + cue_len).min(ticks);
        let hx = witness_strip_rect.left + (handle_idx as f32) * cell_w;
        let witness_handle_rect = rect(
            hx - 10.0,
            witness_strip_rect.top - 16.0,
            hx + 10.0,
            witness_strip_rect.top + 2.0,
        );

        // Right bench vertical slices: mathematically bounded inside [plate_top .. main_bottom]
        let bench_h = (main_bottom - plate_top).max(200.0);
        let compact_h = bench_h < 340.0;
        let fmt_h = if compact_h { 24.0 } else { 28.0 };
        let fmt_y1 = main_bottom;
        let fmt_y0 = fmt_y1 - fmt_h;

        let spec_h = if compact_h {
            (bench_h * 0.31).clamp(76.0, 92.0)
        } else {
            (bench_h * 0.30).clamp(112.0, 168.0)
        };
        let spec_rect = rect(right_x, fmt_y0 - 6.0 - spec_h, right_x + right_w, fmt_y0 - 6.0);

        let rail_h = if compact_h { 28.0 } else { 36.0 };
        let puck_rail_rect = rect(
            right_x,
            spec_rect.top - 10.0 - rail_h,
            right_x + right_w,
            spec_rect.top - 10.0,
        );

        let curve_top = plate_top + 14.0;
        let curve_bottom = (puck_rail_rect.top - 28.0).max(curve_top + 66.0);
        let curve_rect = rect(right_x, curve_top, right_x + right_w, curve_bottom);

        let copy_w = if compact_w { 68.0 } else { 104.0_f32.min(right_w * 0.34) };
        let copy_btn = rect(right_x + right_w - copy_w, fmt_y0, right_x + right_w, fmt_y1);
        let fmt_area_w = (copy_btn.left - 8.0 - right_x).max(140.0);
        let fw = (fmt_area_w - 12.0) / 4.0;
        let fmt_btns = [
            rect(right_x, fmt_y0, right_x + fw, fmt_y1),
            rect(right_x + fw + 4.0, fmt_y0, right_x + 2.0 * fw + 4.0, fmt_y1),
            rect(right_x + 2.0 * fw + 8.0, fmt_y0, right_x + 3.0 * fw + 8.0, fmt_y1),
            rect(right_x + 3.0 * fw + 12.0, fmt_y0, right_x + 4.0 * fw + 12.0, fmt_y1),
        ];

        // Bottom Cadence Ruler (generous clearance below heading + dedicated footer row below trough)
        let ruler_top = main_bottom + 58.0;
        let ruler_rect = rect(pad, ruler_top, w - pad, (h - 24.0).max(ruler_top + 38.0));
        let badge_w = if compact_w { 168.0 } else { 206.0_f32.min(w * 0.28) };
        let witness_badge_btn = rect(w - pad - badge_w, main_bottom + 18.0, w - pad, main_bottom + 48.0);

        // Window Picker Modal (centered)
        let mw = (w * 0.58).clamp(480.0, 680.0);
        let mh = (h * 0.62).clamp(360.0, 460.0);
        let ml = (w - mw) * 0.5;
        let mt = (h - mh) * 0.5;
        let modal_rect = rect(ml, mt, ml + mw, mt + mh);
        let modal_close_btn = rect(modal_rect.right - 74.0, modal_rect.top + 16.0, modal_rect.right - 18.0, modal_rect.top + 44.0);
        let modal_refresh_btn = rect(modal_close_btn.left - 96.0, modal_rect.top + 16.0, modal_close_btn.left - 8.0, modal_rect.top + 44.0);
        let modal_example_btn = rect(
            modal_rect.left + (mw - 176.0) * 0.5,
            modal_rect.bottom - 94.0,
            modal_rect.left + (mw + 176.0) * 0.5,
            modal_rect.bottom - 62.0,
        );
        let plate_cx = (plate_rect.left + plate_rect.right) * 0.5;
        let plate_cy = (plate_rect.top + plate_rect.bottom) * 0.5;
        let plate_primary_btn = rect(plate_cx - 178.0, plate_cy + 58.0, plate_cx - 8.0, plate_cy + 90.0);
        let plate_secondary_btn = rect(plate_cx + 8.0, plate_cy + 58.0, plate_cx + 178.0, plate_cy + 90.0);
        let mut modal_rows = [rect(0.0, 0.0, 0.0, 0.0); 8];
        let row_h = ((mh - 108.0) / 8.0).clamp(32.0, 42.0);
        for (i, slot) in modal_rows.iter_mut().enumerate() {
            let ry = modal_rect.top + 66.0 + (i as f32) * row_h;
            *slot = rect(modal_rect.left + 18.0, ry, modal_rect.right - 18.0, ry + row_h - 4.0);
        }

        Self {
            w,
            h,
            top_bar_h,
            source_btn,
            win_btn,
            screen_btn,
            seq_btn,
            lens_btns,
            theme_btn,
            mute_btn,
            export_btn,
            plate_rect,
            plate_img_rect,
            shear_btn,
            stride_minus_btn,
            stride_plus_btn,
            witness_strip_rect,
            witness_handle_rect,
            curve_rect,
            puck_rail_rect,
            spec_rect,
            fmt_btns,
            copy_btn,
            ruler_rect,
            witness_badge_btn,
            modal_rect,
            modal_rows,
            modal_close_btn,
            modal_refresh_btn,
            modal_example_btn,
            plate_primary_btn,
            plate_secondary_btn,
        }
    }
}

/// Interactive visual state rendered each frame.
pub struct RenderState<'a> {
    pub dark: bool,
    pub reduce_motion: bool,
    pub muted: bool,
    pub audio_label: &'a str,
    pub source: &'a SourceKind,
    pub lens: LensMode,
    pub code_format: CodeFormat,
    pub frames: &'a [CapturedFrame],
    pub report: &'a MotionReport,
    pub focus_idx: usize,
    pub stride: usize,
    pub time_shear: bool,
    pub puck_pos: f32,
    pub puck_target: f32,
    pub status: &'a CaptureStatus,
    pub toast_msg: Option<&'a str>,
    pub focus_ring_idx: Option<usize>,
    pub window_picker_open: bool,
    pub window_targets: &'a [WindowTarget],
    pub window_selected: usize,
    pub plate_revision: u64,
}

type WitnessThumbCache = ((u64, usize), Vec<(usize, ID2D1Bitmap1, u32, u32)>);

pub struct Renderer {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    f_brand: IDWriteTextFormat,
    f_h1: IDWriteTextFormat,
    f_h2: IDWriteTextFormat,
    f_ui: IDWriteTextFormat,
    f_ui_bold: IDWriteTextFormat,
    f_mono_xs: IDWriteTextFormat,
    f_mono_sm: IDWriteTextFormat,
    f_mono_lg: IDWriteTextFormat,
    f_giant: IDWriteTextFormat,
    cached_plate: Option<(u64, ID2D1Bitmap1, u32, u32)>,
    cached_witness_thumbs: WitnessThumbCache,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: f32,
    pub adapter_name: String,
}

impl Renderer {
    pub unsafe fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi: u32) -> Result<Self> {
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let dx: IDXGIDevice = dev.cast()?;
        let adapter = dx.GetAdapter()?;
        let ad_desc = adapter.GetDesc()?;
        let adapter_name = String::from_utf16_lossy(&ad_desc.Description)
            .trim_end_matches('\0')
            .to_string();
        let factory: IDXGIFactory2 = adapter.GetParent()?;

        let w = width_px.max(64);
        let h = height_px.max(64);
        let swap = factory.CreateSwapChainForHwnd(
            &dev,
            hwnd,
            &DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            },
            None,
            None,
        )?;

        let d2f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dc = d2f
            .CreateDevice(&dx)?
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

        let brush = dc.CreateSolidColorBrush(&rgba(0xffffff, 1.0), None)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mk = |name: PCWSTR, sz: f32, wt: DWRITE_FONT_WEIGHT| -> Result<IDWriteTextFormat> {
            let f = dw.CreateTextFormat(
                name,
                None,
                wt,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                sz,
                w!("en-US"),
            )?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            Ok(f)
        };

        let mut r = Self {
            dev,
            ctx,
            swap,
            dc,
            brush,
            f_brand: mk(w!("Bahnschrift"), 25.0, DWRITE_FONT_WEIGHT_BOLD)?,
            f_h1: mk(w!("Segoe UI"), 23.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            f_h2: mk(w!("Segoe UI"), 15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            f_ui: mk(w!("Segoe UI"), 12.5, DWRITE_FONT_WEIGHT_NORMAL)?,
            f_ui_bold: mk(w!("Segoe UI"), 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            f_mono_xs: mk(w!("Cascadia Mono"), 10.5, DWRITE_FONT_WEIGHT_NORMAL)?,
            f_mono_sm: mk(w!("Cascadia Mono"), 12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            f_mono_lg: mk(w!("Cascadia Mono"), 15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            f_giant: mk(w!("Bahnschrift"), 32.0, DWRITE_FONT_WEIGHT_BOLD)?,
            cached_plate: None,
            cached_witness_thumbs: ((0, 0), Vec::new()),
            width_px: w,
            height_px: h,
            dpi: dpi.max(96) as f32,
            adapter_name,
        };
        r.bind_swap_target()?;
        Ok(r)
    }

    unsafe fn bind_swap_target(&mut self) -> Result<()> {
        let surf: IDXGISurface = self.swap.GetBuffer(0)?;
        let bmp = self.dc.CreateBitmapFromDxgiSurface(
            &surf,
            Some(&D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            }),
        )?;
        self.dc.SetTarget(&bmp);
        self.dc.SetDpi(self.dpi, self.dpi);
        Ok(())
    }

    pub unsafe fn resize(&mut self, width_px: u32, height_px: u32, dpi: u32) -> Result<()> {
        let w = width_px.max(64);
        let h = height_px.max(64);
        self.dpi = dpi.max(96) as f32;
        if w == self.width_px && h == self.height_px {
            self.dc.SetDpi(self.dpi, self.dpi);
            return Ok(());
        }
        self.dc.SetTarget(None);
        self.swap.ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))?;
        self.width_px = w;
        self.height_px = h;
        self.bind_swap_target()?;
        Ok(())
    }

    pub fn clear_caches(&mut self) {
        self.cached_plate = None;
        self.cached_witness_thumbs = ((0, 0), Vec::new());
    }

    pub fn dip_size(&self) -> (f32, f32) {
        (
            self.width_px as f32 * 96.0 / self.dpi,
            self.height_px as f32 * 96.0 / self.dpi,
        )
    }

    unsafe fn text(&self, s: &str, r: D2D_RECT_F, fmt: &IDWriteTextFormat, hex: u32, a: f32) {
        self.brush.SetColor(&rgba(hex, a));
        let u: Vec<u16> = s.encode_utf16().collect();
        self.dc.DrawText(
            &u,
            fmt,
            &r,
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn text_right(&self, s: &str, r: D2D_RECT_F, fmt: &IDWriteTextFormat, hex: u32, a: f32) {
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        self.text(s, r, fmt, hex, a);
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
    }

    unsafe fn text_center(&self, s: &str, r: D2D_RECT_F, fmt: &IDWriteTextFormat, hex: u32, a: f32) {
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        self.text(s, r, fmt, hex, a);
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
    }

    unsafe fn draw_screw(&self, x: f32, y: f32, p: &Palette) {
        self.brush.SetColor(&rgba(p.screw_fill, 0.85));
        self.dc.FillEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: 3.5, radiusY: 3.5 }, &self.brush);
        self.brush.SetColor(&rgba(p.chassis_bg, 0.9));
        self.dc.DrawLine(pt(x - 2.2, y - 1.5), pt(x + 2.2, y + 1.5), &self.brush, 0.9, None);
    }

    unsafe fn ensure_plate_bitmap(&mut self, st: &RenderState<'_>) -> Result<Option<(ID2D1Bitmap1, u32, u32)>> {
        if st.frames.is_empty() || st.lens == LensMode::FourWitnesses {
            self.cached_plate = None;
            return Ok(None);
        }
        if let Some((rev, ref bmp, bw, bh)) = self.cached_plate {
            if rev == st.plate_revision {
                return Ok(Some((bmp.clone(), bw, bh)));
            }
        }
        let pw = st.frames[0].width;
        let ph = st.frames[0].height;
        let bgra = match st.lens {
            LensMode::Chronophoto => composite_chronophoto(st.frames, st.report, st.stride, st.focus_idx, st.time_shear),
            LensMode::MotionHeat => composite_motion_heat(st.frames, st.focus_idx),
            LensMode::FourWitnesses => Vec::new(),
        };
        if bgra.len() < (pw * ph * 4) as usize {
            return Ok(None);
        }
        let bmp = self.dc.CreateBitmap(
            D2D_SIZE_U { width: pw, height: ph },
            Some(bgra.as_ptr() as *const _),
            pw * 4,
            &D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            },
        )?;
        self.cached_plate = Some((st.plate_revision, bmp.clone(), pw, ph));
        Ok(Some((bmp, pw, ph)))
    }

    unsafe fn ensure_witness_thumbs(&mut self, st: &RenderState<'_>) {
        if st.lens != LensMode::FourWitnesses || st.frames.is_empty() {
            if !self.cached_witness_thumbs.1.is_empty() {
                self.cached_witness_thumbs = ((0, 0), Vec::new());
            }
            return;
        }
        let key = (st.plate_revision, st.report.witness.cue_start);
        if self.cached_witness_thumbs.0 == key && !self.cached_witness_thumbs.1.is_empty() {
            return;
        }
        let w = &st.report.witness;
        let ticks = 24usize;
        let win_start = w.cue_start.saturating_sub(9);
        let ratio = w.ratio.max(1);
        let tile_count = (ticks / ratio).max(4);
        let mut needed = Vec::new();
        let cue_idx = w.cue_start.min(st.frames.len() - 1);
        needed.push(cue_idx);
        for phase in 0..w.active_phases.min(4) {
            for k in 0..tile_count {
                let sample_idx = (win_start + k * ratio + phase).min(st.frames.len() - 1);
                if !needed.contains(&sample_idx) {
                    needed.push(sample_idx);
                }
            }
        }
        let mut out = Vec::with_capacity(needed.len());
        for idx in needed {
            let f = &st.frames[idx];
            if f.width == 0 || f.height == 0 || f.bgra.len() < (f.width as usize * f.height as usize * 4) {
                continue;
            }
            if let Ok(bmp) = self.dc.CreateBitmap(
                D2D_SIZE_U { width: f.width, height: f.height },
                Some(f.bgra.as_ptr() as *const _),
                f.width * 4,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                },
            ) {
                out.push((idx, bmp, f.width, f.height));
            }
        }
        self.cached_witness_thumbs = (key, out);
    }

    pub unsafe fn draw(
        &mut self,
        st: &RenderState<'_>,
        layout: &Layout,
        sync_interval: u32,
        capture_png: Option<&Path>,
    ) -> Result<HRESULT> {
        let p = if st.dark { &PALETTE_DARK } else { &PALETTE_LIGHT };
        let plate_bmp = self.ensure_plate_bitmap(st)?;
        self.ensure_witness_thumbs(st);

        self.dc.BeginDraw();
        self.dc.Clear(Some(&rgba(p.chassis_bg, 1.0)));

        // Subtle Braun corner chassis fasteners
        self.draw_screw(10.0, 10.0, p);
        self.draw_screw(layout.w - 10.0, 10.0, p);
        self.draw_screw(10.0, layout.h - 10.0, p);
        self.draw_screw(layout.w - 10.0, layout.h - 10.0, p);

        // === TOP INSTRUMENT BAR ===
        let compact_w = layout.w < 960.0;
        let pad = (layout.w * 0.022).clamp(16.0, 28.0);
        self.text("MAREY", rect(pad, 13.0, pad + 114.0, 44.0), &self.f_brand, p.ink_primary, 1.0);
        self.text(
            if compact_w { "MOTION BENCH" } else { "MOTION INSTRUMENT" },
            rect(pad + 1.0, 45.0, pad + 124.0, 63.0),
            &self.f_mono_xs,
            p.ink_secondary,
            1.0,
        );

        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawLine(pt(layout.source_btn.left - 10.0, 14.0), pt(layout.source_btn.left - 10.0, 68.0), &self.brush, 1.0, None);

        // Source selector pill + tactile mini-keycap quick triggers
        self.text("SOURCE", rect(layout.source_btn.left, 4.0, layout.source_btn.right, 17.0), &self.f_mono_xs, p.ink_muted, 1.0);
        self.brush.SetColor(&rgba(p.keycap_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(layout.source_btn.left, layout.source_btn.top, layout.source_btn.right, layout.source_btn.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(layout.source_btn.left, layout.source_btn.top, layout.source_btn.right, layout.source_btn.bottom, 4.0), &self.brush, 1.0, None);
        let src_lbl = if layout.source_btn.right - layout.source_btn.left < 235.0 {
            st.source.display_label().replace(" (120 Hz)", "")
        } else {
            st.source.display_label()
        };
        self.text(
            &src_lbl,
            rect(layout.source_btn.left + 9.0, layout.source_btn.top + 4.0, layout.source_btn.right - 20.0, layout.source_btn.bottom - 2.0),
            &self.f_ui_bold,
            p.ink_primary,
            1.0,
        );
        self.text("▾", rect(layout.source_btn.right - 17.0, layout.source_btn.top + 3.0, layout.source_btn.right - 4.0, layout.source_btn.bottom), &self.f_ui, p.ink_secondary, 1.0);

        let sub_labels = if compact_w {
            [(layout.win_btn, "Win [W]"), (layout.screen_btn, "Scr [R]"), (layout.seq_btn, "PNG")]
        } else {
            [(layout.win_btn, "Window [W]"), (layout.screen_btn, "Screen [R]"), (layout.seq_btn, "PNG [Ctrl+O]")]
        };
        for (btn, lbl) in sub_labels {
            self.brush.SetColor(&rgba(p.chassis_recess, 0.72));
            self.dc.FillRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 3.0), &self.brush);
            self.brush.SetColor(&rgba(p.hairline, 0.85));
            self.dc.DrawRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 3.0), &self.brush, 0.85, None);
            self.text_center(lbl, btn, &self.f_mono_xs, p.ink_secondary, 1.0);
        }

        // Lens selector hardware switches
        self.text("LENS SELECTOR", rect(layout.lens_btns[0].left, 4.0, layout.lens_btns[2].right, 17.0), &self.f_mono_xs, p.ink_muted, 1.0);
        let lens_outer = rrect(layout.lens_btns[0].left, layout.lens_btns[0].top, layout.lens_btns[2].right, layout.lens_btns[2].bottom, 4.0);
        self.brush.SetColor(&rgba(p.chassis_recess, 1.0));
        self.dc.FillRoundedRectangle(&lens_outer, &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&lens_outer, &self.brush, 1.0, None);

        let lens_defs = if compact_w {
            [
                (LensMode::Chronophoto, "1 Chrono"),
                (LensMode::MotionHeat, "2 Heat"),
                (LensMode::FourWitnesses, "3 30fps"),
            ]
        } else {
            [
                (LensMode::Chronophoto, "1  Chronophoto"),
                (LensMode::MotionHeat, "2  Motion Heat"),
                (LensMode::FourWitnesses, "3  30fps Proof"),
            ]
        };
        for (i, (mode, label)) in lens_defs.iter().enumerate() {
            let b = layout.lens_btns[i];
            let active = st.lens == *mode;
            if active {
                self.brush.SetColor(&rgba(p.switch_active_bg, 1.0));
                self.dc.FillRoundedRectangle(&rrect(b.left + 2.0, b.top + 2.0, b.right - 2.0, b.bottom - 2.0, 3.0), &self.brush);
                // Signature Braun signal-orange underline indicator on active lens key
                self.brush.SetColor(&rgba(p.accent_signal, 1.0));
                self.dc.FillRectangle(&rect(b.left + 10.0, b.bottom - 5.0, b.left + 28.0, b.bottom - 2.5), &self.brush);
            } else if i > 0 {
                self.brush.SetColor(&rgba(p.hairline, 0.7));
                self.dc.DrawLine(pt(b.left, b.top + 6.0), pt(b.left, b.bottom - 6.0), &self.brush, 1.0, None);
            }
            self.text_center(
                label,
                b,
                if active { &self.f_ui_bold } else { &self.f_ui },
                if active { p.switch_active_fg } else { p.ink_secondary },
                1.0,
            );
        }

        // Right Output Controls
        self.text("OUTPUT", rect(layout.theme_btn.left, 4.0, layout.export_btn.right, 17.0), &self.f_mono_xs, p.ink_muted, 1.0);
        for (btn, label) in [
            (layout.theme_btn, if st.dark { "◐ Light" } else { "◑ Dark" }),
            (layout.mute_btn, if st.muted { "× Muted" } else { "‖ Audio" }),
            (layout.export_btn, "↗ Export"),
        ] {
            self.brush.SetColor(&rgba(p.keycap_bg, 1.0));
            self.dc.FillRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 4.0), &self.brush);
            self.brush.SetColor(&rgba(p.hairline, 1.0));
            self.dc.DrawRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 4.0), &self.brush, 1.0, None);
            self.text_center(label, btn, &self.f_ui_bold, p.ink_primary, 1.0);
        }

        // Structural header divider
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawLine(pt(pad, layout.top_bar_h), pt(layout.w - pad, layout.top_bar_h), &self.brush, 1.0, None);

        // === COLUMN 1: 01 / OPTICAL PLATE ===
        let sec_y = layout.top_bar_h + 10.0;
        self.text("01   /   OPTICAL PLATE", rect(layout.plate_rect.left, sec_y, layout.plate_rect.left + 260.0, sec_y + 15.0), &self.f_mono_xs, p.ink_secondary, 1.0);
        self.text(st.lens.title(), rect(layout.plate_rect.left, sec_y + 15.0, layout.plate_rect.left + 320.0, sec_y + 46.0), &self.f_h1, p.ink_primary, 1.0);

        let right_meta = match st.lens {
            LensMode::Chronophoto => format!("STROBE / EVERY {} FRAMES", st.stride),
            LensMode::MotionHeat => format!("DELTA / F{:02} -> F{:02}", st.focus_idx.saturating_sub(1), st.focus_idx),
            LensMode::FourWitnesses => format!("30 FPS PROOF / {} PHASES", st.report.witness.active_phases),
        };
        self.text_right(
            &right_meta,
            rect(layout.plate_rect.right - 260.0, sec_y + 24.0, layout.plate_rect.right, sec_y + 42.0),
            &self.f_mono_xs,
            p.ink_secondary,
            1.0,
        );

        // Recessed Matte-Black Optical Aperture Housing
        self.brush.SetColor(&rgba(p.aperture_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(layout.plate_rect.left, layout.plate_rect.top, layout.plate_rect.right, layout.plate_rect.bottom, 8.0), &self.brush);
        self.brush.SetColor(&rgba(0x2F312D, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(layout.plate_rect.left, layout.plate_rect.top, layout.plate_rect.right, layout.plate_rect.bottom, 8.0), &self.brush, 1.2, None);

        // Draw inside of optical aperture based on status & active lens
        match st.status {
            CaptureStatus::Capturing { captured, target } => {
                self.draw_capturing_state(layout, *captured, *target, p);
            }
            CaptureStatus::Error(msg) if st.frames.is_empty() => {
                self.draw_error_empty_state(layout, "CAPTURE UNAVAILABLE", msg, p);
            }
            _ if st.frames.is_empty() => {
                self.draw_error_empty_state(
                    layout,
                    "EMPTY OPTICAL PLATE",
                    "Press Space or F1–F4 for a 120 Hz specimen, W to lock onto a live window, or drop a PNG sequence folder.",
                    p,
                );
            }
            _ => match st.lens {
                LensMode::Chronophoto | LensMode::MotionHeat => {
                    self.draw_optical_plate_image(st, layout, plate_bmp.as_ref(), p);
                }
                LensMode::FourWitnesses => {
                    self.draw_four_witnesses_lens(st, layout, p);
                }
            },
        }

        // === COLUMN 2: 02 / RESPONSE BENCH (ZERO BOX CLUTTER, PURE HAIRLINES) ===
        let rx = layout.curve_rect.left;
        let rr = layout.curve_rect.right;
        self.text("02   /   RESPONSE BENCH", rect(rx, sec_y, rx + 260.0, sec_y + 15.0), &self.f_mono_xs, p.ink_secondary, 1.0);
        self.text("Displacement & curve", rect(rx, sec_y + 15.0, rr, sec_y + 46.0), &self.f_h1, p.ink_primary, 1.0);
        self.draw_curve_bench(st, layout, p);
        self.draw_live_spring_puck(st, layout, p);
        self.draw_spec_and_copy(st, layout, p);

        // === BOTTOM RAIL: 03 / TIME BASE (120 HZ CADENCE RULER) ===
        let rail_sep_y = layout.plate_rect.bottom + 10.0;
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawLine(pt(pad, rail_sep_y), pt(layout.w - pad, rail_sep_y), &self.brush, 1.0, None);
        self.draw_cadence_ruler(st, layout, rail_sep_y, p);

        // === STATUS / NOTICE / TOAST BANNER (suppressed if error already fills empty optical plate) ===
        let suppress_dup_err = st.frames.is_empty() && matches!(st.status, CaptureStatus::Error(_));
        let banner_msg = if suppress_dup_err {
            st.toast_msg
        } else {
            st.toast_msg.or(match st.status {
                CaptureStatus::Notice(s) | CaptureStatus::Error(s) => Some(s.as_str()),
                _ => None,
            })
        };
        if let Some(msg) = banner_msg {
            let max_tw = (layout.plate_rect.right - layout.plate_rect.left - 36.0).max(160.0);
            let tw = (msg.len() as f32 * 6.9 + 28.0).clamp(160.0, max_tw);
            let tx = layout.plate_rect.left + ((layout.plate_rect.right - layout.plate_rect.left) - tw) * 0.5;
            let ty = if st.lens == LensMode::FourWitnesses {
                layout.plate_rect.bottom - 34.0
            } else {
                layout.plate_rect.bottom - 86.0
            };
            self.brush.SetColor(&rgba(0x1E201D, 0.94));
            self.dc.FillRoundedRectangle(&rrect(tx, ty, tx + tw, ty + 26.0, 4.0), &self.brush);
            self.brush.SetColor(&rgba(p.accent_signal, 0.9));
            self.dc.DrawRoundedRectangle(&rrect(tx, ty, tx + tw, ty + 26.0, 4.0), &self.brush, 1.1, None);
            self.text_center(msg, rect(tx + 8.0, ty, tx + tw - 8.0, ty + 26.0), &self.f_mono_xs, 0xF4F1E8, 1.0);
        }

        // === KEYBOARD FOCUS RING (ACCESSIBILITY) ===
        if let Some(fidx) = st.focus_ring_idx {
            let focus_targets = [
                layout.source_btn,
                layout.win_btn,
                layout.screen_btn,
                layout.seq_btn,
                layout.lens_btns[0],
                layout.lens_btns[1],
                layout.lens_btns[2],
                layout.theme_btn,
                layout.mute_btn,
                layout.export_btn,
                layout.puck_rail_rect,
                layout.copy_btn,
                layout.witness_badge_btn,
            ];
            if let Some(&fr) = focus_targets.get(fidx) {
                self.brush.SetColor(&rgba(p.accent_signal, 1.0));
                self.dc.DrawRoundedRectangle(
                    &rrect(fr.left - 2.5, fr.top - 2.5, fr.right + 2.5, fr.bottom + 2.5, 5.0),
                    &self.brush,
                    2.0,
                    None,
                );
            }
        }

        // === WINDOW PICKER MODAL OVERLAY ===
        if st.window_picker_open {
            self.draw_window_picker_modal(st, layout, p);
        }

        self.dc.EndDraw(None, None)?;

        if let Some(path) = capture_png {
            let rgb = self.read_backbuffer_rgb()?;
            crate::capture::export_png_rgb(path, self.width_px, self.height_px, &rgb)
                .map_err(|e| Error::new(E_FAIL, e))?;
        }

        let hr = self.swap.Present(sync_interval, DXGI_PRESENT(0));
        Ok(hr)
    }

    unsafe fn draw_capturing_state(&self, layout: &Layout, captured: usize, target: usize, p: &Palette) {
        let r = layout.plate_rect;
        let frac = (captured as f32 / target.max(1) as f32).clamp(0.0, 1.0);
        self.text_center(
            &format!("EXPOSING OPTICAL PLATE  ·  {} / {} FRAMES", captured, target),
            rect(r.left + 20.0, r.top + 130.0, r.right - 20.0, r.top + 160.0),
            &self.f_mono_sm,
            0xECE9E0,
            1.0,
        );
        let bx0 = r.left + 80.0;
        let bx1 = r.right - 80.0;
        let by = r.top + 178.0;
        self.brush.SetColor(&rgba(0x282B26, 1.0));
        self.dc.FillRoundedRectangle(&rrect(bx0, by, bx1, by + 8.0, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.accent_signal, 1.0));
        self.dc.FillRoundedRectangle(&rrect(bx0, by, bx0 + (bx1 - bx0) * frac, by + 8.0, 4.0), &self.brush);
    }

    unsafe fn draw_error_empty_state(&self, layout: &Layout, heading: &str, body: &str, p: &Palette) {
        let r = layout.plate_rect;
        let cy = (r.top + r.bottom) * 0.5;
        self.text_center(heading, rect(r.left + 24.0, cy - 54.0, r.right - 24.0, cy - 26.0), &self.f_mono_lg, p.accent_signal, 1.0);
        let _ = self.f_ui.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        self.text_center(body, rect(r.left + 44.0, cy - 20.0, r.right - 44.0, cy + 44.0), &self.f_ui, 0xBDB9AE, 1.0);
        let _ = self.f_ui.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

        // Actionable one-click recovery buttons right inside the empty/error plate
        let b1 = layout.plate_primary_btn;
        self.brush.SetColor(&rgba(p.accent_signal, 1.0));
        self.dc.FillRoundedRectangle(&rrect(b1.left, b1.top, b1.right, b1.bottom, 4.0), &self.brush);
        self.text_center("Try Spring Card [F1]", b1, &self.f_ui_bold, 0xFFFDF8, 1.0);

        let b2 = layout.plate_secondary_btn;
        self.brush.SetColor(&rgba(0x232521, 1.0));
        self.dc.FillRoundedRectangle(&rrect(b2.left, b2.top, b2.right, b2.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(0x4A4D46, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(b2.left, b2.top, b2.right, b2.bottom, 4.0), &self.brush, 1.0, None);
        self.text_center("Open PNG Folder...", b2, &self.f_ui_bold, 0xECE9E0, 1.0);
    }

    unsafe fn draw_optical_plate_image(
        &self,
        st: &RenderState<'_>,
        layout: &Layout,
        plate_bmp: Option<&(ID2D1Bitmap1, u32, u32)>,
        p: &Palette,
    ) {
        let pr = layout.plate_rect;
        let ir = layout.plate_img_rect;

        // Top aperture telemetry header
        self.text(&st.source.plate_tag(), rect(pr.left + 16.0, pr.top + 11.0, pr.left + 320.0, pr.top + 27.0), &self.f_mono_xs, 0x9C9A90, 1.0);
        let fps_tag = format!("{:.0} HZ  ·  {} FRAMES  ·  {:.0} MS", st.report.effective_fps, st.report.total_frames, st.report.duration_ms);
        self.text_right(&fps_tag, rect(pr.right - 260.0, pr.top + 11.0, pr.right - 16.0, pr.top + 27.0), &self.f_mono_xs, 0x9C9A90, 1.0);

        // Engraved millimeter / normalized vernier ruler along top edge of aperture
        let rx0 = ir.left;
        let rx1 = ir.right;
        let ry = pr.top + 40.0;
        self.brush.SetColor(&rgba(0x4A4C46, 1.0));
        self.dc.DrawLine(pt(rx0, ry), pt(rx1, ry), &self.brush, 1.0, None);
        for tick in 0..=40 {
            let tx = rx0 + (tick as f32 / 40.0) * (rx1 - rx0);
            let major = tick % 10 == 0;
            let mid = tick % 5 == 0;
            let th = if major { 8.0 } else if mid { 5.0 } else { 3.0 };
            self.dc.DrawLine(pt(tx, ry - th), pt(tx, ry), &self.brush, 1.0, None);
        }
        // Left vertical vernier ticks
        let vx = pr.left + 30.0;
        self.dc.DrawLine(pt(vx, ir.top), pt(vx, ir.bottom), &self.brush, 1.0, None);
        for tick in 0..=16 {
            let ty = ir.top + (tick as f32 / 16.0) * (ir.bottom - ir.top);
            let th = if tick % 4 == 0 { 7.0 } else { 3.5 };
            self.dc.DrawLine(pt(vx - th, ty), pt(vx, ty), &self.brush, 1.0, None);
        }
        // Subtle optical plate framing grid behind bitmap
        self.brush.SetColor(&rgba(p.aperture_grid, 0.85));
        self.dc.DrawRectangle(&ir, &self.brush, 0.9, None);

        // Aspect-fit destination rectangle for captured bitmap
        if let Some((bmp, bw, bh)) = plate_bmp {
            let dst = fit_aspect(ir, *bw as f32, *bh as f32);
            self.dc.DrawBitmap(bmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);

            // Overlay tracked centroid dots + active focus orange reticle
            let sx = (dst.right - dst.left) / (*bw as f32).max(1.0);
            let sy = (dst.bottom - dst.top) / (*bh as f32).max(1.0);
            if !st.report.samples.is_empty() && st.report.recommended_model != ModelKind::LowDisplacement {
                let start = st.report.active_start.min(st.report.samples.len() - 1);
                let end = st.report.active_end.min(st.report.samples.len() - 1);
                for s in &st.report.samples[start..=end] {
                    let cx = dst.left + s.cx * sx;
                    let cy = dst.top + s.cy * sy;
                    let is_focus = s.frame_idx == st.focus_idx;
                    let col = if is_focus || s.is_dropped {
                        p.accent_signal
                    } else if s.is_duplicate {
                        p.accent_stall
                    } else {
                        0xECE9E0
                    };
                    let rad = if is_focus { 3.5 } else { 1.7 };
                    self.brush.SetColor(&rgba(col, if is_focus { 1.0 } else { 0.72 }));
                    self.dc.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad }, &self.brush);

                    if is_focus {
                        // Leica optical focus brackets around tracked centroid
                        let br = 16.0;
                        let bl = 5.0;
                        self.brush.SetColor(&rgba(p.accent_signal, 0.95));
                        for (ox, oy, dx, dy) in [
                            (-br, -br, bl, bl),
                            (br, -br, -bl, bl),
                            (-br, br, bl, -bl),
                            (br, br, -bl, -bl),
                        ] {
                            self.dc.DrawLine(pt(cx + ox, cy + oy), pt(cx + ox + dx, cy + oy), &self.brush, 1.5, None);
                            self.dc.DrawLine(pt(cx + ox, cy + oy), pt(cx + ox, cy + oy + dy), &self.brush, 1.5, None);
                        }
                        let lbl_x = (cx + br + 4.0).min(dst.right - 36.0);
                        let lbl_y = (cy - br - 6.0).max(ir.top + 4.0);
                        let chip = rrect(lbl_x - 3.0, lbl_y, lbl_x + 30.0, lbl_y + 15.0, 2.5);
                        self.brush.SetColor(&rgba(0x131412, 0.86));
                        self.dc.FillRoundedRectangle(&chip, &self.brush);
                        self.text(
                            &format!("F{:02}", s.frame_idx),
                            rect(lbl_x, lbl_y, lbl_x + 28.0, lbl_y + 15.0),
                            &self.f_mono_xs,
                            p.accent_signal,
                            1.0,
                        );
                    }
                }
            }

            // Show user ROI crosshair + subtle reset badge if manually retargeted
            if let Some((rx, ry_pos)) = st.report.roi_center {
                let cx = dst.left + rx * sx;
                let cy = dst.top + ry_pos * sy;
                self.brush.SetColor(&rgba(p.accent_stall, 0.95));
                self.dc.DrawLine(pt(cx - 8.0, cy), pt(cx + 8.0, cy), &self.brush, 1.2, None);
                self.dc.DrawLine(pt(cx, cy - 8.0), pt(cx, cy + 8.0), &self.brush, 1.2, None);
                let chip = rrect(ir.right - 156.0, ir.top + 6.0, ir.right - 6.0, ir.top + 24.0, 3.0);
                self.brush.SetColor(&rgba(0x1E201D, 0.88));
                self.dc.FillRoundedRectangle(&chip, &self.brush);
                self.brush.SetColor(&rgba(p.accent_stall, 0.8));
                self.dc.DrawRoundedRectangle(&chip, &self.brush, 0.9, None);
                self.text_center("CUSTOM ROI · [A] AUTO", chip.rect, &self.f_mono_xs, p.accent_stall, 1.0);
            }
        }

        // Overshoot callout badge in top-left inside aperture when spring overshoot > 1%
        if st.lens == LensMode::Chronophoto && st.report.spring.overshoot_pct > 1.0 {
            self.text("FIRST OVERSHOOT", rect(ir.left + 8.0, ir.top + 6.0, ir.left + 150.0, ir.top + 20.0), &self.f_mono_xs, 0x8F8D84, 1.0);
            self.text(
                &format!("+{:.1}%", st.report.spring.overshoot_pct),
                rect(ir.left + 8.0, ir.top + 20.0, ir.left + 150.0, ir.top + 54.0),
                &self.f_giant,
                0xF2EFE6,
                1.0,
            );
            self.text(
                &format!("{:.1} ms  /  F{:02}", st.report.spring.peak_ms, st.report.spring.peak_frame),
                rect(ir.left + 8.0, ir.top + 54.0, ir.left + 170.0, ir.top + 70.0),
                &self.f_mono_xs,
                0xA7A49A,
                1.0,
            );
        }

        // Aperture bottom metadata & interactive controls strip
        let plate_w = pr.right - pr.left;
        let narrow_plate = plate_w < 500.0;
        let foot_y = pr.bottom - 50.0;
        self.brush.SetColor(&rgba(0x282A26, 1.0));
        self.dc.DrawLine(pt(pr.left + 14.0, foot_y), pt(pr.right - 14.0, foot_y), &self.brush, 1.0, None);

        let cur_sample = st.report.samples.get(st.focus_idx);
        let cur_dt = cur_sample.map(|s| s.dt_ms).unwrap_or(st.report.nominal_dt_ms);
        let cur_t = cur_sample.map(|s| s.t_ms).unwrap_or(0.0);

        self.text(
            if narrow_plate { "STRIDE" } else { "EXPOSURE STRIDE" },
            rect(pr.left + 16.0, foot_y + 6.0, layout.stride_minus_btn.left - 6.0, foot_y + 20.0),
            &self.f_mono_xs,
            0x828078,
            1.0,
        );
        self.text(
            &format!("Every {} f", st.stride),
            rect(pr.left + 16.0, foot_y + 21.0, layout.stride_minus_btn.left - 6.0, foot_y + 41.0),
            &self.f_ui_bold,
            0xECE9E0,
            1.0,
        );

        // [-] and [+] stride keycaps
        for (btn, sym) in [(layout.stride_minus_btn, "−"), (layout.stride_plus_btn, "+")] {
            self.brush.SetColor(&rgba(0x232521, 1.0));
            self.dc.FillRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 3.0), &self.brush);
            self.brush.SetColor(&rgba(0x3B3E38, 1.0));
            self.dc.DrawRoundedRectangle(&rrect(btn.left, btn.top, btn.right, btn.bottom, 3.0), &self.brush, 1.0, None);
            self.text_center(sym, btn, &self.f_mono_sm, 0xECE9E0, 1.0);
        }

        // Time shear toggle keycap
        self.brush.SetColor(&rgba(if st.time_shear { 0x2A2D27 } else { 0x1D1F1C }, 1.0));
        self.dc.FillRoundedRectangle(&rrect(layout.shear_btn.left, layout.shear_btn.top, layout.shear_btn.right, layout.shear_btn.bottom, 3.0), &self.brush);
        self.brush.SetColor(&rgba(if st.time_shear { p.accent_signal } else { 0x3B3E38 }, 0.85));
        self.dc.DrawRoundedRectangle(&rrect(layout.shear_btn.left, layout.shear_btn.top, layout.shear_btn.right, layout.shear_btn.bottom, 3.0), &self.brush, 1.0, None);
        self.text_center(
            if narrow_plate {
                if st.time_shear { "Shear ↑ [S]" } else { "Flat [S]" }
            } else if st.time_shear {
                "Time shear ↑ [S]"
            } else {
                "Flat plate [S]"
            },
            layout.shear_btn,
            &self.f_mono_xs,
            0xECE9E0,
            1.0,
        );

        // Right-aligned live focus frame readout (concise when plate is narrow)
        let focus_txt = if narrow_plate {
            format!("F{:02} · {:.0} ms", st.focus_idx, cur_t)
        } else {
            format!("F{:02}  ·  {:.1} ms  ·  dt {:.2} ms", st.focus_idx, cur_t, cur_dt)
        };
        self.text_right(
            &focus_txt,
            rect(layout.shear_btn.right + 8.0, foot_y + 15.0, pr.right - 14.0, foot_y + 37.0),
            if narrow_plate { &self.f_mono_xs } else { &self.f_mono_sm },
            0xECE9E0,
            1.0,
        );
    }

    unsafe fn draw_four_witnesses_lens(&self, st: &RenderState<'_>, layout: &Layout, p: &Palette) {
        let pr = layout.plate_rect;
        let w = &st.report.witness;

        // Header + Giant "X of Y" verdict
        self.text("30 FPS RECORDING SURVIVAL PROOF  ·  SIMULATION", rect(pr.left + 22.0, pr.top + 14.0, pr.right - 160.0, pr.top + 30.0), &self.f_mono_xs, 0x9C9A90, 1.0);
        let subtitle = if w.is_uniform_clock {
            format!("A {:.0} fps recording catches this cue in {} of {} start phases · drag Simulated hold or ←/→", w.target_fps, w.caught_count, w.active_phases)
        } else {
            format!("Irregular capture timing ({:.0} fps est.) · uniform 30 fps phase simulation", w.source_fps)
        };
        self.text(&subtitle, rect(pr.left + 22.0, pr.top + 32.0, pr.right - 148.0, pr.top + 50.0), &self.f_ui, 0xB8B4A8, 1.0);

        let verdict_col = if w.caught_count == w.active_phases { 0x7ED3A6 } else { p.accent_signal };
        self.text_right(
            &format!("{} of {}", w.caught_count, w.active_phases),
            rect(pr.right - 150.0, pr.top + 12.0, pr.right - 22.0, pr.top + 50.0),
            &self.f_giant,
            verdict_col,
            1.0,
        );

        // 24-tick Source Negative Strip centered around cue_start
        let strip = layout.witness_strip_rect;
        let ticks = 24usize;
        let win_start = w.cue_start.saturating_sub(9);
        let cell_w = (strip.right - strip.left) / (ticks as f32);
        let cue_end_rel = (w.cue_start - win_start + w.total_cue_ticks()).min(ticks);
        let cue_start_rel = (w.cue_start - win_start).min(ticks);

        // Draggable Braun signal-orange hold bar & tab above strip
        let bar_x0 = strip.left + (cue_start_rel as f32) * cell_w;
        let bar_x1 = strip.left + (cue_end_rel as f32) * cell_w;
        self.brush.SetColor(&rgba(p.accent_signal, 1.0));
        self.dc.FillRectangle(&rect(bar_x0, strip.top - 10.0, bar_x1.max(bar_x0 + 6.0), strip.top - 5.0), &self.brush);
        self.dc.FillRoundedRectangle(&rrect(bar_x1 - 5.0, strip.top - 16.0, bar_x1 + 5.0, strip.top - 2.0, 2.0), &self.brush);

        for i in 0..ticks {
            let abs_idx = win_start + i;
            let in_cue = abs_idx >= w.cue_start && abs_idx < w.cue_start + w.total_cue_ticks();
            let cx0 = strip.left + (i as f32) * cell_w + 1.0;
            let cx1 = strip.left + ((i + 1) as f32) * cell_w - 1.0;
            self.brush.SetColor(&rgba(if in_cue { 0x35251A } else { 0x1F221E }, 1.0));
            self.dc.FillRectangle(&rect(cx0, strip.top, cx1, strip.bottom), &self.brush);
            self.brush.SetColor(&rgba(if in_cue { p.accent_signal } else { 0x343832 }, 1.0));
            self.dc.DrawRectangle(&rect(cx0, strip.top, cx1, strip.bottom), &self.brush, if in_cue { 1.4 } else { 0.8 }, None);
            let mid_x = (cx0 + cx1) * 0.5;
            let mid_y = (strip.top + strip.bottom) * 0.5;
            self.brush.SetColor(&rgba(if in_cue { p.accent_signal } else { 0x5B5F57 }, 1.0));
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: pt(mid_x, mid_y), radiusX: if in_cue { 4.2 } else { 2.4 }, radiusY: if in_cue { 4.2 } else { 2.4 } }, &self.brush);
            if i % 2 == 0 || in_cue {
                self.text_center(&format!("{:02}", abs_idx), rect(cx0 - 2.0, strip.bottom + 2.0, cx1 + 2.0, strip.bottom + 16.0), &self.f_mono_xs, if in_cue { p.accent_signal } else { 0x74766E }, 1.0);
            }
        }

        // 4 Witness Camera Contact-Print Rows
        let rows_top = strip.bottom + 28.0;
        let rows_h = (pr.bottom - 48.0 - rows_top).max(120.0);
        let row_h = rows_h / (w.active_phases.max(1) as f32);
        let ratio = w.ratio.max(1);

        for phase in 0..w.active_phases.min(4) {
            let ry0 = rows_top + (phase as f32) * row_h;
            let ry1 = ry0 + row_h - 6.0;
            let caught = w.phase_caught[phase].is_some();

            self.brush.SetColor(&rgba(0x181A17, 1.0));
            self.dc.FillRoundedRectangle(&rrect(pr.left + 20.0, ry0, pr.right - 20.0, ry1, 4.0), &self.brush);
            self.brush.SetColor(&rgba(if caught { 0x3D3428 } else { 0x272A25 }, 1.0));
            self.dc.DrawRoundedRectangle(&rrect(pr.left + 20.0, ry0, pr.right - 20.0, ry1, 4.0), &self.brush, 1.0, None);

            self.text(&format!("Camera {}", phase), rect(pr.left + 32.0, ry0 + 6.0, pr.left + 122.0, ry0 + 24.0), &self.f_ui_bold, 0xECE9E0, 1.0);
            self.text(&format!("{}n + {}", ratio, phase), rect(pr.left + 32.0, ry0 + 24.0, pr.left + 122.0, ry1), &self.f_mono_xs, 0x82847C, 1.0);

            // Sampled photographic contact-sheet thumbnails along this witness strip
            let tiles_x0 = pr.left + 122.0;
            let tiles_x1 = pr.right - 118.0;
            let tile_count = (ticks / ratio).max(4);
            let tw = (tiles_x1 - tiles_x0) / (tile_count as f32);
            let cue_frame_idx = w.cue_start.min(st.frames.len().saturating_sub(1));
            for k in 0..tile_count {
                let sample_idx = win_start + k * ratio + phase;
                let hit_cue = sample_idx >= w.cue_start
                    && sample_idx < w.cue_start + w.total_cue_ticks()
                    && sample_idx < st.frames.len();
                let tx0 = tiles_x0 + (k as f32) * tw + 3.0;
                let tx1 = tiles_x0 + ((k + 1) as f32) * tw - 3.0;
                let ty0 = ry0 + 5.0;
                let ty1 = ry1 - 5.0;
                self.brush.SetColor(&rgba(if hit_cue { 0x2F2016 } else { 0x161815 }, 1.0));
                self.dc.FillRoundedRectangle(&rrect(tx0, ty0, tx1, ty1, 3.0), &self.brush);

                // Draw real captured frame thumbnail (or held cue exposure when inside simulated hold!)
                let display_idx = if hit_cue {
                    cue_frame_idx
                } else {
                    sample_idx.min(st.frames.len().saturating_sub(1))
                };
                let thumb_box = rect(tx0 + 2.0, ty0 + 2.0, tx1 - 2.0, (ty1 - 14.0).max(ty0 + 8.0));
                if let Some((_, bmp, bw, bh)) = self.cached_witness_thumbs.1.iter().find(|t| t.0 == display_idx) {
                    let dst = fit_aspect(thumb_box, *bw as f32, *bh as f32);
                    self.dc.DrawBitmap(bmp, Some(&dst), if hit_cue { 1.0 } else { 0.78 }, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                }

                // Frame number strip along bottom film edge of tile
                self.brush.SetColor(&rgba(if hit_cue { 0x3A2315 } else { 0x1B1D1A }, 0.92));
                self.dc.FillRectangle(&rect(tx0 + 1.0, (ty1 - 13.0).max(ty0 + 4.0), tx1 - 1.0, ty1 - 1.0), &self.brush);
                self.text_center(
                    &format!("F{:02}", sample_idx),
                    rect(tx0, (ty1 - 14.0).max(ty0), tx1, ty1),
                    &self.f_mono_xs,
                    if hit_cue { 0xF5B762 } else { 0x7A7D75 },
                    1.0,
                );
                if hit_cue {
                    self.brush.SetColor(&rgba(p.accent_signal, 1.0));
                    self.dc.DrawRoundedRectangle(&rrect(tx0, ty0, tx1, ty1, 3.0), &self.brush, 1.6, None);
                } else {
                    self.brush.SetColor(&rgba(0x2D302B, 0.9));
                    self.dc.DrawRoundedRectangle(&rrect(tx0, ty0, tx1, ty1, 3.0), &self.brush, 0.8, None);
                }
            }

            // Status pill on right
            let status_txt = if caught { "● CAUGHT" } else { "○ MISSED" };
            self.text_right(
                status_txt,
                rect(pr.right - 114.0, ry0 + (row_h - 24.0) * 0.5, pr.right - 26.0, ry1),
                &self.f_mono_sm,
                if caught { 0xF5B762 } else { 0x6D7068 },
                1.0,
            );
        }

        // Bottom caption inside aperture (honest simulation status!)
        let base_ms = (w.base_cue_ticks as f64) * st.report.nominal_dt_ms;
        let hold_ms = (w.total_cue_ticks() as f64) * st.report.nominal_dt_ms;
        let footer = if w.virtual_hold_ticks > 0 {
            format!("Simulated hold: {:.2} → {:.2} ms ({} ticks) · Original capture unchanged · [ / ] move cue", base_ms, hold_ms, w.total_cue_ticks())
        } else {
            format!("Captured cue: {} ticks ({:.2} ms) · Drag amber handle or ←/→ to simulate hold · [ / ] move cue", w.total_cue_ticks(), hold_ms)
        };
        self.text(
            &footer,
            rect(pr.left + 22.0, pr.bottom - 32.0, pr.right - 22.0, pr.bottom - 12.0),
            &self.f_mono_xs,
            0x9C9A90,
            1.0,
        );
    }

    unsafe fn draw_curve_bench(&self, st: &RenderState<'_>, layout: &Layout, p: &Palette) {
        let cr = layout.curve_rect;
        let gx0 = cr.left + 32.0;
        let gx1 = cr.right - 8.0;
        let gy0 = cr.bottom - 20.0;
        let plot_h = (gy0 - (cr.top + 12.0)).max(40.0);
        let gy1 = cr.top + 12.0 + (plot_h * 0.20).max(16.0);

        self.text("x(t) / normalized", rect(cr.left, cr.top - 10.0, cr.left + 170.0, cr.top + 8.0), &self.f_mono_xs, p.ink_muted, 1.0);
        let has_curve = !st.report.samples.is_empty() && st.report.recommended_model != ModelKind::LowDisplacement;
        let r2_val = match st.report.recommended_model {
            ModelKind::Spring => st.report.spring.r_squared,
            ModelKind::CubicBezier => st.report.bezier.r_squared,
            ModelKind::LowDisplacement => 0.0,
        };
        let r2_label = if !has_curve {
            "R² —".to_string()
        } else if r2_val < 0.0 {
            "R² < 0 (multi-phase)".to_string()
        } else {
            format!("R² {:.4}", r2_val)
        };
        self.text_right(
            &r2_label,
            rect(cr.right - 170.0, cr.top - 10.0, cr.right, cr.top + 8.0),
            &self.f_mono_xs,
            if has_curve && r2_val >= 0.5 { p.ink_primary } else { p.ink_muted },
            1.0,
        );

        // Lift 0.0 baseline slightly only when capture contains negative/return displacement
        let has_neg = has_curve && st.report.samples.iter().any(|s| s.norm_u < -0.04);
        let y_zero = if has_neg { gy0 - 22.0 } else { gy0 };
        let y_unit = (y_zero - gy1).max(24.0);

        // Reference axes (0.0, 0.5, 1.0)
        for (val, lbl, dashed) in [(0.0_f32, "0.0", false), (0.5_f32, "0.5", false), (1.0_f32, "1.0", true)] {
            let y = y_zero - val * y_unit;
            self.brush.SetColor(&rgba(p.hairline, if dashed { 1.0 } else { 0.65 }));
            if dashed {
                let mut x = gx0;
                while x < gx1 {
                    self.dc.DrawLine(pt(x, y), pt((x + 5.0).min(gx1), y), &self.brush, 1.0, None);
                    x += 9.0;
                }
            } else {
                self.dc.DrawLine(pt(gx0, y), pt(gx1, y), &self.brush, 1.0, None);
            }
            self.text(lbl, rect(cr.left, y - 7.0, gx0 - 4.0, y + 9.0), &self.f_mono_xs, p.ink_muted, 1.0);
        }

        if !has_curve {
            self.text("0", rect(gx0, gy0 + 4.0, gx0 + 30.0, cr.bottom), &self.f_mono_xs, p.ink_muted, 1.0);
            let dur_lbl = if st.frames.is_empty() {
                "—".to_string()
            } else {
                format!("{:.0} ms", st.report.duration_ms)
            };
            self.text_right(
                &dur_lbl,
                rect(gx1 - 76.0, gy0 + 4.0, gx1, cr.bottom),
                &self.f_mono_xs,
                p.ink_muted,
                1.0,
            );
            self.text_center(
                if st.frames.is_empty() { "Load a capture or press F1–F4" } else { "No measurable spatial travel (< 4 px)" },
                rect(gx0, gy1, gx1, gy0),
                &self.f_mono_xs,
                p.ink_muted,
                1.0,
            );
            return;
        }

        // Shared active-motion time window [t0 .. t1] so fitted curve and tracked dots align identically
        let start = st.report.active_start.min(st.report.samples.len() - 1);
        let end = st.report.active_end.min(st.report.samples.len() - 1);
        let t0 = st.report.samples[start].t_ms;
        let t1 = st.report.samples[end].t_ms;
        let active_span_ms = (t1 - t0).max(1.0);
        let dur_sec = active_span_ms / 1000.0;

        self.text("0 ms", rect(gx0, gy0 + 4.0, gx0 + 48.0, cr.bottom), &self.f_mono_xs, p.ink_muted, 1.0);
        self.text_right(&format!("{:.0} ms", active_span_ms), rect(gx1 - 76.0, gy0 + 4.0, gx1, cr.bottom), &self.f_mono_xs, p.ink_muted, 1.0);

        let u_min_clamp = if has_neg { -((gy0 - y_zero - 3.0) / y_unit) } else { -0.02 };
        let u_max_clamp = ((y_zero - (cr.top + 8.0)) / y_unit).clamp(1.15, 1.38);

        // Clip plotted stroke and dots strictly inside graph bounds so they can never touch the puck bench below
        self.dc.PushAxisAlignedClip(
            &rect(gx0 - 6.0, cr.top + 4.0, gx1 + 6.0, gy0 + 3.0),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        // Fitted curve polyline
        self.brush.SetColor(&rgba(p.ink_primary, 1.0));
        let mut prev = None;
        for step in 0..=96 {
            let frac = step as f64 / 96.0;
            let val = match st.report.recommended_model {
                ModelKind::Spring => eval_spring(frac * dur_sec, st.report.spring.stiffness, st.report.spring.damping, st.report.spring.mass),
                ModelKind::CubicBezier => eval_cubic_bezier(frac, st.report.bezier.x1, st.report.bezier.y1, st.report.bezier.x2, st.report.bezier.y2),
                ModelKind::LowDisplacement => 0.0,
            };
            let clamped = (val as f32).clamp(u_min_clamp, u_max_clamp);
            let cur = pt(gx0 + (frac as f32) * (gx1 - gx0), y_zero - clamped * y_unit);
            if let Some(p0) = prev {
                self.dc.DrawLine(p0, cur, &self.brush, 2.0, None);
            }
            prev = Some(cur);
        }

        // Tracked sample dots & Braun signal-orange focus stem
        let stride_pts = ((end - start) / 36).max(1);
        let mut focus_pt: Option<(Vector2, usize, f64)> = None;
        for (k, s) in st.report.samples[start..=end].iter().enumerate() {
            let is_focus = s.frame_idx == st.focus_idx;
            if !is_focus && !s.is_dropped && !s.is_duplicate && k % stride_pts != 0 {
                continue;
            }
            let frac = ((s.t_ms - t0) / active_span_ms).clamp(0.0, 1.0) as f32;
            let u = (s.norm_u as f32).clamp(u_min_clamp, u_max_clamp);
            let c = pt(gx0 + frac * (gx1 - gx0), y_zero - u * y_unit);
            let col = if is_focus || s.is_dropped {
                p.accent_signal
            } else if s.is_duplicate {
                p.accent_stall
            } else {
                p.ink_primary
            };
            let rad = if is_focus { 4.2 } else { 2.1 };
            self.brush.SetColor(&rgba(col, 1.0));
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: rad, radiusY: rad }, &self.brush);
            if is_focus {
                focus_pt = Some((c, s.frame_idx, s.t_ms - t0));
            }
        }
        self.dc.PopAxisAlignedClip();

        if let Some((c, fidx, dt_ms)) = focus_pt {
            let above = c.Y > gy0 - 34.0;
            let tag_y = if above {
                (c.Y - 26.0).max(cr.top + 10.0)
            } else {
                (c.Y + 20.0).min(gy0 - 16.0)
            };
            self.brush.SetColor(&rgba(p.accent_signal, 1.0));
            if above {
                self.dc.DrawLine(pt(c.X, c.Y - 4.5), pt(c.X, tag_y + 15.0), &self.brush, 1.1, None);
            } else {
                self.dc.DrawLine(pt(c.X, c.Y + 4.5), pt(c.X, tag_y), &self.brush, 1.1, None);
            }
            let lbl = format!("F{:02} · {:.0}ms", fidx, dt_ms);
            let lw = (lbl.len() as f32) * 6.5 + 8.0;
            let fx = (c.X + 4.0).min(gx1 - lw);
            self.brush.SetColor(&rgba(p.chassis_bg, 0.92));
            self.dc.FillRoundedRectangle(&rrect(fx - 2.0, tag_y - 1.0, fx + lw, tag_y + 15.0, 2.5), &self.brush);
            self.text(&lbl, rect(fx, tag_y, fx + lw, tag_y + 15.0), &self.f_mono_xs, p.accent_signal, 1.0);
        }
    }

    unsafe fn draw_live_spring_puck(&self, st: &RenderState<'_>, layout: &Layout, p: &Palette) {
        let rail = layout.puck_rail_rect;
        // Hairline above puck bench
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawLine(pt(rail.left, rail.top - 26.0), pt(rail.right, rail.top - 26.0), &self.brush, 1.0, None);

        self.text("Live spring test puck", rect(rail.left, rail.top - 20.0, rail.left + 210.0, rail.top - 1.0), &self.f_h2, p.ink_primary, 1.0);
        self.text_right(
            if st.reduce_motion { "REDUCE MOTION" } else { "SPACE / DRAG TO INTERRUPT" },
            rect(rail.right - 200.0, rail.top - 18.0, rail.right, rail.top - 2.0),
            &self.f_mono_xs,
            p.ink_muted,
            1.0,
        );

        // Machined recessed groove
        self.brush.SetColor(&rgba(p.chassis_recess, 1.0));
        self.dc.FillRoundedRectangle(&rrect(rail.left, rail.top, rail.right, rail.bottom, 5.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(rail.left, rail.top, rail.right, rail.bottom, 5.0), &self.brush, 1.0, None);

        let track_x0 = rail.left + 20.0;
        let track_x1 = rail.right - 20.0;
        let track_y = (rail.top + rail.bottom) * 0.5;
        self.brush.SetColor(&rgba(p.ink_muted, 0.55));
        self.dc.DrawLine(pt(track_x0, track_y), pt(track_x1, track_y), &self.brush, 1.2, None);

        // Engraved millimeter scale ticks inside rail
        for i in 0..=16 {
            let tx = track_x0 + (i as f32 / 16.0) * (track_x1 - track_x0);
            let th = if i % 4 == 0 { 6.0 } else { 3.0 };
            self.dc.DrawLine(pt(tx, track_y - th - 2.0), pt(tx, track_y - 2.0), &self.brush, 0.9, None);
        }

        // Braun signal-orange target stop marker
        let target_x = track_x0 + st.puck_target.clamp(0.08, 0.92) * (track_x1 - track_x0);
        self.brush.SetColor(&rgba(p.accent_signal, 1.0));
        self.dc.DrawLine(pt(target_x, rail.top + 6.0), pt(target_x, rail.bottom - 6.0), &self.brush, 2.0, None);

        // Sculpted knurled metal puck
        let px = track_x0 + (0.08 + st.puck_pos.clamp(-0.06, 1.06) * 0.84) * (track_x1 - track_x0);
        let rad = 12.5_f32;
        self.brush.SetColor(&rgba(0x2B2D29, 1.0));
        self.dc.FillEllipse(&D2D1_ELLIPSE { point: pt(px, track_y), radiusX: rad, radiusY: rad }, &self.brush);
        self.brush.SetColor(&rgba(0x52554E, 1.0));
        self.dc.DrawEllipse(&D2D1_ELLIPSE { point: pt(px, track_y), radiusX: rad, radiusY: rad }, &self.brush, 1.2, None);
        // Inner knurling radial notches
        self.brush.SetColor(&rgba(0xB9B6AC, 0.55));
        for k in 0..12 {
            let ang = (k as f32) * std::f32::consts::TAU / 12.0;
            self.dc.DrawLine(
                pt(px + ang.cos() * 7.5, track_y + ang.sin() * 7.5),
                pt(px + ang.cos() * 10.5, track_y + ang.sin() * 10.5),
                &self.brush,
                0.9,
                None,
            );
        }
        // Center bright index pointer
        self.brush.SetColor(&rgba(0xF4F1E8, 1.0));
        self.dc.DrawLine(pt(px, track_y), pt(px + 5.5, track_y - 4.0), &self.brush, 1.6, None);
    }

    unsafe fn draw_spec_and_copy(&self, st: &RenderState<'_>, layout: &Layout, p: &Palette) {
        let sr = layout.spec_rect;
        let x = sr.left;
        let r = sr.right;
        let y = sr.top;

        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawLine(pt(x, y - 2.0), pt(r, y - 2.0), &self.brush, 1.0, None);

        let has_motion = !st.frames.is_empty() && st.report.recommended_model != ModelKind::LowDisplacement;
        let model_hdr = if st.frames.is_empty() {
            "NO CAPTURE LOADED".to_string()
        } else {
            st.report.recommended_model.label().to_uppercase()
        };
        let conf_hdr = if st.frames.is_empty() {
            "READY".to_string()
        } else if st.report.recommended_model == ModelKind::LowDisplacement {
            "TEMPORAL CUE".to_string()
        } else if st.report.confidence < 0.25 {
            "LOW FIT / MULTI-PHASE".to_string()
        } else {
            format!("CONFIDENCE {:.0}%", st.report.confidence * 100.0)
        };
        self.text(&model_hdr, rect(x, y + 2.0, r - 120.0, y + 16.0), &self.f_mono_xs, p.ink_secondary, 1.0);
        self.text_right(&conf_hdr, rect(r - 140.0, y + 2.0, r, y + 16.0), &self.f_mono_xs, p.ink_muted, 1.0);

        let param_line = match st.report.recommended_model {
            ModelKind::Spring if has_motion => {
                let sp = &st.report.spring;
                format!("k {:>5.1}    c {:>4.1}    m {:.1}", sp.stiffness, sp.damping, sp.mass)
            }
            ModelKind::CubicBezier if has_motion => {
                let bz = &st.report.bezier;
                let s = st.report.active_start.min(st.report.samples.len().saturating_sub(1));
                let e = st.report.active_end.min(st.report.samples.len().saturating_sub(1));
                let dur = (st.report.samples.get(e).map(|x| x.t_ms).unwrap_or(0.0)
                    - st.report.samples.get(s).map(|x| x.t_ms).unwrap_or(0.0))
                .max(1.0);
                format!("({:.2}, {:.2}, {:.2}, {:.2})  {:.0}ms", bz.x1, bz.y1, bz.x2, bz.y2, dur)
            }
            _ if !st.frames.is_empty() => "Brightness changed; position did not".to_string(),
            _ => "—  No spatial curve".to_string(),
        };
        self.text(
            &param_line,
            rect(x, y + 18.0, r, y + 38.0),
            if (r - x) < 330.0 { &self.f_mono_sm } else { &self.f_mono_lg },
            if has_motion { p.ink_primary } else { p.ink_muted },
            1.0,
        );

        // Recessed multi-line formatted code snippet well (shows real copyable CSS/SwiftUI/Framer/Rust!)
        let code_box = rect(x, y + 40.0, r, sr.bottom);
        if code_box.bottom - code_box.top >= 20.0 {
            self.brush.SetColor(&rgba(p.chassis_recess, 0.92));
            self.dc.FillRoundedRectangle(&rrect(code_box.left, code_box.top, code_box.right, code_box.bottom, 4.0), &self.brush);
            self.brush.SetColor(&rgba(p.hairline, 0.85));
            self.dc.DrawRoundedRectangle(&rrect(code_box.left, code_box.top, code_box.right, code_box.bottom, 4.0), &self.brush, 0.9, None);

            let snippet = if st.frames.is_empty() {
                "/* Load a specimen (F1–F4), capture a window (W),\n   or drop a PNG sequence folder to extract code. */".to_string()
            } else {
                format_code_snippet(st.report, st.code_format)
            };
            let _ = self.f_mono_xs.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            self.text(
                &snippet,
                rect(code_box.left + 8.0, code_box.top + 5.0, code_box.right - 8.0, code_box.bottom - 4.0),
                &self.f_mono_xs,
                if has_motion { p.ink_secondary } else { p.ink_muted },
                1.0,
            );
            let _ = self.f_mono_xs.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        }

        let compact_w = layout.w < 960.0;
        for (i, fmt) in CodeFormat::ALL.iter().enumerate() {
            let b = layout.fmt_btns[i];
            let active = st.code_format == *fmt;
            self.brush.SetColor(&rgba(if active { p.switch_active_bg } else { p.keycap_bg }, 1.0));
            self.dc.FillRoundedRectangle(&rrect(b.left, b.top, b.right, b.bottom, 4.0), &self.brush);
            self.brush.SetColor(&rgba(p.hairline, 1.0));
            self.dc.DrawRoundedRectangle(&rrect(b.left, b.top, b.right, b.bottom, 4.0), &self.brush, 1.0, None);
            let lbl = if compact_w && *fmt == CodeFormat::SwiftUi {
                "Swift"
            } else {
                fmt.label()
            };
            self.text_center(lbl, b, &self.f_mono_xs, if active { p.switch_active_fg } else { p.ink_secondary }, 1.0);
        }

        // Copy button (quiet keycap when there is no spatial motion curve to copy)
        let cb = layout.copy_btn;
        if has_motion {
            self.brush.SetColor(&rgba(p.accent_signal, 1.0));
            self.dc.FillRoundedRectangle(&rrect(cb.left, cb.top, cb.right, cb.bottom, 4.0), &self.brush);
            self.text_center(
                if compact_w { "Copy" } else { "Copy  Ctrl+C" },
                cb,
                &self.f_mono_xs,
                0xFFFDF8,
                1.0,
            );
        } else {
            self.brush.SetColor(&rgba(p.keycap_bg, 0.7));
            self.dc.FillRoundedRectangle(&rrect(cb.left, cb.top, cb.right, cb.bottom, 4.0), &self.brush);
            self.brush.SetColor(&rgba(p.hairline, 0.8));
            self.dc.DrawRoundedRectangle(&rrect(cb.left, cb.top, cb.right, cb.bottom, 4.0), &self.brush, 1.0, None);
            self.text_center(
                if compact_w { "Copy" } else { "Copy  Ctrl+C" },
                cb,
                &self.f_mono_xs,
                p.ink_muted,
                0.75,
            );
        }
    }

    unsafe fn draw_cadence_ruler(&self, st: &RenderState<'_>, layout: &Layout, sep_y: f32, p: &Palette) {
        let rr = layout.ruler_rect;
        let compact_w = layout.w < 960.0;
        let empty = st.frames.is_empty();

        self.text("03   /   TIME BASE", rect(rr.left, sep_y + 4.0, rr.left + 180.0, sep_y + 17.0), &self.f_mono_xs, p.ink_secondary, 1.0);
        let ruler_title = if empty {
            "Cadence ruler".to_string()
        } else {
            format!("{:.0} Hz cadence ruler", st.report.effective_fps.max(1.0))
        };
        self.text(
            &ruler_title,
            rect(rr.left, sep_y + 16.0, rr.left + 250.0, sep_y + 44.0),
            &self.f_h1,
            p.ink_primary,
            1.0,
        );

        let mid_x = rr.left + if empty { 172.0 } else { 254.0 };
        if empty {
            self.text(
                "No capture loaded",
                rect(mid_x, sep_y + 24.0, mid_x + 180.0, sep_y + 41.0),
                &self.f_mono_sm,
                p.ink_muted,
                1.0,
            );
        } else {
            self.text(
                &format!("{:.2} ms nominal", st.report.nominal_dt_ms),
                rect(mid_x, sep_y + 24.0, mid_x + 136.0, sep_y + 41.0),
                &self.f_mono_sm,
                p.ink_secondary,
                1.0,
            );
            if !compact_w {
                self.text(
                    &format!("× {} drop", st.report.dropped_count),
                    rect(mid_x + 140.0, sep_y + 24.0, mid_x + 226.0, sep_y + 41.0),
                    &self.f_mono_sm,
                    if st.report.dropped_count > 0 { p.accent_signal } else { p.ink_muted },
                    1.0,
                );
                self.text(
                    &format!("= {} stall", st.report.duplicate_count),
                    rect(mid_x + 230.0, sep_y + 24.0, mid_x + 320.0, sep_y + 41.0),
                    &self.f_mono_sm,
                    if st.report.duplicate_count > 0 { p.accent_stall } else { p.ink_muted },
                    1.0,
                );
            } else {
                self.text(
                    &format!("×{} drop  ={} stall", st.report.dropped_count, st.report.duplicate_count),
                    rect(mid_x + 128.0, sep_y + 24.0, layout.witness_badge_btn.left - 8.0, sep_y + 41.0),
                    &self.f_mono_xs,
                    if st.report.dropped_count > 0 { p.accent_signal } else { p.ink_muted },
                    1.0,
                );
            }
        }

        // Quick 30fps Proof badge button on right
        let wb = layout.witness_badge_btn;
        self.brush.SetColor(&rgba(p.keycap_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(wb.left, wb.top, wb.right, wb.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(wb.left, wb.top, wb.right, wb.bottom, 4.0), &self.brush, 1.0, None);
        if empty {
            for i in 0..4 {
                let bx = wb.left + 12.0 + (i as f32) * 6.0;
                self.brush.SetColor(&rgba(p.ink_muted, 0.35));
                self.dc.FillRectangle(&rect(bx, wb.top + 13.0, bx + 3.5, wb.bottom - 9.0), &self.brush);
            }
            self.text("30fps Proof: —", rect(wb.left + 42.0, wb.top + 6.0, wb.right - 8.0, wb.bottom - 4.0), &self.f_ui_bold, p.ink_muted, 1.0);
        } else {
            let phases = st.report.witness.active_phases.min(4);
            for (i, slot) in st.report.witness.phase_caught.iter().enumerate().take(phases) {
                let caught = slot.is_some();
                let bx = wb.left + 12.0 + (i as f32) * 6.0;
                self.brush.SetColor(&rgba(if caught { p.ink_primary } else { p.accent_signal }, if caught { 0.95 } else { 0.72 }));
                self.dc.FillRectangle(&rect(bx, wb.top + if caught { 9.0 } else { 15.0 }, bx + 3.5, wb.bottom - 9.0), &self.brush);
            }
            self.text(
                &format!("30fps Proof: {}/{}", st.report.witness.caught_count, st.report.witness.active_phases),
                rect(wb.left + 42.0, wb.top + 6.0, wb.right - 8.0, wb.bottom - 4.0),
                &self.f_ui_bold,
                p.ink_primary,
                1.0,
            );
        }

        // Recessed cadence trough (frame tick indices sit cleanly INSIDE bottom edge of trough)
        self.brush.SetColor(&rgba(p.chassis_recess, 1.0));
        self.dc.FillRoundedRectangle(&rrect(rr.left, rr.top, rr.right, rr.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 0.85));
        self.dc.DrawRoundedRectangle(&rrect(rr.left, rr.top, rr.right, rr.bottom, 4.0), &self.brush, 1.0, None);

        let n = st.report.samples.len();
        if n == 0 {
            self.text_center("No frame cadence samples", rr, &self.f_mono_xs, p.ink_muted, 1.0);
        } else {
            let inner_x0 = rr.left + 14.0;
            let inner_x1 = rr.right - 14.0;
            let base_y = rr.bottom - 18.0;
            let max_h = (base_y - rr.top - 14.0).max(16.0);
            let step_w = (inner_x1 - inner_x0) / (n as f32);
            let bar_w = (step_w * 0.44).clamp(1.6, 5.5);

            self.brush.SetColor(&rgba(p.hairline, 1.0));
            self.dc.DrawLine(pt(inner_x0, base_y), pt(inner_x1, base_y), &self.brush, 1.0, None);

            for (i, s) in st.report.samples.iter().enumerate() {
                let cx = inner_x0 + ((i as f32) + 0.5) * step_w;
                let ratio = (s.dt_ms / (st.report.nominal_dt_ms.max(1.0) * 2.4)).clamp(0.28, 1.0) as f32;
                let bh = if s.is_dropped {
                    max_h * ratio.max(0.84)
                } else if i == st.focus_idx {
                    max_h * 0.64
                } else {
                    max_h * (0.36 * ratio + 0.14)
                };
                let col = if s.is_dropped {
                    p.accent_signal
                } else if s.is_duplicate {
                    p.accent_stall
                } else if i == st.focus_idx {
                    p.ink_primary
                } else {
                    p.ink_secondary
                };
                self.brush.SetColor(&rgba(col, if i == st.focus_idx || s.is_dropped || s.is_duplicate { 1.0 } else { 0.72 }));
                self.dc.FillRectangle(&rect(cx - bar_w * 0.5, base_y - bh, cx + bar_w * 0.5, base_y), &self.brush);

                // Color-blind-safe fault markers above bar
                if s.is_dropped {
                    self.text_center("×", rect(cx - 7.0, base_y - bh - 13.0, cx + 7.0, base_y - bh), &self.f_mono_xs, p.accent_signal, 1.0);
                } else if s.is_duplicate {
                    self.text_center("=", rect(cx - 7.0, base_y - bh - 13.0, cx + 7.0, base_y - bh), &self.f_mono_xs, p.accent_stall, 1.0);
                }
            }

            // Engraved frame index scale INSIDE the trough floor (zero collision with bottom status line!)
            let step_lbl = (n / 8).max(1);
            for i in (0..n).step_by(step_lbl) {
                let cx = inner_x0 + ((i as f32) + 0.5) * step_w;
                self.text(
                    &format!("{:02}", i),
                    rect((cx - 10.0).max(inner_x0), base_y + 2.0, (cx + 18.0).min(inner_x1), rr.bottom - 1.0),
                    &self.f_mono_xs,
                    p.ink_muted,
                    0.9,
                );
            }
        }

        // Dedicated bottom status line below trough (completely clear of ruler ticks at every width!)
        let foot_top = rr.bottom + 4.0;
        let foot_bot = foot_top + 16.0;
        if !compact_w {
            self.text(
                "Click plate to retarget · [A] Auto-Track · Drag ruler/curve to scrub",
                rect(rr.left, foot_top, rr.left + 470.0, foot_bot),
                &self.f_mono_xs,
                p.ink_muted,
                1.0,
            );
        }
        let right_hint = if compact_w {
            format!("{} · ←/→ Step · Ctrl+Z Undo · F11", st.audio_label)
        } else {
            format!("{} · ←/→ Step · Ctrl+Z Undo · F11 Fullscreen", st.audio_label)
        };
        self.text_right(
            &right_hint,
            rect(rr.right - 390.0, foot_top, rr.right, foot_bot),
            &self.f_mono_xs,
            p.ink_muted,
            1.0,
        );
    }

    unsafe fn draw_window_picker_modal(&self, st: &RenderState<'_>, layout: &Layout, p: &Palette) {
        // Dim backdrop
        self.brush.SetColor(&rgba(0x0B0C0A, 0.62));
        self.dc.FillRectangle(&rect(0.0, 0.0, layout.w, layout.h), &self.brush);

        let mr = layout.modal_rect;
        self.brush.SetColor(&rgba(p.chassis_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(mr.left, mr.top, mr.right, mr.bottom, 6.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(mr.left, mr.top, mr.right, mr.bottom, 6.0), &self.brush, 1.5, None);

        self.text("CAPTURE LIVE WINDOWS APP", rect(mr.left + 20.0, mr.top + 14.0, layout.modal_refresh_btn.left - 8.0, mr.top + 30.0), &self.f_mono_xs, p.accent_signal, 1.0);
        self.text("Select a visible window to capture a live motion burst", rect(mr.left + 20.0, mr.top + 32.0, layout.modal_refresh_btn.left - 8.0, mr.top + 52.0), &self.f_h2, p.ink_primary, 1.0);

        // Refresh button
        let rb = layout.modal_refresh_btn;
        self.brush.SetColor(&rgba(p.keycap_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(rb.left, rb.top, rb.right, rb.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(rb.left, rb.top, rb.right, rb.bottom, 4.0), &self.brush, 1.0, None);
        self.text_center("Refresh [R]", rb, &self.f_mono_xs, p.ink_primary, 1.0);

        // Close button
        let cb = layout.modal_close_btn;
        self.brush.SetColor(&rgba(p.keycap_bg, 1.0));
        self.dc.FillRoundedRectangle(&rrect(cb.left, cb.top, cb.right, cb.bottom, 4.0), &self.brush);
        self.brush.SetColor(&rgba(p.hairline, 1.0));
        self.dc.DrawRoundedRectangle(&rrect(cb.left, cb.top, cb.right, cb.bottom, 4.0), &self.brush, 1.0, None);
        self.text_center("Esc", cb, &self.f_mono_xs, p.ink_primary, 1.0);

        if st.window_targets.is_empty() {
            let _ = self.f_ui.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            self.text_center(
                "Open or restore the app you want to measure, then click Refresh — or try a built-in 120 Hz example.",
                rect(mr.left + 36.0, mr.top + 96.0, mr.right - 36.0, mr.bottom - 110.0),
                &self.f_ui,
                p.ink_muted,
                1.0,
            );
            let _ = self.f_ui.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let eb = layout.modal_example_btn;
            self.brush.SetColor(&rgba(p.accent_signal, 1.0));
            self.dc.FillRoundedRectangle(&rrect(eb.left, eb.top, eb.right, eb.bottom, 4.0), &self.brush);
            self.text_center("Try Spring Card", eb, &self.f_ui_bold, 0xFFFDF8, 1.0);
            return;
        }

        for (i, row_r) in layout.modal_rows.iter().enumerate() {
            let Some(wt) = st.window_targets.get(i) else { break };
            let sel = i == st.window_selected;
            self.brush.SetColor(&rgba(if sel { p.switch_active_bg } else { p.chassis_recess }, 1.0));
            self.dc.FillRoundedRectangle(&rrect(row_r.left, row_r.top, row_r.right, row_r.bottom, 4.0), &self.brush);
            let fg = if sel { p.switch_active_fg } else { p.ink_primary };
            let sub = if sel { p.accent_signal } else { p.ink_muted };
            self.text(&wt.title, rect(row_r.left + 12.0, row_r.top + 7.0, row_r.right - 140.0, row_r.bottom - 4.0), &self.f_ui_bold, fg, 1.0);
            self.text_right(&format!("{}×{}  PID {}", wt.width, wt.height, wt.pid), rect(row_r.right - 140.0, row_r.top + 8.0, row_r.right - 12.0, row_r.bottom - 4.0), &self.f_mono_xs, sub, 1.0);
        }

        self.text(
            "↑/↓ Select  ·  Enter Capture 60-frame burst  ·  Click row  ·  Esc Cancel",
            rect(mr.left + 20.0, mr.bottom - 28.0, mr.right - 20.0, mr.bottom - 10.0),
            &self.f_mono_xs,
            p.ink_muted,
            1.0,
        );
    }

    unsafe fn read_backbuffer_rgb(&self) -> Result<Vec<u8>> {
        struct UnmapGuard<'a> {
            ctx: &'a ID3D11DeviceContext,
            res: &'a ID3D11Texture2D,
        }
        impl Drop for UnmapGuard<'_> {
            fn drop(&mut self) {
                unsafe { self.ctx.Unmap(self.res, 0); }
            }
        }
        let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        back.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut stg = None;
        self.dev.CreateTexture2D(&desc, None, Some(&mut stg))?;
        let stg = stg.unwrap();
        self.ctx.CopyResource(&stg, &back);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(&stg, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let _unmap = UnmapGuard { ctx: &self.ctx, res: &stg };
        let min_pitch = (desc.Width as usize).saturating_mul(4);
        if map.pData.is_null() || (map.RowPitch as usize) < min_pitch {
            return Err(Error::new(E_FAIL, "Staging texture returned invalid mapped buffer"));
        }
        let mut rgb = Vec::with_capacity((desc.Width * desc.Height * 3) as usize);
        for y in 0..desc.Height as usize {
            let row = std::slice::from_raw_parts(
                (map.pData as *const u8).add(y * map.RowPitch as usize),
                min_pitch,
            );
            for px in row.as_chunks::<4>().0 {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        Ok(rgb)
    }
}

pub fn fit_aspect(bounds: D2D_RECT_F, src_w: f32, src_h: f32) -> D2D_RECT_F {
    let bw = (bounds.right - bounds.left).max(1.0);
    let bh = (bounds.bottom - bounds.top).max(1.0);
    let scale = (bw / src_w.max(1.0)).min(bh / src_h.max(1.0));
    let dw = src_w * scale;
    let dh = src_h * scale;
    let ox = bounds.left + (bw - dw) * 0.5;
    let oy = bounds.top + (bh - dh) * 0.5;
    rect(ox, oy, ox + dw, oy + dh)
}
