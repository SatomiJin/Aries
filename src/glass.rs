//! The "Cậu & Tớ" look: aurora backdrop, glass surfaces and the two living drops.
//! Everything is plain CPU drawing into bitmaps, so it needs no GPU or web process.
use std::ffi::c_void;
use windows::Win32::{
    Foundation::COLORREF,
    Graphics::{Gdi::*, GdiPlus as gp},
};

pub const BG: COLORREF = rgb(0x14, 0x15, 0x1c);
/// The blue drop ("cậu") and the coral drop ("tớ").
pub const YOU: COLORREF = rgb(0x72, 0x9c, 0xff);
pub const ME: COLORREF = rgb(0xff, 0x8c, 0x6b);
const VIOLET: COLORREF = rgb(0x9a, 0x74, 0xff);

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

pub fn mix(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let ch = |s: u32| {
        let (x, y) = ((a.0 >> s & 255) as f32, (b.0 >> s & 255) as f32);
        ((x + (y - x) * t.clamp(0.0, 1.0)) as u32) << s
    };
    COLORREF(ch(0) | ch(8) | ch(16))
}

#[derive(Clone, Copy)]
pub struct Box2 {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl From<windows::Win32::Foundation::RECT> for Box2 {
    fn from(r: windows::Win32::Foundation::RECT) -> Self {
        let (x, y) = (r.left as f32, r.top as f32);
        Box2 { x, y, w: r.right as f32 - x, h: r.bottom as f32 - y }
    }
}

fn argb(c: COLORREF, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
    a << 24 | (c.0 & 0xff) << 16 | (c.0 & 0xff00) | (c.0 >> 16 & 0xff)
}

/// Rounded shape filled top-to-bottom from one colour to another, with an optional rim.
fn shape(dc: HDC, b: Box2, radius: f32, top: u32, bottom: u32, rim: u32) {
    if b.w < 2.0 || b.h < 2.0 || (top | bottom | rim) >> 24 == 0 {
        return;
    }
    let d = (radius * 2.0).min(b.w).min(b.h);
    let (r, t) = (b.x + b.w - d, b.y + b.h - d);
    unsafe {
        let mut g = std::ptr::null_mut();
        let mut path = std::ptr::null_mut();
        gp::GdipCreateFromHDC(dc, &mut g);
        gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
        gp::GdipSetPixelOffsetMode(g, gp::PixelOffsetModeHalf);
        gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
        gp::GdipAddPathArc(path, b.x, b.y, d, d, 180.0, 90.0);
        gp::GdipAddPathArc(path, r, b.y, d, d, 270.0, 90.0);
        gp::GdipAddPathArc(path, r, t, d, d, 0.0, 90.0);
        gp::GdipAddPathArc(path, b.x, t, d, d, 90.0, 90.0);
        gp::GdipClosePathFigure(path);
        let mut brush = std::ptr::null_mut();
        let p1 = gp::PointF { X: b.x, Y: b.y - 1.0 };
        let p2 = gp::PointF { X: b.x, Y: b.y + b.h + 1.0 };
        gp::GdipCreateLineBrush(&p1, &p2, top, bottom, gp::WrapModeTileFlipXY, &mut brush);
        gp::GdipFillPath(g, brush as *mut gp::GpBrush, path);
        gp::GdipDeleteBrush(brush as *mut gp::GpBrush);
        if rim >> 24 != 0 {
            let mut pen = std::ptr::null_mut();
            gp::GdipCreatePen1(rim, 1.0, gp::UnitPixel, &mut pen);
            gp::GdipDrawPath(g, pen, path);
            gp::GdipDeletePen(pen);
        }
        gp::GdipDeletePath(path);
        gp::GdipDeleteGraphics(g);
    }
}

pub fn solid(dc: HDC, b: Box2, radius: f32, color: COLORREF, alpha: f32) {
    let c = argb(color, alpha);
    shape(dc, b, radius, c, c, 0);
}

/// Clear glass: brighter at the top, thin light rim.
pub fn glass(dc: HDC, b: Box2, radius: f32, amount: f32) {
    let w = rgb(255, 255, 255);
    shape(dc, b, radius, argb(w, 0.21 * amount), argb(w, 0.06 * amount), argb(w, 0.24 * amount));
}

/// Dark glass, for areas that hold text. Opaque so the edit control can match it.
pub fn smoked(dc: HDC, b: Box2, radius: f32, color: COLORREF) {
    let c = argb(color, 1.0);
    shape(dc, b, radius, c, c, argb(rgb(255, 255, 255), 0.13));
}

pub struct Dib {
    pub dc: HDC,
    pub w: i32,
    pub h: i32,
    bmp: HBITMAP,
    old: HGDIOBJ,
    px: *mut u32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Option<Dib> {
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        unsafe {
            let dc = CreateCompatibleDC(None);
            match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bits.is_null() => {
                    let old = SelectObject(dc, bmp.into());
                    Some(Dib { dc, w, h, bmp, old, px: bits as *mut u32 })
                }
                _ => {
                    let _ = DeleteDC(dc);
                    None
                }
            }
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.px, (self.w * self.h) as usize)
        }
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

fn channels(c: COLORREF) -> [f32; 3] {
    [(c.0 & 255) as f32, (c.0 >> 8 & 255) as f32, (c.0 >> 16 & 255) as f32]
}

fn pack(c: [f32; 3]) -> u32 {
    let q = |v: f32| v.clamp(0.0, 255.0) as i32 as u32;
    q(c[0]) << 16 | q(c[1]) << 8 | q(c[2])
}

/// Soft coloured light behind the glass. `top` is the height of the tab and address area.
pub fn aurora(w: i32, h: i32, top: i32, u: f32, private: bool) -> Option<Dib> {
    let mut dib = Dib::new(w, h)?;
    let (wf, page) = (w as f32, (h - top).max(1) as f32);
    // (centre x, centre y, spread x, spread y, colour, strength, only below the bar)
    let lights = [
        (0.10 * wf, 78.0 * u, 0.20 * wf, 62.0 * u, YOU, 0.46, false),
        (0.90 * wf, 74.0 * u, 0.20 * wf, 58.0 * u, ME, 0.40, false),
        (0.50 * wf, 70.0 * u, 0.22 * wf, 44.0 * u, VIOLET, 0.26, false),
        (0.24 * wf, top as f32 + 0.72 * page, 0.20 * wf, 0.30 * page, YOU, 0.36, true),
        (0.79 * wf, top as f32 + 0.58 * page, 0.19 * wf, 0.32 * page, ME, 0.30, true),
        (0.52 * wf, top as f32 + 1.02 * page, 0.26 * wf, 0.24 * page, VIOLET, 0.34, true),
    ];
    let bell = |d: f32, s: f32| (-(d * d) / (2.0 * s * s)).exp();
    let base = channels(BG);
    // A 2D bell is the product of two 1D bells, so one row of values per light is enough.
    let cols: Vec<Vec<f32>> = lights.iter().map(|l| (0..w).map(|x| bell(x as f32 - l.0, l.2)).collect()).collect();
    let tints = lights.map(|l| channels(if private { mix(l.4, VIOLET, 0.8) } else { l.4 }));
    let (width, noise) = (w as usize, noise(w as usize));
    let mut rgb = [vec![0f32; width], vec![0f32; width], vec![0f32; width]];
    for (y, out) in dib.pixels().chunks_exact_mut(width).enumerate() {
        let yf = y as f32;
        let from_title = (yf / (46.0 * u)).min(1.0); // melts into the title bar colour
        let below = ((yf - top as f32) / (170.0 * u)).clamp(0.0, 1.0);
        for (row, b) in rgb.iter_mut().zip(base) {
            row.fill(b);
        }
        for (i, l) in lights.iter().enumerate() {
            let k = l.5 * bell(yf - l.1, l.3) * if l.6 { below } else { from_title };
            if k < 0.001 {
                continue; // too faint to see in this row
            }
            for ch in 0..3 {
                let k = k * (tints[i][ch] - base[ch]) * 0.62;
                for (v, c) in rgb[ch].iter_mut().zip(&cols[i]) {
                    *v += c * k;
                }
            }
        }
        // A little noise hides banding in the dark gradients.
        let n = &noise[y * 7919 % width..][..width];
        let [r, g, b] = &rgb;
        for ((((o, r), g), b), n) in out.iter_mut().zip(r).zip(g).zip(b).zip(n) {
            *o = pack([r + n, g + n, b + n]);
        }
    }
    Some(dib)
}

/// Random values in 0..1, twice `len` of them so a row can start anywhere in the first half.
fn noise(len: usize) -> Vec<f32> {
    let mut seed = 0x9e37_79b9u32;
    let next = |_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed & 255) as f32 / 255.0
    };
    (0..len * 2).map(next).collect()
}

