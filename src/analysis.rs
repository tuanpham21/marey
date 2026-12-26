//! Pixel and timing analysis. Coordinates are source pixels, temporal indices are zero based.
use crate::model::*;

const DT: f64 = 1000.0 / 120.0;
fn finite(x: f64, fallback: f64) -> f64 {
    if x.is_finite() {
        x
    } else {
        fallback
    }
}

/// Unit step from rest. Keep the slow pole accurate even for very heavy damping.
pub fn eval_spring(t_sec: f64, stiffness: f64, damping: f64, mass: f64) -> f64 {
    if t_sec.is_nan() || t_sec <= 0. || stiffness <= 0. {
        return 0.;
    }
    if t_sec == f64::INFINITY {
        return 1.;
    }
    let m = finite(mass, 1.).clamp(1e-12, 1e12);
    let k = finite(stiffness, 1.).clamp(1e-12, 1e12);
    let c = finite(damping, 0.).clamp(0., 1e12);
    let w = (k / m).sqrt();
    let z = c / (2. * m * w);
    let u = w * t_sec.min(1e12);
    if z < 0.999 {
        let s = (1. - z * z).sqrt();
        let (sn, cs) = (s * u).sin_cos();
        1. - (-z * u).exp() * (cs + z / s * sn)
    } else if z <= 1.001 {
        1. - (-u).exp() * (1. + u)
    } else {
        let f = z + (z * z - 1.).sqrt();
        let r = 1. / (f * f);
        1. - ((-u / f).exp() - r * (-u * f).exp()) / (1. - r)
    }
}
fn cubic(s: f64, a: f64, b: f64) -> f64 {
    let v = 1. - s;
    3. * v * s * (v * a + s * b) + s * s * s
}
fn parameter(x: f64, a: f64, b: f64) -> f64 {
    let (mut lo, mut hi, mut s) = (0., 1., x);
    for _ in 0..8 {
        let e = cubic(s, a, b) - x;
        if e.abs() < 1e-11 {
            return s;
        }
        if e < 0. {
            lo = s
        } else {
            hi = s
        }
        let v = 1. - s;
        let d = 3. * (v * v * a + 2. * v * s * (b - a) + s * s * (1. - b));
        let next = s - e / d;
        if d <= 1e-10 || !(lo < next && next < hi) {
            break;
        }
        s = next;
    }
    for _ in 0..40 {
        s = (lo + hi) * 0.5;
        if cubic(s, a, b) < x {
            lo = s
        } else {
            hi = s
        }
    }
    (lo + hi) * 0.5
}
pub fn eval_cubic_bezier(t: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    if t.is_nan() || t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let s = parameter(
        t,
        finite(x1, 0.).clamp(0., 1.),
        finite(x2, 1.).clamp(0., 1.),
    );
    cubic(s, finite(y1, 0.), finite(y2, 1.))
}
fn size(w: u32, h: u32) -> Option<usize> {
    (w as usize)
        .checked_mul(h as usize)?
        .checked_mul(4)
        .filter(|&n| n > 0)
}
fn valid(f: &CapturedFrame) -> bool {
    size(f.width, f.height) == Some(f.bgra.len())
}
fn same(a: &CapturedFrame, b: &CapturedFrame) -> bool {
    a.width == b.width && a.height == b.height && valid(a) && valid(b)
}
fn bgr(rgb: u32) -> [u8; 3] {
    [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8]
}
fn paint(dst: &mut [u8], col: u32, alpha: f32) {
    let rgb = bgr(col);
    for j in 0..3 {
        dst[j] = (dst[j] as f32 + (rgb[j] as f32 - dst[j] as f32) * alpha).round() as u8
    }
}
// Antialiased signed-distance rounded rectangle in source pixels.
fn tile(f: &mut CapturedFrame, cx: f32, cy: f32, w: f32, h: f32, r: f32, col: u32) {
    let (hw, hh) = (w.max(1.) / 2., h.max(1.) / 2.);
    let r = r.clamp(0., hw.min(hh));
    for y in ((cy - hh - 1.).max(0.) as u32)..((cy + hh + 2.) as u32).min(f.height) {
        for x in ((cx - hw - 1.).max(0.) as u32)..((cx + hw + 2.) as u32).min(f.width) {
            let dx = (x as f32 - cx).abs() - hw + r;
            let dy = (y as f32 - cy).abs() - hh + r;
            let d = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - r;
            let a = (0.5 - d).clamp(0., 1.);
            if a > 0. {
                let i = (y as usize * f.width as usize + x as usize) * 4;
                paint(&mut f.bgra[i..i + 3], col, a)
            }
        }
    }
}
pub fn generate_specimen(kind: SpecimenKind, width: u32, height: u32) -> Vec<CapturedFrame> {
    use SpecimenKind::*;
    let n = match kind {
        BezierDrawer => 58,
        HitConfirmFlash => 48,
        _ => 72,
    };
    let Some(bytes) = size(width, height) else {
        return vec![];
    };
    if bytes > 1024 * 1024 * 1024 / n {
        return vec![];
    }
    let mut stage = vec![255; bytes];
    for (i, p) in stage.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % width as usize, i / width as usize);
        p[..3].copy_from_slice(&bgr(if x % 32 == 0 || y % 32 == 0 {
            0x20221e
        } else {
            0x141513
        }))
    }
    let (w, h) = (width as f32, height as f32);
    let mut frames: Vec<CapturedFrame> = Vec::with_capacity(n);
    let mut ms = 0.;
    for i in 0..n {
        if i > 0 {
            ms += if kind == JankyScroll && matches!(i, 10 | 23) {
                2.4 * DT
            } else {
                DT
            }
        }
        if kind == JankyScroll && matches!(i, 8 | 16) {
            let mut f = frames[i - 1].clone();
            f.timestamp_ms = ms;
            frames.push(f);
            continue;
        }
        let mut f = CapturedFrame {
            width,
            height,
            timestamp_ms: ms,
            bgra: stage.clone(),
        };
        let t = ms / 1000.;
        let u = match kind {
            SpringCard => eval_spring(t, 290., 17.5, 1.),
            BezierDrawer | JankyScroll => {
                eval_cubic_bezier(i as f64 / (n - 1) as f64, 0.22, 1., 0.36, 1.)
            }
            HitConfirmFlash => 0.,
        } as f32;
        let (x, y) = match kind {
            JankyScroll => (w * 0.5, h * (0.15 + 0.65 * u)),
            HitConfirmFlash => (w * 0.5, h * 0.51),
            _ => (w * (0.13 + 0.65 * u), h * 0.51),
        };
        let a = (w * 0.17).clamp(5., 100.);
        let b = (h * 0.22).clamp(4., 50.);
        if matches!(kind, BezierDrawer | JankyScroll) {
            tile(&mut f, x, y, a, b, 3., 0xd0d1bf);
            tile(&mut f, x - a * 0.34, y, b * 0.15, b * 0.62, 1., 0xa07543);
            for j in 0..3 {
                let ww = a * (0.38 - 0.06 * j as f32);
                tile(
                    &mut f,
                    x - a * 0.15 + ww / 2.,
                    y + b * (j as f32 - 1.) * 0.18,
                    ww,
                    (b * 0.065).max(1.),
                    0.5,
                    0x41463d,
                )
            }
        } else {
            let bg = if kind == HitConfirmFlash {
                0x343930
            } else {
                0xe2dfcf
            };
            tile(&mut f, x, y, a, b, b / 2., 0x987b52);
            tile(&mut f, x, y, a - 2., b - 2., b / 2., bg);
            tile(&mut f, x, y, b * 0.44, b * 0.44, b, 0x705d40);
            tile(&mut f, x, y, b * 0.22, b * 0.22, b, 0x1b211b);
            for j in 0..3 {
                tile(
                    &mut f,
                    x + a * 0.19 + j as f32 * 2.5,
                    y,
                    1.,
                    b * 0.32,
                    0.5,
                    0x858576,
                )
            }
            if kind == HitConfirmFlash && i == 13 {
                tile(&mut f, x, y, b * 0.85, b * 0.85, b, 0xffbd55);
                tile(&mut f, x, y, b * 0.26, b * 0.26, b, 0x51381d)
            }
        }
        frames.push(f)
    }
    frames
}
fn rgbdiff(a: &[u8], b: &[u8]) -> u32 {
    a[0].abs_diff(b[0]) as u32 + a[1].abs_diff(b[1]) as u32 + a[2].abs_diff(b[2]) as u32
}
fn pix(f: &CapturedFrame, x: i32, y: i32) -> &[u8] {
    let i = 4 * (y as usize * f.width as usize + x as usize);
    &f.bgra[i..i + 3]
}
fn energy(a: &CapturedFrame, b: &CapturedFrame) -> f32 {
    if !same(a, b) {
        return 0.;
    }
    let step = ((a.width as f64 * a.height as f64 / 180_000.).sqrt() as usize).max(1);
    let mut sum = 0u64;
    let mut n = 0;
    for y in (0..a.height as usize).step_by(step) {
        for x in (0..a.width as usize).step_by(step) {
            let i = (y * a.width as usize + x) * 4;
            sum += rgbdiff(&a.bgra[i..], &b.bgra[i..]) as u64;
            n += 1
        }
    }
    sum as f32 / (765. * n as f32)
}
type Point = (f64, f64);
fn dist(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return DT;
    }
    v.sort_unstable_by(f64::total_cmp);
    v[(v.len() - 1) / 2] * 0.5 + v[v.len() / 2] * 0.5
}
// Connected changed regions compete by area and *source* texture. A disappearing
// object has source edges; its destination often has only background in the anchor.
fn seed(a: &CapturedFrame, others: &[&CapturedFrame]) -> Point {
    let (w, h) = (a.width as i32, a.height as i32);
    let fallback = ((w - 1) as f64 / 2., (h - 1) as f64 / 2.);
    let others: Vec<_> = others.iter().copied().filter(|f| same(a, f)).collect();
    if others.is_empty() {
        return fallback;
    }
    let s = (w.max(h) / 256).max(1);
    let (cols, rows) = ((w - 1) / s + 1, (h - 1) / s + 1);
    let mut mask = vec![0u8; (cols * rows) as usize];
    let mut maxd = 0;
    for (j, m) in mask.iter_mut().enumerate() {
        let (x, y) = (j as i32 % cols * s, j as i32 / cols * s);
        *m = (others
            .iter()
            .map(|b| rgbdiff(pix(a, x, y), pix(b, x, y)))
            .max()
            .unwrap()
            / 3) as u8;
        maxd = maxd.max(*m)
    }
    let threshold = (maxd / 6).max(3);
    let mut best = (0., fallback);
    let mut stack = vec![];
    for k in 0..mask.len() {
        if mask[k] < threshold {
            continue;
        }
        mask[k] = 0;
        stack.push(k);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        let (mut detail, mut wx, mut wy) = (0., 0., 0.);
        let mut n = 0;
        while let Some(j) = stack.pop() {
            let (c, r) = (j as i32 % cols, j as i32 / cols);
            let (x, y) = (c * s, r * s);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
            let p = pix(a, x, y);
            let weight = (rgbdiff(p, pix(a, (x + s).min(w - 1), y))
                + rgbdiff(p, pix(a, x, (y + s).min(h - 1)))
                + rgbdiff(p, pix(a, (x - s).max(0), y))
                + rgbdiff(p, pix(a, x, (y - s).max(0)))) as f64;
            detail += weight;
            wx += x as f64 * weight;
            wy += y as f64 * weight;
            n += 1;
            for (dx, dy) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
                let (c, r) = (c + dx, r + dy);
                if c >= 0 && r >= 0 && c < cols && r < rows {
                    let z = (r * cols + c) as usize;
                    if mask[z] >= threshold {
                        mask[z] = 0;
                        stack.push(z)
                    }
                }
            }
        }
        let value = detail / (n as f64).sqrt() + 0.2 * (n as f64).sqrt();
        if value > best.0 {
            best = (
                value,
                if detail > 0. {
                    (wx / detail, wy / detail)
                } else {
                    ((x0 + x1) as f64 / 2., (y0 + y1) as f64 / 2.)
                },
            )
        }
    }
    best.1
}
struct Patch {
    taps: Vec<(i32, i32, [u8; 3])>,
    spread: f64,
}
impl Patch {
    fn at(f: &CapturedFrame, x: i32, y: i32) -> Self {
        let step = ((f.width.min(f.height) / 70) as i32).clamp(1, 4);
        let mut taps = vec![];
        let (mut mn, mut mx) = (255, 0);
        for j in -4..=4 {
            for i in -4..=4 {
                let (dx, dy) = (i * step, j * step);
                let (u, v) = (x + dx, y + dy);
                if u >= 0 && v >= 0 && u < f.width as i32 && v < f.height as i32 {
                    let p = pix(f, u, v);
                    let l = (p[0] as i32 + p[1] as i32 + p[2] as i32) / 3;
                    mn = mn.min(l);
                    mx = mx.max(l);
                    taps.push((dx, dy, [p[0], p[1], p[2]]))
                }
            }
        }
        Self {
            taps,
            spread: (mx - mn) as f64,
        }
    }
    fn sad(&self, f: &CapturedFrame, x: i32, y: i32) -> f64 {
        let (w, h) = (f.width as i32 - 1, f.height as i32 - 1);
        let mut sum = 0;
        for &(dx, dy, p) in &self.taps {
            sum += rgbdiff(&p, pix(f, (x + dx).clamp(0, w), (y + dy).clamp(0, h)))
        }
        sum as f64 / (3 * self.taps.len().max(1)) as f64
    }
    fn locate(&self, f: &CapturedFrame, prior: Point, velocity: Point) -> (Point, f64) {
        let (w, h) = (f.width as i32 - 1, f.height as i32 - 1);
        let (px, py) = (prior.0.round() as i32, prior.1.round() as i32);
        let pred = (
            (prior.0 + velocity.0).round().clamp(0., w as f64) as i32,
            (prior.1 + velocity.1).round().clamp(0., h as f64) as i32,
        );
        let mut best = (px, py, self.sad(f, px, py));
        let test = |x: i32, y: i32, b: &mut (i32, i32, f64)| {
            if x < 0 || x > w || y < 0 || y > h {
                return;
            }
            let score = self.sad(f, x, y) + 0.002 * ((x - px).abs() + (y - py).abs()) as f64;
            if score < b.2 {
                *b = (x, y, score)
            }
        };
        if best.2 > 0. {
            test(pred.0, pred.1, &mut best);
            let rx = (w / 12).clamp(7, 48);
            let ry = (h / 12).clamp(7, 48);
            for y in ((pred.1 - ry).max(0)..=(pred.1 + ry).min(h)).step_by(4) {
                for x in ((pred.0 - rx).max(0)..=(pred.0 + rx).min(w)).step_by(4) {
                    test(x, y, &mut best)
                }
            }
            // Reacquire after a discontinuity, with a bounded number of global candidates.
            if best.2 > 22. && self.spread > 12. {
                let step = (w.max(h) / 90).clamp(3, 32);
                for y in (0..=h).step_by(step as usize) {
                    for x in (0..=w).step_by(step as usize) {
                        test(x, y, &mut best)
                    }
                }
                let (x, y, _) = best;
                for j in (-step..=step).step_by(2) {
                    for i in (-step..=step).step_by(2) {
                        test(x + i, y + j, &mut best)
                    }
                }
            }
            for (radius, stride) in [(4, 2), (2, 1)] {
                let (x, y, _) = best;
                for j in (-radius..=radius).step_by(stride) {
                    for i in (-radius..=radius).step_by(stride) {
                        test(x + i, y + j, &mut best)
                    }
                }
            }
        }
        let (x, y, _) = best;
        let mid = self.sad(f, x, y);
        let frac = |l: f64, r: f64| {
            let d = l + r - 2. * mid;
            if d > 1e-6 {
                ((l - r) / (2. * d)).clamp(-0.5, 0.5)
            } else {
                0.
            }
        };
        let dx = if x > 0 && x < w && mid > 0. {
            frac(self.sad(f, x - 1, y), self.sad(f, x + 1, y))
        } else {
            0.
        };
        let dy = if y > 0 && y < h && mid > 0. {
            frac(self.sad(f, x, y - 1), self.sad(f, x, y + 1))
        } else {
            0.
        };
        ((x as f64 + dx, y as f64 + dy), mid)
    }
}
fn fit_models(data: &[Point], duration: f64) -> (SpringFit, BezierFit) {
    let mut spring = SpringFit {
        stiffness: 0.,
        damping: 0.,
        mass: 1.,
        r_squared: 0.,
        rmse: 0.,
        overshoot_pct: 0.,
        peak_frame: 0,
        peak_ms: 0.,
    };
    let mut bez = BezierFit {
        x1: 0.,
        y1: 0.,
        x2: 1.,
        y2: 1.,
        r_squared: 0.,
        rmse: 0.,
    };
    if data.len() < 3 || duration <= 0. {
        return (spring, bez);
    }
    let n = data.len() as f64;
    let mean = data.iter().map(|p| p.1).sum::<f64>() / n;
    let var = data.iter().map(|p| (p.1 - mean).powi(2)).sum::<f64>();
    if var < 1e-12 {
        return (spring, bez);
    }
    // Search dimensionless natural frequency and damping ratio; convert to SI only at output.
    let loss = |w: f64, z: f64| {
        data.iter()
            .map(|&(t, y)| (eval_spring(t, w * w, 2. * w * z, 1.) - y).powi(2))
            .sum::<f64>()
    };
    let mut best = (1., 1., f64::INFINITY);
    for w in [0.5, 1., 2., 4., 6., 9., 13., 20., 32., 50., 80.] {
        for z in [0.12, 0.28, 0.48, 0.7, 1., 1.6, 3., 6.] {
            let e = loss(w, z);
            if e < best.2 {
                best = (w, z, e)
            }
        }
    }
    let mut step: f64 = 0.23;
    for _ in 0..65 {
        let (w, z, prev) = best;
        for i in -1..=1 {
            for j in -1..=1 {
                let a = (w * (step * i as f64).exp()).clamp(0.05, 150.);
                let b = (z * (step * j as f64).exp()).clamp(0.02, 12.);
                let e = loss(a, b);
                if e < best.2 {
                    best = (a, b, e)
                }
            }
        }
        if best.2 >= prev {
            step *= 0.5;
            if step < 0.00015 {
                break;
            }
        }
    }
    let (w, z, e) = best;
    let omega = w / duration;
    spring.stiffness = omega * omega;
    spring.damping = 2. * omega * z;
    spring.rmse = (e / n).sqrt();
    spring.r_squared = 1. - e / var;
    // Given x controls, y controls are a two-variable linear least squares problem.
    // Evaluate the interior and three edges of 0 <= y1 <= y2 <= 1 (monotone CSS fallback).
    let candidate = |a: f64, b: f64| {
        let (mut aa, mut ab, mut bb, mut ar, mut br, mut rr) = (0., 0., 0., 0., 0., 0.);
        for &(t, y) in data {
            let s = parameter(t, a, b);
            let v = 1. - s;
            let l = 3. * s * v * v;
            let r = 3. * s * s * v;
            let h = y - s * s * s;
            aa += l * l;
            ab += l * r;
            bb += r * r;
            ar += l * h;
            br += r * h;
            rr += h * h
        }
        let det = aa * bb - ab * ab;
        let mut best = (0., 1., f64::INFINITY);
        for (l, r) in [
            (0., br / bb.max(1e-16)),
            ((ar - ab) / aa.max(1e-16), 1.),
            {
                let x = (ar + br) / (aa + 2. * ab + bb).max(1e-16);
                (x, x)
            },
            ((ar * bb - br * ab) / det, (br * aa - ar * ab) / det),
        ] {
            let l = l.clamp(0., 1.);
            let r = r.clamp(0., 1.);
            if l <= r {
                let e =
                    (rr + l * (aa * l + 2. * ab * r - 2. * ar) + r * (bb * r - 2. * br)).max(0.);
                if e < best.2 {
                    best = (l, r, e)
                }
            }
        }
        best
    };
    let mut bz = (0., 0., 1., 1., f64::INFINITY);
    let test = |a: f64, b: f64, bz: &mut (f64, f64, f64, f64, f64)| {
        let (l, r, e) = candidate(a, b);
        if e < bz.4 {
            *bz = (a, l, b, r, e)
        }
    };
    for i in 0..=5 {
        for j in 0..=5 {
            test(i as f64 / 5., j as f64 / 5., &mut bz)
        }
    }
    let mut step = 0.1;
    for _ in 0..42 {
        let (a, _, b, _, prev) = bz;
        for i in -1..=1 {
            for j in -1..=1 {
                test(
                    (a + step * i as f64).clamp(0., 1.),
                    (b + step * j as f64).clamp(0., 1.),
                    &mut bz,
                )
            }
        }
        if bz.4 >= prev {
            step *= 0.5;
            if step < 0.0002 {
                break;
            }
        }
    }
    (bez.x1, bez.y1, bez.x2, bez.y2) = (bz.0, bz.1, bz.2, bz.3);
    bez.r_squared = 1. - bz.4 / var;
    bez.rmse = (bz.4 / n).sqrt();
    (spring, bez)
}
// Measure departure from the *same* pre-cue image. Consecutive frames need not
// resemble one another: a translating card still differs from its resting pose.
fn natural_cue_width(frames: &[CapturedFrame], cue: usize) -> usize {
    let Some(pre) = cue.checked_sub(1).and_then(|i| frames.get(i)) else {
        return usize::from(!frames.is_empty());
    };
    let change = |f: &CapturedFrame, enough: u64| {
        if !same(pre, f) {
            return 0;
        }
        let mut sum = 0u64;
        for (p, q) in f.bgra.as_chunks::<4>().0.iter().zip(pre.bgra.as_chunks::<4>().0.iter()) {
            // Ignore a few RGB code values of noise, not small objects in a large frame.
            sum += rgbdiff(p, q).saturating_sub(12) as u64;
            if sum >= enough {
                break;
            }
        }
        sum
    };
    let onset = change(&frames[cue], u64::MAX);
    if onset == 0 {
        return 1;
    }
    // A near-return (< 1/8 of the onset signal) ends the run. Eight ticks is
    // the proof horizon, not an estimate of the entire animation's duration.
    let threshold = onset.div_ceil(8);
    1 + frames[cue + 1..]
        .iter()
        .take(7)
        .take_while(|f| change(f, threshold) >= threshold)
        .count()
}
fn compute_witness(
    n: usize,
    natural: usize,
    cue: usize,
    extra: usize,
    fps: f64,
    regular: bool,
) -> WitnessProof {
    let ratio = if fps >= 90. { 4 } else { 2 };
    let cue = cue.min(n.saturating_sub(1));
    let natural = natural.min(n - cue);
    let extra = extra.min(8);
    let mut caught = [None; 4];
    let end = (cue + natural + extra).min(n);
    for i in cue..end {
        caught[i % ratio].get_or_insert(i);
    }
    WitnessProof {
        ratio,
        cue_start: cue,
        base_cue_ticks: natural,
        virtual_hold_ticks: extra,
        phase_caught: caught,
        caught_count: caught.iter().flatten().count(),
        active_phases: if n > 0 { ratio } else { 0 },
        is_uniform_clock: regular,
        source_fps: fps,
        target_fps: 30.,
    }
}
/// Holding the same cue reuses its measured width. Moving the cue measures only
/// the bounded proof window; neither operation reruns tracking or fitting.
pub fn recompute_witness(
    frames: &[CapturedFrame],
    report: &MotionReport,
    cue_start: usize,
    virtual_hold_ticks: usize,
) -> WitnessProof {
    let cue = cue_start.min(frames.len().saturating_sub(1));
    let width = if frames.len() == report.total_frames && cue == report.witness.cue_start {
        report.witness.base_cue_ticks
    } else {
        natural_cue_width(frames, cue)
    };
    compute_witness(
        frames.len(),
        width,
        cue,
        virtual_hold_ticks,
        report.effective_fps,
        report.witness.is_uniform_clock,
    )
}
/// ROI coordinates are in original source pixels (not UI DIPs). t_ms is relative to frame 0.
pub fn analyze_sequence(
    frames: &[CapturedFrame],
    roi_center: Option<(f32, f32)>,
    witness_cue_override: Option<usize>,
    witness_hold_ticks: usize,
) -> MotionReport {
    let n = frames.len();
    let raw: Vec<_> = frames
        .windows(2)
        .map(|p| p[1].timestamp_ms - p[0].timestamp_ms)
        .collect();
    let mut pos: Vec<_> = raw
        .iter()
        .copied()
        .filter(|d| d.is_finite() && *d > 0. && *d < 1e12)
        .collect();
    let nominal = median(&mut pos);
    let mut samples = Vec::with_capacity(n);
    let mut t = 0.;
    for (i, f) in frames.iter().enumerate() {
        let d = if i == 0 {
            0.
        } else {
            let d = raw[i - 1];
            if d.is_finite() && d > 0. && d < 1e12 {
                d
            } else {
                nominal
            }
        };
        t += d;
        samples.push(TrackedSample {
            frame_idx: i,
            t_ms: t,
            dt_ms: d,
            diff_energy: if i == 0 {
                0.
            } else {
                energy(&frames[i - 1], f)
            },
            cx: 0.,
            cy: 0.,
            norm_u: 0.,
            is_dropped: d > 1.55 * nominal,
            is_duplicate: false,
        })
    }
    let fps = if t > 0. && !pos.is_empty() {
        (n - 1) as f64 * 1000. / t
    } else {
        0.
    };
    let regular = fps + 1e-8 >= 50.
        && !raw.is_empty()
        && raw
            .iter()
            .filter(|&&d| (d - nominal).abs() <= nominal * 0.25 + 1e-8)
            .count()
            * 10
            >= raw.len() * 9;
    let mut peak = 0;
    for i in 1..n {
        if samples[i].diff_energy > samples[peak].diff_energy {
            peak = i
        }
    }
    let floor = samples.get(peak).map_or(0., |s| s.diff_energy) * 0.003;
    let start = samples
        .iter()
        .position(|s| s.diff_energy > floor)
        .unwrap_or(0)
        .saturating_sub(1);
    let end = samples
        .iter()
        .rposition(|s| s.diff_energy > floor)
        .unwrap_or(start);
    let mut positions = vec![(0., 0.); n];
    let mut quality = 0.;
    let mut spread = 0.;
    let mut roi = None;
    if let Some(a) = frames.get(start).filter(|f| valid(f)) {
        let anchor = if let Some((rx, ry)) = roi_center {
            let x = finite(rx as f64, 0.).clamp(0., (a.width - 1) as f64);
            let y = finite(ry as f64, 0.).clamp(0., (a.height - 1) as f64);
            roi = Some((x as f32, y as f32));
            (x, y)
        } else {
            seed(
                a,
                &[
                    &frames[n - 1],
                    &frames[(start + 3).min(n - 1)],
                    &frames[peak],
                ],
            )
        };
        let mut ax = anchor.0.round() as i32;
        let mut ay = anchor.1.round() as i32;
        let mut patch = Patch::at(a, ax, ay);
        // On a textureless automatic center, prefer a nearby corner rather than tracking blank paint.
        if patch.spread < 10. && roi.is_none() && end > start {
            let reach = (a.width.min(a.height) as i32 / 9).clamp(4, 22);
            let mut best = patch.spread;
            for dy in (-reach..=reach).step_by(3) {
                for dx in (-reach..=reach).step_by(3) {
                    let x = (anchor.0 as i32 + dx).clamp(0, a.width as i32 - 1);
                    let y = (anchor.1 as i32 + dy).clamp(0, a.height as i32 - 1);
                    let q = Patch::at(a, x, y);
                    let v = q.spread - 0.5 * (dx.abs() + dy.abs()) as f64;
                    if v > best {
                        best = v;
                        patch = q;
                        ax = x;
                        ay = y
                    }
                }
            }
        }
        let origin = (ax as f64, ay as f64);
        let mut last = origin;
        let mut vel = (0., 0.);
        spread = patch.spread;
        for i in 0..n {
            let mut err = 0.;
            let previous = last;
            if i > start && samples[i].diff_energy > 0. && same(a, &frames[i]) && spread >= 3. {
                let transient = i + 1 < n
                    && samples[i].diff_energy == samples[i + 1].diff_energy
                    && frames[i - 1].bgra == frames[i + 1].bgra;
                if !transient {
                    (last, err) = patch.locate(&frames[i], last, vel)
                }
            }
            vel = (last.0 - previous.0, last.1 - previous.1);
            positions[i] = last;
            samples[i].cx = last.0 as f32;
            samples[i].cy = last.1 as f32;
            quality += if same(a, &frames[i]) {
                1. / (1. + err / (9. + spread * 0.24))
            } else {
                0.
            }
        }
        quality /= n as f64;
    }
    // Orthogonal projection onto the major spatial axis, not accumulated path length:
    // reversing at a spring peak must decrease normalized displacement again.
    let denom = n.max(1) as f64;
    let mean = (
        positions.iter().map(|p| p.0).sum::<f64>() / denom,
        positions.iter().map(|p| p.1).sum::<f64>() / denom,
    );
    let (mut xx, mut xy, mut yy) = (0., 0., 0.);
    for &(x, y) in &positions {
        let (x, y) = (x - mean.0, y - mean.1);
        xx += x * x;
        xy += x * y;
        yy += y * y
    }
    let (vy, vx) = (0.5 * (2. * xy).atan2(xx - yy)).sin_cos();
    let origin = positions.get(start).copied().unwrap_or_default();
    let proj = |p: Point| (p.0 - origin.0) * vx + (p.1 - origin.1) * vy;
    let mut lo: f64 = 0.;
    let mut hi: f64 = 0.;
    for &p in &positions {
        let v = proj(p);
        lo = lo.min(v);
        hi = hi.max(v)
    }
    let travel = hi - lo;
    let goal = positions.last().map_or(0., |&p| proj(p));
    let scale = if goal.abs() > travel * 0.2 {
        goal
    } else if hi.abs() > lo.abs() {
        hi
    } else {
        lo
    };
    if scale.abs() > 1e-6 {
        for (s, &p) in samples.iter_mut().zip(&positions) {
            s.norm_u = proj(p) / scale
        }
    }
    for i in 2..n.saturating_sub(1) {
        if samples[i].diff_energy != 0.
            || !same(&frames[i - 1], &frames[i])
            || frames[i - 1].bgra != frames[i].bgra
        {
            continue;
        }
        let left = (i - 1).min(3);
        let right = (n - i - 1).min(3);
        let (a, b, c, d) = (
            positions[i - 1 - left],
            positions[i - 1],
            positions[i],
            positions[i + right],
        );
        let (v, w) = ((b.0 - a.0, b.1 - a.1), (d.0 - c.0, d.1 - c.1));
        let (l, r) = (dist(a, b), dist(c, d));
        let limit = (travel * 0.003).max(0.40);
        let before = samples[i - 1].diff_energy;
        let after = samples[i + 1].diff_energy;
        let directed = l > limit * left as f64
            && r > limit * right as f64
            && v.0 * w.0 + v.1 * w.1 > 0.6 * l * r;
        // On repetitive UI rows the patch may momentarily lock to the wrong stripe. Large
        // pre/post image derivatives that add rather than cancel corroborate forward motion.
        let continues = travel >= 4.
            && before.min(after) > samples[peak].diff_energy * 0.08
            && energy(&frames[i - 2], &frames[i + 1]) > 0.66 * (before + after);
        samples[i].is_duplicate = (directed || continues) && before > floor && after > floor;
    }
    let span = if end > start {
        (samples[end].t_ms - samples[start].t_ms) / 1000.
    } else {
        0.
    };
    let data: Vec<_> = if travel >= 4. && span > 0. {
        samples[start..=end]
            .iter()
            .map(|s| {
                (
                    ((s.t_ms - samples[start].t_ms) / (span * 1000.)).clamp(0., 1.),
                    s.norm_u,
                )
            })
            .collect()
    } else {
        vec![]
    };
    let (mut spring, bezier) = fit_models(&data, span);
    let best_peak = samples
        .iter()
        .enumerate()
        .skip(start)
        .take(end - start + 1)
        .fold(start, |best, (i, s)| {
            if s.norm_u > samples[best].norm_u {
                i
            } else {
                best
            }
        });
    spring.peak_frame = best_peak;
    if !samples.is_empty() {
        spring.peak_ms = samples[best_peak].t_ms - samples[start].t_ms;
        spring.overshoot_pct = (samples[best_peak].norm_u - 1.).max(0.) * 100.
    }
    let recommended_model = if data.len() < 3 || travel < 4. || spread < 3. {
        ModelKind::LowDisplacement
    } else if spring.rmse < bezier.rmse {
        ModelKind::Spring
    } else {
        ModelKind::CubicBezier
    };
    let fit_r2 = match recommended_model {
        ModelKind::Spring => spring.r_squared,
        ModelKind::CubicBezier => bezier.r_squared,
        ModelKind::LowDisplacement => 0.0,
    }
    .clamp(0.0, 1.0);
    let confidence = (quality
        * fit_r2
        * (travel / 12.).min(1.)
        * (spread / 20.).min(1.)
        * if scale == goal { 1. } else { 0.5 })
    .clamp(0., 1.);
    let cue = witness_cue_override
        .unwrap_or(peak)
        .min(n.saturating_sub(1));
    let witness = compute_witness(
        n,
        natural_cue_width(frames, cue),
        cue,
        witness_hold_ticks,
        fps,
        regular,
    );
    let dropped_count = samples.iter().filter(|s| s.is_dropped).count();
    let duplicate_count = samples.iter().filter(|s| s.is_duplicate).count();
    MotionReport {
        total_frames: n,
        active_start: start,
        active_end: end,
        duration_ms: t,
        nominal_dt_ms: nominal,
        effective_fps: fps,
        dropped_count,
        duplicate_count,
        confidence,
        roi_center: roi,
        samples,
        spring,
        bezier,
        recommended_model,
        witness,
    }
}
fn lum(p: &[u8]) -> u8 {
    ((29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32) >> 8) as u8
}
fn mix(a: [u8; 3], b: [u8; 3], u: f32) -> [u8; 3] {
    std::array::from_fn(|j| (a[j] as f32 + (b[j] as f32 - a[j] as f32) * u).round() as u8)
}
pub fn composite_chronophoto(
    frames: &[CapturedFrame],
    report: &MotionReport,
    stride: usize,
    focus_idx: usize,
    time_shear: bool,
) -> Vec<u8> {
    let Some(first) = frames.first().filter(|f| valid(f)) else {
        return vec![];
    };
    let (w, h) = (first.width as usize, first.height as usize);
    let last = frames.len() - 1;
    let focus = focus_idx.min(last);
    let at = |i: usize| {
        report
            .samples
            .get(i)
            .map_or((0., 0.), |s| (s.cx as f64, s.cy as f64))
    };
    let origin = at(0);
    let far = (0..=last)
        .filter(|&i| same(first, &frames[i]))
        .max_by(|&i, &j| dist(at(i), origin).total_cmp(&dist(at(j), origin)))
        .unwrap_or(0);
    let p = at(far);
    let (dx, dy) = (p.0 - origin.0, p.1 - origin.1);
    let shear = time_shear && dx.abs() > 2. * dy.abs() && dx.abs() > 4.;
    // Use the observation whose tracked subject is farther from this pixel as a clean plate.
    // Unlike subtracting frame zero everywhere this preserves the first exposure too.
    let mut bg = first.bgra.clone();
    let mut out = vec![255; bg.len()];
    for (i, pix) in bg.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % w) as f64, (i / w) as f64);
        if dx * (x - (origin.0 + p.0) * 0.5) + dy * (y - (origin.1 + p.1) * 0.5) < 0. {
            pix.copy_from_slice(&frames[far].bgra[4 * i..4 * i + 4])
        }
        let l = lum(pix) as u16;
        let slate = (11 + l * 15 / 100) as u8;
        out[i * 4..i * 4 + 3].copy_from_slice(&[slate, slate + 2, slate + 1])
    }
    for (i, is_focus) in (0..=last)
        .step_by(stride.max(1))
        .filter(|&i| i != focus)
        .map(|i| (i, false))
        .chain(Some((focus, true)))
    {
        let f = &frames[i];
        if !same(first, f) {
            continue;
        }
        let t = i as f32 / last.max(1) as f32;
        let tint = if t <= 0.55 {
            mix(bgr(0xab8263), bgr(0xe8dfc6), t / 0.55)
        } else {
            mix(bgr(0xe8dfc6), bgr(0xc3d9da), (t - 0.55) / 0.45)
        };
        let shift = if shear {
            (t * h as f32 * 0.18).round() as usize
        } else {
            0
        };
        for y in shift..h {
            for x in 0..w {
                let j = (y * w + x) * 4;
                let px = &f.bgra[j..j + 3];
                let d = rgbdiff(px, &bg[j..j + 3]) as f32 / 3.;
                if d < 3. {
                    continue;
                }
                let k = ((y - shift) * w + x) * 4;
                let l = lum(px) as f32 / 255.;
                let ink = if is_focus {
                    mix([231, 236, 235], [px[0], px[1], px[2]], 0.82)
                } else {
                    tint.map(|c| (c as f32 * (0.42 + 0.58 * l)) as u8)
                };
                let alpha = (d / 22.).min(1.) * if is_focus { 1. } else { 0.34 + 0.32 * t };
                let col = mix([out[k], out[k + 1], out[k + 2]], ink, alpha);
                out[k..k + 3].copy_from_slice(&col)
            }
        }
    }
    // No separable background (still, blink, or a single frame): keep focus detail legible.
    if dist(origin, p) < 4. {
        let f = frames
            .get(focus)
            .filter(|f| same(f, first))
            .unwrap_or(first);
        for (o, px) in out.as_chunks_mut::<4>().0.iter_mut().zip(f.bgra.as_chunks::<4>().0.iter()) {
            let v = lum(px);
            if rgbdiff(&o[..3], &px[..3]) > 0 {
                let target = mix([v, v, v], [px[0], px[1], px[2]], 0.65);
                let color = mix([o[0], o[1], o[2]], target, 0.75);
                o[..3].copy_from_slice(&color)
            }
        }
    }
    out
}
pub fn composite_motion_heat(frames: &[CapturedFrame], focus_idx: usize) -> Vec<u8> {
    let Some(first) = frames.first().filter(|f| valid(f)) else {
        return vec![];
    };
    let i = focus_idx.min(frames.len() - 1);
    let f = if same(first, &frames[i]) {
        &frames[i]
    } else {
        first
    };
    // Preserve the plate dimensions expected by the renderer. A resize or a
    // malformed frame breaks temporal continuity; never subtract across it.
    let w = f.width as usize;
    let mut field = vec![0u8; f.bgra.len() / 4];
    for (age, gain) in [100u32, 55, 28].into_iter().take(i).enumerate() {
        let (a, b) = (&frames[i - age], &frames[i - age - 1]);
        if !same(f, a) || !same(f, b) {
            break;
        }
        for ((e, p), q) in field
            .iter_mut()
            .zip(a.bgra.as_chunks::<4>().0.iter())
            .zip(b.bgra.as_chunks::<4>().0.iter())
        {
            *e = (*e).max(((rgbdiff(p, q) * gain + 150) / 300) as u8);
        }
    }
    // Fixed gain (no per-frame normalization): weak subpixel edges develop
    // vermilion, while only genuinely large changes reach cream.
    let lut: [([u8; 3], f32); 256] = std::array::from_fn(|i| {
        let u = (i as f32 / 255.).sqrt();
        let color = if u <= 0.55 {
            mix(bgr(0xd9521e), bgr(0xf5b762), u / 0.55)
        } else {
            mix(bgr(0xf5b762), bgr(0xfff2cc), (u - 0.55) / 0.45)
        };
        (color, (u * 3.2).min(1.))
    });
    let mut out = vec![255; f.bgra.len()];
    for (j, (o, p)) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(f.bgra.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let v = 18 + (lum(p) as u16 * 32 / 100) as u8;
        let mut e = field[j];
        let halo = e == 0;
        if halo {
            let x = j % w;
            if x > 0 {
                e = e.max(field[j - 1]);
            }
            if x + 1 < w {
                e = e.max(field[j + 1]);
            }
            if j >= w {
                e = e.max(field[j - w]);
            }
            if j + w < field.len() {
                e = e.max(field[j + w]);
            }
        }
        let (color, opacity) = lut[e as usize];
        if e == 0 {
            o[..3].fill(v);
        } else if halo {
            o[..3].copy_from_slice(&mix([v; 3], bgr(0xd9521e), 0.20 * opacity));
        } else {
            o[..3].copy_from_slice(&mix([v; 3], color, opacity));
        }
    }
    out
}

