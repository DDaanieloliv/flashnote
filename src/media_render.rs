//! Server-side rendering of occlusion masks onto images for downloads.
//!
//! The review UI draws masks as an SVG overlay. When a user downloads a note's
//! image "with occlusion", the same normalized shapes are painted onto the
//! bitmap here so the result is a self-contained PNG.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbaImage};

use crate::models::{Shape, ShapeKind};

/// Matches the notebook theme's mask fill (`--occl-mask-fill` in light mode).
const MASK_RGB: [u8; 3] = [30, 41, 59];
const MASK_ALPHA: f32 = 0.975;
/// Supersamples per axis, for slightly smoother shape edges.
const SAMPLES: u32 = 2;

/// Decode `original` and paint every occlusion shape over it, returning PNG bytes.
pub fn render_occluded_png(original: &[u8], shapes: &[Shape]) -> Result<Vec<u8>, String> {
    let decoded = image::load_from_memory(original)
        .map_err(|e| format!("could not decode image: {e}"))?;
    let mut rgba = decoded.to_rgba8();
    for shape in shapes {
        paint_shape(&mut rgba, shape);
    }
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("could not encode PNG: {e}"))?;
    Ok(out.into_inner())
}

fn shape_bounds(shape: &Shape) -> Option<(f64, f64, f64, f64)> {
    match shape.kind {
        ShapeKind::Rect | ShapeKind::Ellipse => {
            let (x, y, w, h) = (
                shape.x?,
                shape.y?,
                shape.w?,
                shape.h?,
            );
            Some((x, y, x + w, y + h))
        }
        ShapeKind::Polygon => {
            let points = shape.points.as_ref()?;
            if points.is_empty() {
                return None;
            }
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for p in points {
                if !p[0].is_finite() || !p[1].is_finite() {
                    return None;
                }
                min_x = min_x.min(p[0]);
                min_y = min_y.min(p[1]);
                max_x = max_x.max(p[0]);
                max_y = max_y.max(p[1]);
            }
            Some((min_x, min_y, max_x, max_y))
        }
    }
}

fn point_in_shape(shape: &Shape, nx: f64, ny: f64) -> bool {
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return false;
    }
    match shape.kind {
        ShapeKind::Rect => {
            let (Some(x), Some(y), Some(w), Some(h)) =
                (shape.x, shape.y, shape.w, shape.h)
            else {
                return false;
            };
            nx >= x && nx <= x + w && ny >= y && ny <= y + h
        }
        ShapeKind::Ellipse => {
            let (Some(x), Some(y), Some(w), Some(h)) =
                (shape.x, shape.y, shape.w, shape.h)
            else {
                return false;
            };
            if w <= 0.0 || h <= 0.0 {
                return false;
            }
            let cx = x + w / 2.0;
            let cy = y + h / 2.0;
            let dx = (nx - cx) / (w / 2.0);
            let dy = (ny - cy) / (h / 2.0);
            dx * dx + dy * dy <= 1.0
        }
        ShapeKind::Polygon => {
            let Some(points) = shape.points.as_ref() else {
                return false;
            };
            if points.len() < 3 {
                return false;
            }
            // Standard ray-casting test.
            let mut inside = false;
            let mut j = points.len() - 1;
            for i in 0..points.len() {
                let (xi, yi) = (points[i][0], points[i][1]);
                let (xj, yj) = (points[j][0], points[j][1]);
                let straddles = (yi > ny) != (yj > ny);
                if straddles {
                    let x_cross = (xj - xi) * (ny - yi) / (yj - yi) + xi;
                    if nx < x_cross {
                        inside = !inside;
                    }
                }
                j = i;
            }
            inside
        }
    }
}

fn paint_shape(img: &mut RgbaImage, shape: &Shape) {
    let Some((min_x, min_y, max_x, max_y)) = shape_bounds(shape) else {
        return;
    };
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return;
    }
    let min_x = min_x.clamp(0.0, 1.0);
    let min_y = min_y.clamp(0.0, 1.0);
    let max_x = max_x.clamp(0.0, 1.0);
    let max_y = max_y.clamp(0.0, 1.0);
    if max_x <= min_x || max_y <= min_y {
        return;
    }
    let x0 = ((min_x * w as f64).floor() as i64).clamp(0, w as i64 - 1) as u32;
    let y0 = ((min_y * h as f64).floor() as i64).clamp(0, h as i64 - 1) as u32;
    let x1 = ((max_x * w as f64).ceil() as i64).clamp(1, w as i64) as u32;
    let y1 = ((max_y * h as f64).ceil() as i64).clamp(1, h as i64) as u32;
    let samples = (SAMPLES * SAMPLES) as f32;

    for py in y0..y1 {
        for px in x0..x1 {
            let mut hits = 0u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let nx = (px as f64 + (sx as f64 + 0.5) / SAMPLES as f64) / w as f64;
                    let ny = (py as f64 + (sy as f64 + 0.5) / SAMPLES as f64) / h as f64;
                    if point_in_shape(shape, nx, ny) {
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let src_a = MASK_ALPHA * (hits as f32 / samples);
            let p = img.get_pixel_mut(px, py);
            let dst_a = p[3] as f32 / 255.0;
            let out_a = src_a + dst_a * (1.0 - src_a);
            if out_a <= 0.0 {
                continue;
            }
            for c in 0..3 {
                let blended = (MASK_RGB[c] as f32 * src_a
                    + p[c] as f32 * dst_a * (1.0 - src_a))
                    / out_a;
                p[c] = blended.round().clamp(0.0, 255.0) as u8;
            }
            p[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ShapeKind;

    fn encode_png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn rect_mask_darkens_covered_pixels_only() {
        let img = RgbaImage::from_pixel(20, 20, image::Rgba([255, 255, 255, 255]));
        let shape = Shape {
            id: "a".into(),
            kind: ShapeKind::Rect,
            x: Some(0.0),
            y: Some(0.0),
            w: Some(0.5),
            h: Some(0.5),
            points: None,
        };
        let png = render_occluded_png(&encode_png(&img), &[shape]).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        let inside = decoded.get_pixel(2, 2);
        let outside = decoded.get_pixel(15, 15);
        assert!(inside[0] < 80 && inside[1] < 90 && inside[2] < 110);
        assert_eq!(*outside, image::Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn ellipse_and_polygon_mask_their_regions() {
        let img = RgbaImage::from_pixel(24, 24, image::Rgba([255, 255, 255, 255]));
        let ellipse = Shape {
            id: "e".into(),
            kind: ShapeKind::Ellipse,
            x: Some(0.0),
            y: Some(0.0),
            w: Some(0.5),
            h: Some(0.5),
            points: None,
        };
        let polygon = Shape {
            id: "p".into(),
            kind: ShapeKind::Polygon,
            x: None,
            y: None,
            w: None,
            h: None,
            points: Some(vec![[0.5, 0.5], [1.0, 0.5], [1.0, 1.0], [0.5, 1.0]]),
        };
        let png = render_occluded_png(&encode_png(&img), &[ellipse, polygon]).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        // Center of ellipse is dark; corner outside ellipse is white.
        assert!(decoded.get_pixel(6, 6)[0] < 90);
        assert_eq!(decoded.get_pixel(2, 20)[0], 255);
        // Center of polygon is dark.
        assert!(decoded.get_pixel(18, 18)[0] < 90);
    }
}
