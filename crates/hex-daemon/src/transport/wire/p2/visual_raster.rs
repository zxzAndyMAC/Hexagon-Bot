#![forbid(unsafe_code)]
//! Host-only rendering onto a disposable copy of a confirmed frozen capture.
use super::*;
type Point = (f64, f64);
const ORANGE: [u8; 3] = [22, 115, 249]; // BMP is BGR.
const GLYPHS: [[u8; 7]; 9] = [
    [10, 10, 31, 10, 31, 10, 10],
    [4, 12, 4, 4, 4, 4, 14],
    [14, 17, 1, 2, 4, 8, 31],
    [30, 1, 1, 14, 1, 1, 30],
    [2, 6, 10, 18, 31, 2, 2],
    [31, 16, 16, 30, 1, 1, 30],
    [14, 16, 16, 30, 17, 17, 14],
    [31, 1, 2, 4, 8, 8, 8],
    [14, 17, 17, 14, 17, 17, 14],
];

pub(super) struct Raster<'a> {
    data: &'a mut [u8],
    stride: usize,
    step: usize,
    w: usize,
    h: usize,
    bottom_up: bool,
}

impl<'a> Raster<'a> {
    pub(super) fn open(bytes: &'a mut [u8], width: u32, height: u32) -> Result<Self> {
        valid(
            bytes.len() >= 54
                && &bytes[..2] == b"BM"
                && width > 0
                && height > 0
                && width.saturating_mul(height) <= 4_000_000,
        )?;
        let word = |i: usize| -> Result<u32> {
            Ok(u32::from_le_bytes(
                bytes[i..i + 4].try_into().map_err(|_| Error::Invalid)?,
            ))
        };
        let offset = word(10)? as usize;
        let dib = word(14)?;
        let rows = word(22)? as i32;
        let depth = u16::from_le_bytes([bytes[28], bytes[29]]);
        valid(
            word(2)? as usize == bytes.len()
                && matches!(dib, 40 | 52 | 56 | 108 | 124)
                && (14 + dib as usize..=4096).contains(&offset)
                && word(18)? == width
                && rows.unsigned_abs() == height
                && bytes[26..28] == [1, 0]
                && matches!(depth, 24 | 32)
                && word(30)? == 0,
        )?;
        let (w, h, step) = (width as usize, height as usize, usize::from(depth / 8));
        let stride = (w * step).next_multiple_of(4);
        let size = stride * h;
        valid((word(34)? == 0 || word(34)? as usize == size) && offset + size == bytes.len())?;
        Ok(Self {
            data: &mut bytes[offset..],
            stride,
            step,
            w,
            h,
            bottom_up: rows > 0,
        })
    }

    pub(super) fn pixel(&mut self, x: usize, y: usize) -> &mut [u8] {
        let row = if self.bottom_up { self.h - 1 - y } else { y };
        let start = row * self.stride + x * self.step;
        &mut self.data[start..start + self.step]
    }