pub fn format_code_snippet(report: &MotionReport, format: CodeFormat) -> String {
    let spring = report.recommended_model == ModelKind::Spring;
    let css = format == CodeFormat::Css;
    if report.recommended_model == ModelKind::LowDisplacement {
        return if css {
            "/* Insufficient spatial displacement to export a motion curve. */"
        } else {
            "// Insufficient spatial displacement to export a motion curve."
        }
        .into();
    }
    let b = &report.bezier;
    let (x1, y1, x2, y2) = (b.x1, b.y1, b.x2, b.y2);
    let (k, c, m) = (
        report.spring.stiffness,
        report.spring.damping,
        report.spring.mass,
    );
    let t = |i| report.samples.get(i).map_or(0., |s: &TrackedSample| s.t_ms);
    let ms = (t(report.active_end) - t(report.active_start)).max(1.);
    let sec = ms / 1000.;
    match format {
 CodeFormat::Css=>{let mut s=format!(".marey-motion {{\n  transition-duration: {ms:.2}ms;\n  transition-timing-function: cubic-bezier({x1:.4}, {y1:.4}, {x2:.4}, {y2:.4});\n");if spring{let pts=(0..12).map(|i|{let t=i as f64/11.;let y=if i==11{1.}else{eval_spring(t*sec,k,c,m)};format!("{y:.4} {:.2}%",100.*t)}).collect::<Vec<_>>().join(", ");s.push_str(&format!("  transition-timing-function: linear({pts});\n"))}s.push('}');s},
 CodeFormat::SwiftUi if spring=>format!(".interpolatingSpring(mass: {m:.4}, stiffness: {k:.4}, damping: {c:.4}, initialVelocity: 0)"),
 CodeFormat::SwiftUi=>format!(".timingCurve({x1:.4}, {y1:.4}, {x2:.4}, {y2:.4}, duration: {sec:.5})"),
 CodeFormat::FramerMotion if spring=>format!("transition={{{{ type: \"spring\", stiffness: {k:.4}, damping: {c:.4}, mass: {m:.4} }}}}"),
 CodeFormat::FramerMotion=>format!("transition={{{{ duration: {sec:.5}, ease: [{x1:.4}, {y1:.4}, {x2:.4}, {y2:.4}] }}}}"),
 CodeFormat::RustSpring if spring=>{let w=(k/m).sqrt();let z=c/(2.*m*w);let expr=if z<0.999{format!("let b = {:.12}_f64;\n    1.0 - (-{:.12} * u).exp() * ((b*u).cos() + {:.12} * (b*u).sin())",(1.-z*z).sqrt(),z,z/(1.-z*z).sqrt())}else if z<=1.001{"1.0 - (-u).exp() * (1.0 + u)".into()}else{let f=z+(z*z-1.).sqrt();format!("let f = {f:.12}_f64;\n    1.0 - ((-u/f).exp() - (-u*f).exp()/(f*f)) / (1.0-1.0/(f*f))")};format!("// Unit step: k={k:.4}, c={c:.4}, m={m:.4}.\nfn progress(t_sec: f64) -> f64 {{\n    let u = t_sec.max(0.0) * {w:.12};\n    {expr}\n}}")},
 CodeFormat::RustSpring=>format!("fn progress(t_sec: f64) -> f64 {{\n    let t = (t_sec / {sec:.9}).clamp(0.0, 1.0);\n    if t == 0.0 || t == 1.0 {{ return t; }}\n    let curve = |s: f64, a: f64, b: f64| {{ let v = 1.0-s; 3.0*v*s*(v*a+s*b)+s*s*s }};\n    let (mut lo, mut hi) = (0.0, 1.0);\n    for _ in 0..40 {{ let s = (lo+hi)*0.5; if curve(s,{x1:.6},{x2:.6}) < t {{ lo=s; }} else {{ hi=s; }} }}\n    curve((lo+hi)*0.5,{y1:.6},{y2:.6})\n}}")
 }
}
#[cfg(test)]
mod tests {
    use super::*;
    use SpecimenKind::*;
    fn spec(k: SpecimenKind) -> Vec<CapturedFrame> {
        generate_specimen(k, 180, 100)
    }
    fn report(f: &[CapturedFrame]) -> MotionReport {
        analyze_sequence(f, None, None, 0)
    }
    fn close(a: f64, b: f64, tol: f64) {
        assert!((a - b).abs() <= tol, "{a} vs {b} (tol {tol})")
    }
    fn flat(w: u32, h: u32, i: usize) -> CapturedFrame {
        CapturedFrame {
            width: w,
            height: h,
            bgra: [32, 30, 29, 255].repeat((w * h) as usize),
            timestamp_ms: i as f64 * DT,
        }
    }
    #[test]
    fn spring_regimes_and_mass() {
        for c in [0., 4., 19.985, 20., 20.015, 21., 90., 1e8] {
            assert_eq!(eval_spring(0., 100., c, 1.), 0.);
            close(
                eval_spring(0.27, 100., c, 1.),
                eval_spring(0.27, 700., 7. * c, 7.),
                1e-10,
            )
        }
        close(
            eval_spring(0.1, 100., 20., 1.),
            1. - 2. / std::f64::consts::E,
            1e-14,
        );
        assert!(eval_spring(0.215, 290., 17.5, 1.) > 1.14);
        let a = eval_spring(0.4, 100., 60., 1.);
        assert!(a > 0. && a < eval_spring(0.8, 100., 60., 1.))
    }
    #[test]
    fn numerical_extremes() {
        for a in [0., -1., f64::NAN, f64::INFINITY, 1e-300, 1e300] {
            for b in [0., 1e-300, 1e300, f64::NAN] {
                assert!(eval_spring(a, b, a, b).is_finite());
                assert!(eval_cubic_bezier(a, a, b, b, a).is_finite())
            }
        }
    }
    #[test]
    fn bezier_roundtrip_flat_derivatives() {
        for (a, b) in [(0., 0.), (1., 0.), (1., 1.), (0.22, 0.36)] {
            for i in 0..=100 {
                let s = i as f64 / 100.;
                let t = cubic(s, a, b);
                close(
                    eval_cubic_bezier(t, a, 0.8, b, 0.3),
                    cubic(s, 0.8, 0.3),
                    2e-6,
                )
            }
        }
        assert_eq!(eval_cubic_bezier(-1., 1., 2., 1., 2.), 0.);
        assert_eq!(eval_cubic_bezier(1., 0., 0., 0., 0.), 1.)
    }
    #[test]
    fn specimen_contract() {
        for (k, n) in [
            (SpringCard, 72),
            (BezierDrawer, 58),
            (JankyScroll, 72),
            (HitConfirmFlash, 48),
        ] {
            let f = spec(k);
            assert_eq!(f.len(), n);
            assert!(f
                .iter()
                .all(|p| p.bgra.len() == 180 * 100 * 4
                    && p.bgra.as_chunks::<4>().0.iter().all(|c| c[3] == 255)));
            assert!(f.windows(2).all(|p| p[1].timestamp_ms > p[0].timestamp_ms));
            assert_eq!(&f[0].bgra[(180 + 1) * 4..(180 + 1) * 4 + 3], &bgr(0x141513))
        }
        assert!(generate_specimen(SpringCard, 0, 9).is_empty());
        assert!(generate_specimen(SpringCard, u32::MAX, u32::MAX).is_empty())
    }
    #[test]
    fn empty_short_and_malformed() {
        let fs = spec(SpringCard);
        for n in 0..=2 {
            let r = report(&fs[..n]);
            assert_eq!(r.samples.len(), n);
            assert_eq!(r.recommended_model, ModelKind::LowDisplacement);
            assert!(r.confidence.is_finite());
            assert_eq!(
                composite_motion_heat(&fs[..n], 99).len(),
                if n == 0 { 0 } else { fs[0].bgra.len() }
            )
        }
        let mut bad = fs[..3].to_vec();
        bad[1].bgra.truncate(4);
        bad[2].timestamp_ms = f64::NAN;
        let r = report(&bad);
        assert_eq!(r.samples.len(), 3);
        assert!(!r.witness.is_uniform_clock);
        assert_eq!(
            composite_chronophoto(&bad, &r, 0, 999, true).len(),
            fs[0].bgra.len()
        )
    }
    #[test]
    fn static_240_no_fake_motion() {
        let f: Vec<_> = (0..240).map(|i| flat(48, 16, i)).collect();
        let r = report(&f);
        assert_eq!(r.recommended_model, ModelKind::LowDisplacement);
        assert_eq!((r.dropped_count, r.duplicate_count), (0, 0));
        assert_eq!(r.confidence, 0.);
        assert_eq!(r.samples.len(), 240);
        assert!(r
            .samples
            .iter()
            .all(|s| s.diff_energy == 0. && s.norm_u == 0.))
    }
    #[test]
    fn spring_recovered_from_pixels() {
        let r = report(&spec(SpringCard));
        println!(
            "spring: k={:.3} c={:.3} R²={:.6} peak={} {:.3}% confidence={:.3}",
            r.spring.stiffness,
            r.spring.damping,
            r.spring.r_squared,
            r.spring.peak_frame,
            r.spring.overshoot_pct,
            r.confidence
        );
        assert_eq!(r.recommended_model, ModelKind::Spring);
        assert!(r.spring.r_squared > 0.99);
        close(r.spring.stiffness, 290., 22.);
        close(r.spring.damping, 17.5, 1.3);
        assert!((24..=28).contains(&r.spring.peak_frame));
        assert_eq!((r.dropped_count, r.duplicate_count), (0, 0));
        assert!(r.confidence > 0.75);
        assert!((13. ..18.).contains(&r.spring.overshoot_pct))
    }
    #[test]
    fn drawer_recovered_from_pixels() {
        let r = report(&spec(BezierDrawer));
        println!(
            "bezier {:.4} {:.4} {:.4} {:.4} R²={:.6} span={}-{}",
            r.bezier.x1,
            r.bezier.y1,
            r.bezier.x2,
            r.bezier.y2,
            r.bezier.r_squared,
            r.active_start,
            r.active_end
        );
        assert_eq!(r.recommended_model, ModelKind::CubicBezier);
        assert!(r.bezier.r_squared > 0.99);
        assert!(r.bezier.rmse < r.spring.rmse);
        assert_eq!((r.dropped_count, r.duplicate_count), (0, 0));
        assert!(r.spring.overshoot_pct < 1.)
    }
    #[test]
    fn jank_matches_real_frames_and_deltas() {
        let f = spec(JankyScroll);
        let r = report(&f);
        let flagged = |dup: bool| {
            r.samples
                .iter()
                .filter(|s| if dup { s.is_duplicate } else { s.is_dropped })
                .map(|s| s.frame_idx)
                .collect::<Vec<_>>()
        };
        assert_eq!(flagged(false), vec![10, 23]);
        assert_eq!(flagged(true), vec![8, 16]);
        for i in [10, 23] {
            close(r.samples[i].dt_ms, 2.4 * DT, 1e-9)
        }
        for i in [8, 16] {
            assert_eq!(f[i].bgra, f[i - 1].bgra)
        }
        close(r.nominal_dt_ms, DT, 1e-9)
    }
    #[test]
    fn flash_width_and_virtual_hold() {
        let fs = spec(HitConfirmFlash);
        for i in 0..48 {
            assert_eq!(fs[i].bgra == fs[0].bgra, i != 13)
        }
        let r = report(&fs);
        assert_eq!(r.recommended_model, ModelKind::LowDisplacement);
        let w = &r.witness;
        assert_eq!((w.cue_start, w.base_cue_ticks, w.caught_count), (13, 1, 1));
        assert_eq!(w.phase_caught, [None, Some(13), None, None]);
        assert!(w.is_uniform_clock);
        let hold = recompute_witness(&fs, &r, 13, 3);
        assert_eq!(hold.total_cue_ticks(), 4);
        assert_eq!(hold.phase_caught, [Some(16), Some(13), Some(14), Some(15)]);
        assert_eq!(w.virtual_hold_ticks, 0)
    }
    #[test]
    fn clock_and_witness_boundaries() {
        let mut f = spec(HitConfirmFlash);
        for (i, p) in f.iter_mut().enumerate() {
            p.timestamp_ms = i as f64 * 1000. / 60.
        }
        let r = analyze_sequence(&f, None, Some(1), 1);
        assert_eq!(
            (r.witness.ratio, r.witness.cue_start, r.witness.caught_count),
            (2, 1, 2)
        );
        assert!(r.witness.is_uniform_clock);
        let w = recompute_witness(&f, &r, usize::MAX, usize::MAX);
        assert_eq!(w.cue_start, 47);
        assert_eq!(w.virtual_hold_ticks, 8);
        assert_eq!(w.caught_count, 1);
        for (i, p) in f.iter_mut().enumerate() {
            p.timestamp_ms = i as f64 * 16. + if i % 2 == 1 { 6. } else { 0. }
        }
        assert!(!report(&f).witness.is_uniform_clock)
    }
    #[test]
    fn roi_retarget_separates_opposing_objects() {
        let mut fs = vec![];
        for i in 0..32 {
            let mut f = flat(100, 64, i);
            for (cx, cy) in [(14. + i as f32, 16.), (80. - i as f32, 44.)] {
                tile(&mut f, cx, cy, 13., 9., 3., 0xe5dfcc);
                tile(&mut f, cx, cy, 3., 4., 1., 0x353833)
            }
            fs.push(f)
        }
        let r = analyze_sequence(&fs, Some((80., 44.)), None, 0);
        assert!(r.samples[31].cx < 51.);
        close(r.samples[31].cy as f64, 44., 0.5);
        let q = analyze_sequence(&fs, Some((-30., 1000.)), None, 0);
        assert_eq!(q.roi_center, Some((0., 63.)));
        assert_eq!(q.recommended_model, ModelKind::LowDisplacement)
    }
    #[test]
    fn optical_plate_stride_focus_shear() {
        let f = spec(SpringCard);
        let r = report(&f);
        let a = composite_chronophoto(&f, &r, 4, 26, false);
        assert_eq!(a.len(), 180 * 100 * 4);
        assert!(a.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert_ne!(a, composite_chronophoto(&f, &r, 4, 26, true));
        assert_ne!(a, composite_chronophoto(&f, &r, 4, 7, false));
        assert_ne!(a, composite_chronophoto(&f, &r, 1, 26, false));
        assert!(composite_chronophoto(&[], &r, 0, 9, true).is_empty());
        let v = spec(JankyScroll);
        let rr = report(&v);
        assert_eq!(
            composite_chronophoto(&v, &rr, 5, 10, true),
            composite_chronophoto(&v, &rr, 5, 10, false)
        )
    }
    #[test]
    fn full_size_jank_and_no_settling_false_positives() {
        for (w, h) in [(96, 64), (560, 280), (640, 360)] {
            let r = report(&generate_specimen(JankyScroll, w, h));
            assert_eq!((r.duplicate_count, r.dropped_count), (2, 2), "{w}x{h}");
            let s = report(&generate_specimen(SpringCard, w, h));
            assert_eq!((s.duplicate_count, s.dropped_count), (0, 0), "{w}x{h}")
        }
    }
    #[test]
    fn tiny_motion_and_true_turnaround_are_not_stalls() {
        let f: Vec<_> = [10., 11., 12., 12., 11., 10.]
            .into_iter()
            .enumerate()
            .map(|(i, x)| {
                let mut f = flat(60, 32, i);
                tile(&mut f, x, 15., 7., 7., 1., 0xe9d3ba);
                f
            })
            .collect();
        let r = analyze_sequence(&f, Some((10., 15.)), None, 0);
        assert_eq!(r.recommended_model, ModelKind::LowDisplacement);
        assert_eq!(r.duplicate_count, 0)
    }
    #[test]
    fn clutter_and_delayed_motion_240() {
        let f: Vec<_> = (0..240)
            .map(|i| {
                let mut f = flat(128, 64, i);
                for j in 0..6 {
                    tile(&mut f, 60., 4. + j as f32 * 9., 95., 2., 0., 0x514f51)
                }
                let x = 20. + ((i as f32 - 40.).clamp(0., 100.)) * 0.72;
                tile(&mut f, x, 35., 13., 9., 2., 0xdfdccb);
                tile(&mut f, x, 35., 3., 3., 1., 0x222422);
                f
            })
            .collect();
        let r = report(&f);
        assert_eq!(r.samples.len(), 240);
        assert!((39..=41).contains(&r.active_start));
        assert_eq!(r.active_end, 140);
        close((r.samples[239].cx - r.samples[0].cx) as f64, 72., 1.5);
        assert_eq!(r.duplicate_count, 0)
    }
    #[test]
    fn heat_preserves_silhouette_and_exposes_three_decaying_deltas() {
        let mut a = flat(8, 3, 0);
        a.bgra.fill(0);
        // White stripe on an otherwise black stationary plate.
        for p in [6, 14, 22] {
            a.bgra[4 * p..4 * p + 3].fill(255);
        }
        let mut b = a.clone();
        let pos = 8; // left edge: pixel 7 must not receive a wraparound halo
        b.bgra[4 * pos..4 * pos + 3].fill(255);
        let frames = [a, b.clone(), b.clone(), b.clone(), b];
        let mut brightness = vec![];
        for i in 1..=4 {
            let plate = composite_motion_heat(&frames, i);
            assert_eq!(&plate[4 * 6..4 * 6 + 4], &[99, 99, 99, 255]);
            assert_eq!(&plate[4 * 7..4 * 7 + 4], &[18, 18, 18, 255]);
            let hot = &plate[4 * pos..4 * pos + 4];
            if i == 1 {
                assert_eq!(hot, &[0xcc, 0xf2, 0xff, 255]);
            }
            if i <= 3 {
                let halo = &plate[4 * (pos + 1)..4 * (pos + 1) + 3];
                assert!(halo[2] > halo[0] && lum(halo) < lum(hot));
                assert_eq!(&plate[4 * (pos + 2)..4 * (pos + 2) + 3], &[18, 18, 18]);
            }
            brightness.push(lum(hot));
        }
        assert!(brightness.windows(2).all(|p| p[0] > p[1]), "{brightness:?}");
        assert_eq!(brightness[3], 99);
        assert_eq!(
            composite_motion_heat(&frames, usize::MAX),
            composite_motion_heat(&frames, 4)
        );
        assert!(composite_motion_heat(&[], 0).is_empty());
    }
    #[test]
    fn heat_does_not_fabricate_a_delta_across_a_resize_or_short_buffer() {
        let a = flat(5, 2, 0);
        let mut b = a.clone();
        b.bgra[..3].fill(240);
        for broken in [
            flat(2, 5, 1),
            CapturedFrame {
                bgra: vec![0; 3],
                ..a.clone()
            },
        ] {
            let f = [a.clone(), broken, b.clone()];
            assert_eq!(
                composite_motion_heat(&f, 2),
                composite_motion_heat(std::slice::from_ref(&b), 0)
            );
        }
    }
    #[test]
    fn continuous_specimens_survive_all_phases_without_a_virtual_hold() {
        for kind in [SpringCard, BezierDrawer, JankyScroll] {
            let f = spec(kind);
            let r = report(&f);
            let w = &r.witness;
            assert_eq!(w.virtual_hold_ticks, 0);
            assert!((4..=8).contains(&w.base_cue_ticks), "{kind:?}: {w:?}");
            assert_eq!(w.caught_count, 4);
            assert_eq!(
                recompute_witness(&f, &r, w.cue_start, 0).phase_caught,
                w.phase_caught
            );
        }
    }
    #[test]
    fn witness_measures_contiguous_departure_not_identical_post_cue_frames() {
        for width in 1..=3 {
            let mut f = spec(HitConfirmFlash);
            for i in 14..13 + width {
                f[i].bgra = f[13].bgra.clone();
            }
            // A changing exposure still belongs to the same event, until baseline returns.
            if width > 1 {
                f[14].bgra[4 * (51 * 180 + 90) + 2] -= 16;
            }
            let r = report(&f);
            assert_eq!(
                (
                    r.witness.cue_start,
                    r.witness.base_cue_ticks,
                    r.witness.caught_count
                ),
                (13, width, width)
            );
            let w = recompute_witness(&f, &r, 13, 4 - width);
            assert_eq!(w.phase_caught, [Some(16), Some(13), Some(14), Some(15)]);
            let end = recompute_witness(&f, &r, 47, 0);
            assert_eq!((end.base_cue_ticks, end.caught_count), (1, 1));
        }
    }
    #[test]
    fn witness_baseline_fallbacks_and_retarget() {
        assert_eq!(report(&[]).witness.base_cue_ticks, 0);
        let mut f: Vec<_> = (0..10).map(|i| flat(8, 8, i)).collect();
        assert_eq!(
            analyze_sequence(&f, None, Some(4), 0)
                .witness
                .base_cue_ticks,
            1
        );
        f[0].bgra[..4].fill(255);
        for g in &mut f[5..8] {
            g.bgra[..4].fill(255);
        }
        let r = analyze_sequence(&f, None, Some(0), 0);
        assert_eq!(r.witness.base_cue_ticks, 1);
        let w = recompute_witness(&f, &r, 5, 0);
        assert_eq!((w.base_cue_ticks, w.caught_count), (3, 3));
        f[6].width = 3;
        assert_eq!(recompute_witness(&f, &r, 5, 0).base_cue_ticks, 1);
    }
    #[test]
    fn export_all_formats_and_fallback() {
        for (k, spring) in [(SpringCard, true), (BezierDrawer, false)] {
            let r = report(&spec(k));
            let css = format_code_snippet(&r, CodeFormat::Css);
            assert!(css.contains("cubic-bezier("));
            assert_eq!(css.matches('%').count(), if spring { 12 } else { 0 });
            if spring {
                assert!(css.find("cubic-bezier").unwrap() < css.find("linear(").unwrap())
            }
            assert!(
                format_code_snippet(&r, CodeFormat::SwiftUi).contains(if spring {
                    "interpolatingSpring"
                } else {
                    "timingCurve"
                })
            );
            assert!(
                format_code_snippet(&r, CodeFormat::FramerMotion).contains(if spring {
                    "type: \"spring\""
                } else {
                    "ease: ["
                })
            );
            assert!(format_code_snippet(&r, CodeFormat::RustSpring)
                .contains("fn progress(t_sec: f64) -> f64"))
        }
        assert!(format_code_snippet(&report(&[]), CodeFormat::Css).starts_with("/* Insufficient"))
    }
}