/// Frosted glass: what is on the screen at (x, y), blurred and darkened, with a hint of colour.
pub fn frost(x: i32, y: i32, w: i32, h: i32, u: f32) -> Option<Dib> {
    let cell = (7.0 * u) as i32;
    let (sw, sh) = (w / cell + 2, h / cell + 2);
    let mut small = Dib::new(sw, sh)?;
    unsafe {
        let screen = GetDC(None);
        SetStretchBltMode(small.dc, HALFTONE);
        let _ = SetBrushOrgEx(small.dc, 0, 0, None);
        let _ = StretchBlt(small.dc, 0, 0, sw, sh, Some(screen), x, y, w, h, SRCCOPY);
        ReleaseDC(None, screen);
    }
    let mut soft: Vec<[f32; 3]> = small.pixels().iter().map(|p| [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32]).collect();
    let at = |x: i32, y: i32| (y.clamp(0, sh - 1) * sw + x.clamp(0, sw - 1)) as usize;
    for _ in 0..3 {
        let from = soft.clone();
        for y in 0..sh {
            for x in 0..sw {
                soft[at(x, y)] = std::array::from_fn(|c| {
                    let sum: f32 = (-1..=1).flat_map(|j| (-1..=1).map(move |i| (i, j))).map(|(i, j)| from[at(x + i, y + j)][c]).sum();
                    sum / 9.0
                });
            }
        }
    }
    let mut dib = Dib::new(w, h)?;
    let (base, you, me) = (channels(rgb(0x1b, 0x1d, 0x27)), channels(YOU), channels(ME));
    let (width, noise) = (w as usize, noise(w as usize));
    // Everything that depends only on the column: left cell, share of the right one, tint.
    let cols: Vec<(i32, f32, [f32; 3])> = (0..w)
        .map(|x| {
            let k = x as f32 / w as f32;
            let g = k * (sw - 1) as f32;
            (g as i32, g - (g as i32) as f32, std::array::from_fn(|q| base[q] * 0.66 + (you[q] + (me[q] - you[q]) * k) * 0.07))
        })
        .collect();
    for (y, out) in dib.pixels().chunks_exact_mut(width).enumerate() {
        let v = y as f32 / h as f32 * (sh - 1) as f32;
        let j = v as i32;
        let fy = v - j as f32;
        let top = 13.0 * (1.0 - y as f32 / (54.0 * u)).max(0.0); // light falls on the upper edge
        let n = &noise[y * 7919 % width..][..width];
        // Blend the two rows of cells once, then only sideways per pixel.
        let row: Vec<[f32; 3]> = (0..=sw).map(|i| std::array::from_fn(|q| soft[at(i, j)][q] * (1.0 - fy) + soft[at(i, j + 1)][q] * fy)).collect();
        for ((o, (i, fx, tint)), n) in out.iter_mut().zip(&cols).zip(n) {
            let (a, b) = (row[*i as usize], row[*i as usize + 1]);
            *o = pack(std::array::from_fn(|q| {
                let under = a[q] * (1.0 - fx) + b[q] * fx;
                // Bright pages are held down harder, so the text on top stays readable.
                tint[q] + under.min(70.0 + under * 0.22) * 0.34 + top + n
            }));
        }
    }
    Some(dib)
}