    fn paint(&mut self, x: i32, y: i32, color: [u8; 3], alpha: f64) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || alpha <= 0.0 {
            return;
        }
        let px = self.pixel(x as usize, y as usize);
        for (out, c) in px.iter_mut().zip(color) {
            *out = (f64::from(*out) * (1.0 - alpha) + f64::from(c) * alpha).round() as u8;
        }
        if px.len() == 4 {
            px[3] = 255;
        }
    }

    fn dot(&mut self, center: Point, radius: f64) {
        let (cx, cy) = (center.0.round() as i32, center.1.round() as i32);
        let r = radius.ceil() as i32;
        for y in -r..=r {
            for x in -r..=r {
                if f64::from(x * x + y * y) <= radius * radius {
                    self.paint(cx + x, cy + y, ORANGE, 1.0);
                }
            }
        }
    }

    // Walk the major axis only. A diagonal never scans its whole bounding box.
    fn line(&mut self, a: Point, b: Point) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy).max(1.0);
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
        let horizontal = dx.abs() >= dy.abs();
        for i in 0..=steps {
            let t = f64::from(i) / f64::from(steps);
            let x = (a.0 + t * dx).round() as i32;
            let y = (a.1 + t * dy).round() as i32;
            for j in -3..=3 {
                let (u, v) = if horizontal { (x, y + j) } else { (x + j, y) };
                let dist = if a == b {
                    f64::from(j).abs()
                } else {
                    ((f64::from(u) - a.0) * dy - (f64::from(v) - a.1) * dx).abs() / length
                };
                self.paint(u, v, ORANGE, (2.25 - dist).clamp(0.0, 1.0));
            }
        }
    }

    fn rect(&mut self, a: Point, b: Point) {
        for corner in [(a.0, b.1), (b.0, a.1)] {
            self.line(a, corner);
            self.line(corner, b);
        }
    }

    pub(super) fn badge(&mut self, x: usize, y: usize, number: usize) {
        let x = x.min(self.w.saturating_sub(26)) as i32;
        let y = y.min(self.h.saturating_sub(18)) as i32;
        for j in 0..18 {
            for i in 0..26 {
                self.paint(x + i, y + j, ORANGE, 1.0);
            }
        }
        for (offset, glyph) in [(2, 0), (14, number)] {
            for (j, bits) in GLYPHS[glyph].iter().enumerate() {
                for i in 0..5 {
                    if bits & (16 >> i) != 0 {
                        for k in 0..4 {
                            let col = x + offset + i * 2 + k % 2;
                            let row = y + 2 + j as i32 * 2 + k / 2;
                            self.paint(col, row, [255; 3], 1.0);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn compose(
    shot: &br::Snapshot,
    strokes: &[h::BrushStroke],
    elements: &[PickedElement],
) -> Result<(Arc<br::Snapshot>, [u32; 2])> {
    let mut size = [0; 2];
    valid(elements.len() <= 8 && shot.viewport.width > 0 && shot.viewport.height > 0)?;
    let png = crate::assets::Sips::edit_png(shot.host_png(), |bmp, w, h| {
        let mut raster = Raster::open(bmp, w, h)?;
        size = [w, h];
        let pixel = |p: u16, size: u32| f64::from(p) * f64::from(size - 1) / 1000.0;
        let point = |&(x, y): &(u16, u16)| (pixel(x, w), pixel(y, h));
        for stroke in strokes {
            let points = &stroke.points;
            valid(!points.is_empty() && points.iter().all(|&(x, y)| x <= 1000 && y <= 1000))?;
            let a = point(&points[0]);
            let b = point(&points[points.len() - 1]);
            let (mut min, mut max) = (a, a);
            for (x, y) in points.iter().map(point) {
                min = (min.0.min(x), min.1.min(y));
                max = (max.0.max(x), max.1.max(y));
            }
            if (max.0 - min.0).hypot(max.1 - min.1) < 2.0 {
                raster.dot(((max.0 + min.0) / 2.0, (max.1 + min.1) / 2.0), 6.0);
                continue;
            }
            match stroke.kind {
                h::BrushKind::Rectangle => raster.rect(a, b),
                h::BrushKind::Arrow => {
                    raster.line(a, b);
                    let angle = (a.1 - b.1).atan2(a.0 - b.0);
                    for t in [angle - 0.5, angle + 0.5] {
                        raster.line(b, (b.0 + 14.0 * t.cos(), b.1 + 14.0 * t.sin()));
                    }
                }
                _ => {
                    for pair in points.windows(2) {
                        raster.line(point(&pair[0]), point(&pair[1]));
                    }
                }
            }
        }
        let sx = f64::from(w) / f64::from(shot.viewport.width);
        let sy = f64::from(h) / f64::from(shot.viewport.height);
        let mut labels = Vec::new();
        for element in elements {
            let bb = &element.bbox;
            let (x, y) = (bb.x * sx, bb.y * sy);
            let (right, bottom) = ((bb.x + bb.width) * sx, (bb.y + bb.height) * sy);
            valid(
                [x, y, right, bottom].into_iter().all(f64::is_finite)
                    && right > x.max(0.0)
                    && bottom > y.max(0.0)
                    && x < f64::from(w)
                    && y < f64::from(h),
            )?;
            let start = (x.max(0.0), y.max(0.0));
            let end = (right.min(f64::from(w - 1)), bottom.min(f64::from(h - 1)));
            raster.rect(start, end);
            labels.push((start.0 as usize, start.1 as usize));
        }
        for (i, (x, y)) in labels.into_iter().enumerate() {
            raster.badge(x, y, i + 1);
        }
        Ok(())
    })?;
    Ok((Arc::new(shot.annotated_png(png).map_err(map)?), size))
}

#[test]
fn inv_d57_visual_01_clipped_and_short_strokes() {
    let mut data = vec![0; 32 * 32 * 4];
    let mut r = Raster {
        data: &mut data,
        stride: 128,
        step: 4,
        w: 32,
        h: 32,
        bottom_up: true,
    };
    for (x, y) in [(0, 0), (31, 31), (15, 15)] {
        r.dot((x as f64, y as f64), 6.0);
        assert_eq!(r.pixel(x, y), &[22, 115, 249, 255]);
    }
    assert_eq!(&r.pixel(15, 21)[..3], &ORANGE);
    assert_eq!(&r.pixel(15, 22)[..3], &[0; 3]);
}