/// Draw the two drops over `area` (taken from the backdrop) at time `t` seconds.
/// `look` is the direction to the mouse, each axis in -1..1.
pub fn drops(backdrop: &Dib, area: Box2, u: f32, t: f32, look: (f32, f32)) -> Option<Dib> {
    let (w, h) = (area.w as i32, area.h as i32);
    let mut dib = Dib::new(w, h)?;
    unsafe {
        let _ = BitBlt(dib.dc, 0, 0, w, h, Some(backdrop.dc), area.x as i32, area.y as i32, SRCCOPY);
    }
    let (cx, cy) = (area.w / 2.0, area.h / 2.0);
    let reach = (43.0 + 15.0 * (t * 0.8).sin()) * u;
    let (s, c) = (t * 0.55).sin_cos();
    let sway = (t * 1.7).sin() * 3.0 * u;
    let a = (cx + c * reach, cy + s * reach * 0.42 + sway, 33.0 * u);
    let b = (cx - c * reach, cy - s * reach * 0.42 - sway, 28.0 * u);
    let (ca, cb) = (channels(YOU), channels(ME));
    let blink = |offset: f32| {
        let p = (t + offset).rem_euclid(4.3);
        if p < 0.18 { (p / 0.09 - 1.0).abs().max(0.08) } else { 1.0 }
    };
    let eyes = [(a, blink(0.0)), (b, blink(1.9))];
    let smooth = |lo: f32, hi: f32, v: f32| {
        let k = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
        k * k * (3.0 - 2.0 * k)
    };
    // Aries horns for the blue drop: two tapering curls, as (x, y, radius) beads.
    let mut horns = vec![0f32; (w * h) as usize];
    for side in [-1.0f32, 1.0] {
        for i in 0..=30 {
            let k = i as f32 / 30.0;
            let turn = std::f32::consts::PI * (0.92 + 1.55 * k);
            let r = (0.37 - 0.20 * k) * a.2;
            let (hx, hy) = (a.0 + side * (0.66 * a.2 + r * turn.cos()), a.1 - 0.80 * a.2 + r * turn.sin());
            let hr = (0.125 - 0.065 * k) * a.2;
            let span = |c: f32, max: i32| ((c - hr - 1.0) as i32).max(0)..((c + hr + 2.0) as i32).clamp(0, max);
            for y in span(hy, h) {
                for x in span(hx, w) {
                    let d = ((x as f32 + 0.5 - hx).powi(2) + (y as f32 + 0.5 - hy).powi(2)).sqrt();
                    let cover = &mut horns[(y * w + x) as usize];
                    *cover = cover.max((hr - d + 0.5).clamp(0.0, 1.0));
                }
            }
        }
    }
    // The coral drop carries a little spark.
    let spark = (b.0 + 0.62 * b.2, b.1 - 1.36 * b.2 + (t * 2.1).sin() * 1.5 * u, (0.42 + 0.05 * (t * 1.3).sin()) * b.2);
    let px = dib.pixels();
    let (ra, rb) = (a.2 * a.2, b.2 * b.2);
    for y in 0..h {
        let mid = y as f32 + 0.5;
        let (row_a, row_b) = ((mid - a.1).powi(2), (mid - b.1).powi(2));
        let row = (y * w) as usize;
        for x in 0..w {
            let (xf, yf) = (x as f32 + 0.5, y as f32 + 0.5);
            let (dax, dbx) = (xf - a.0, xf - b.0);
            let (da, db) = ((dax * dax + row_a).max(1.0), (dbx * dbx + row_b).max(1.0));
            // Same test as f < 0.26, without dividing.
            if ra * db + rb * da < 0.26 * da * db && horns[row + x as usize] == 0.0 {
                continue;
            }
            let (fa, fb) = (ra / da, rb / db);
            let f = fa + fb;
            let i = (y * w + x) as usize;
            let near = |o: (f32, f32, f32), k: f32| (xf - o.0).abs() < o.2 * k && (yf - o.1).abs() < o.2 * k;
            let horn = horns[i];
            let ray = if near(spark, 1.1) {
                let (dx, dy) = (xf - spark.0, yf - spark.1);
                let step = std::f32::consts::TAU / 9.0;
                let turn = (dy.atan2(dx) + t * 0.35).rem_euclid(step) - step / 2.0;
                let far = (dx * dx + dy * dy).sqrt();
                let width = 0.115 * spark.2 * (1.25 - 0.5 * far / spark.2);
                ((width - far * turn.sin().abs()).min(spark.2 - far) / u + 0.5).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let part = fb * fb / (fa * fa + fb * fb);
            let tint: [f32; 3] = std::array::from_fn(|i| ca[i] + (cb[i] - ca[i]) * part);
            let under = px[i];
            let mut out = [(under >> 16 & 255) as f32, (under >> 8 & 255) as f32, (under & 255) as f32];
            let mut blend = |c: [f32; 3], k: f32| {
                for ch in 0..3 {
                    out[ch] += (c[ch] - out[ch]) * k;
                }
            };
            // Fade the halo out before it reaches the bitmap's edge.
            let edge = (xf.min(area.w - xf).min(yf).min(area.h - yf) / (22.0 * u)).clamp(0.0, 1.0);
            blend(tint, (f.min(1.0) - 0.26).max(0.0).powi(2) * 0.60 * edge);
            let body = smooth(0.965, 1.045, f);
            if body > 0.0 {
                let rim = if f < 2.0 { (-(f - 1.0) * 3.2).exp().min(1.0) } else { 0.0 };
                blend(tint, body * (0.62 + 0.30 * rim));
                blend([255.0; 3], body * rim * 0.30);
                for (o, open) in eyes {
                    // Everything on the face sits between these lines.
                    let v = (yf - o.1) / o.2;
                    if !(-0.9..0.45).contains(&v) || !near(o, 1.0) {
                        continue;
                    }
                    // Reflection of a window, then the two eyes.
                    let (dx, dy) = ((xf - o.0 + 0.36 * o.2) / (0.30 * o.2), (yf - o.1 + 0.50 * o.2) / (0.17 * o.2));
                    let far = dx * dx + dy * dy;
                    if far < 5.0 {
                        blend([255.0; 3], (-far).exp() * 0.62 * body);
                    }
                    if v < -0.36 {
                        continue;
                    }
                    for side in [-1.0, 1.0] {
                        let ex = o.0 + (side * 0.25 + look.0 * 0.20) * o.2;
                        let ey = o.1 + (0.02 + look.1 * 0.16) * o.2;
                        let d = ((xf - ex) / (0.095 * o.2)).powi(2) + ((yf - ey) / (0.17 * o.2 * open)).powi(2);
                        blend([22.0, 22.0, 34.0], (1.0 - smooth(0.62, 1.30, d)) * 0.92);
                    }
                }
            }
            let mut top = |c: [f32; 3], k: f32| {
                for ch in 0..3 {
                    out[ch] += (c[ch] - out[ch]) * k;
                }
            };
            top([226.0, 234.0, 255.0], horn * 0.95);
            top([255.0, 176.0, 146.0], ray);
            px[i] = pack(out);
        }
    }
    Some(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests that measure time take turns, or they slow each other down.
    static TIMING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The drops move all the time on the start page, so a frame has to stay cheap.
    #[test]
    fn drops_are_cheap() {
        let _turn = TIMING.lock().unwrap_or_else(|e| e.into_inner());
        let back = aurora(1920, 900, 126, 1.5, false).unwrap();
        let area = Box2 { x: 700.0, y: 200.0, w: 450.0, h: 258.0 };
        let start = std::time::Instant::now();
        for i in 0..60 {
            assert!(drops(&back, area, 1.5, i as f32 * 0.21, (0.3, 0.1)).is_some());
        }
        let ms = start.elapsed().as_secs_f32() * 1000.0 / 60.0;
        println!("one frame: {ms:.2} ms");
        assert!(cfg!(debug_assertions) || ms < 4.0, "{ms} ms per frame");
    }

    /// Drawn while the user waits for a new tab or a menu to appear.
    #[test]
    fn backdrops_are_quick() {
        let _turn = TIMING.lock().unwrap_or_else(|e| e.into_inner());
        let best = |f: &dyn Fn() -> Option<Dib>| {
            (0..5).map(|_| { let t = std::time::Instant::now(); assert!(f().is_some()); t.elapsed().as_secs_f32() * 1000.0 }).fold(f32::MAX, f32::min)
        };
        let (full, menu) = (best(&|| aurora(2880, 1700, 126, 1.5, false)), best(&|| frost(0, 0, 480, 900, 1.5)));
        println!("aurora {full:.1} ms, frost {menu:.1} ms");
        assert!(cfg!(debug_assertions) || full < 90.0 && menu < 40.0, "{full} ms, {menu} ms");
    }

    /// Pages reuse the top of the start page's backdrop, so the two must match.
    #[test]
    fn the_strip_is_the_top_of_the_full_backdrop() {
        let (mut full, mut strip) = (aurora(900, 700, 84, 1.0, false).unwrap(), aurora(900, 84, 84, 1.0, false).unwrap());
        assert!(full.pixels()[..900 * 84] == *strip.pixels());
    }
}
