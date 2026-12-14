#![forbid(unsafe_code)]

//! Original Modleaf artwork used in the macOS bundle and the window icon.

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

/// Render the icon as a square image of straight-alpha RGBA8 pixels.
/// Invalid dimensions (zero or greater than 4096) produce an empty buffer.
pub fn icon_rgba(edge: u32) -> Vec<u8> {
    if !(1..=4096).contains(&edge) {
        return Vec::new();
    }
    let Some(mut icon) = Pixmap::new(edge, edge) else {
        return Vec::new();
    };
    let scale = Transform::from_scale(edge as f32 / 1024.0, edge as f32 / 1024.0);

    // An inset rounded square with a low, broad shadow and an enamel-colored face.
    for (index, alpha) in [7u8, 9, 11, 13].into_iter().enumerate() {
        let margin = 84.0 + index as f32 * 5.0;
        let shape = tile(margin, 38.0 - index as f32 * 3.0);
        fill(&mut icon, &shape, &solid(3, 24, 22, alpha), scale);
    }
    let base = tile(106.0, 0.0);
    let base_paint = ramp(
        (146.0, 105.0),
        (820.0, 932.0),
        &[
            (0.0, (31, 87, 79, 255)),
            (0.48, (18, 57, 56, 255)),
            (1.0, (9, 32, 35, 255)),
        ],
    );
    fill(&mut icon, &base, &base_paint, scale);
    let outer_color = ramp(
        (330.0, 106.0),
        (754.0, 920.0),
        &[
            (0.0, (165, 223, 196, 125)),
            (0.58, (111, 172, 162, 40)),
            (1.0, (79, 137, 129, 72)),
        ],
    );
    stroke(&mut icon, &tile(110.0, 0.0), &outer_color, 5.0, scale);

    let left_leaf = left_mark();
    let right_leaf = right_mark();
    let leaf_shadow = solid(3, 24, 28, 102);
    let lowered = Transform::from_translate(0.0, 14.0).post_concat(scale);
    fill(&mut icon, &left_leaf, &leaf_shadow, lowered);
    fill(&mut icon, &right_leaf, &leaf_shadow, lowered);

    // The enclosing contours form the M. A rounded tip and a recessed vein
    // identify each half as a leaf, even when the mark is scaled down.
    let mint = ramp(
        (264.0, 297.0),
        (556.0, 730.0),
        &[
            (0.0, (201, 249, 221, 255)),
            (0.52, (143, 231, 203, 255)),
            (1.0, (86, 184, 163, 255)),
        ],
    );
    let jade = ramp(
        (780.0, 261.0),
        (482.0, 756.0),
        &[
            (0.0, (167, 234, 148, 255)),
            (0.54, (100, 211, 151, 255)),
            (1.0, (46, 169, 136, 255)),
        ],
    );
    fill(&mut icon, &left_leaf, &mint, scale);
    fill(&mut icon, &right_leaf, &jade, scale);

    let mut left_vein = PathBuilder::new();
    left_vein.move_to(326.0, 335.0);
    left_vein.cubic_to(408.0, 386.0, 469.0, 465.0, 508.0, 541.0);
    let left_vein = left_vein.finish().expect("left vein");
    let vein_paint = ramp(
        (326.0, 335.0),
        (508.0, 541.0),
        &[(0.0, (249, 255, 243, 120)), (1.0, (250, 255, 247, 0))],
    );
    stroke(&mut icon, &left_vein, &vein_paint, 8.0, scale);

    let mut right_vein = PathBuilder::new();
    right_vein.move_to(694.0, 335.0);
    right_vein.cubic_to(613.0, 378.0, 554.0, 459.0, 518.0, 551.0);
    let right_vein = right_vein.finish().expect("right vein");
    let vein_paint = ramp(
        (694.0, 335.0),
        (518.0, 551.0),
        &[(0.0, (236, 254, 220, 123)), (1.0, (231, 254, 219, 0))],
    );
    stroke(&mut icon, &right_vein, &vein_paint, 8.0, scale);

    // One small connection mark, proportioned to remain separate from the M.
    fill(
        &mut icon,
        &socket(786.0, 274.0, 24.0),
        &solid(129, 209, 170, 40),
        scale,
    );
    fill(
        &mut icon,
        &socket(786.0, 274.0, 12.5),
        &solid(205, 246, 176, 255),
        scale,
    );

    // tiny-skia stores premultiplied pixels; png and window icons take straight alpha.
    let mut pixels = icon.take();
    for pixel in pixels.chunks_exact_mut(4) {
        let a = u32::from(pixel[3]);
        if a == 0 {
            pixel[..3].fill(0);
        } else if a < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    pixels
}

fn tile(inset: f32, drop: f32) -> Path {
    let l = inset;
    let r = 1024.0 - inset;
    let t = l + drop;
    let b = r + drop;
    let radius = (r - l) * 0.271;
    let tension = radius * 0.155;
    let mut p = PathBuilder::new();
    p.move_to(l + radius, t);
    p.line_to(r - radius, t);
    p.cubic_to(r - tension, t, r, t + tension, r, t + radius);
    p.line_to(r, b - radius);
    p.cubic_to(r, b - tension, r - tension, b, r - radius, b);
    p.line_to(l + radius, b);
    p.cubic_to(l + tension, b, l, b - tension, l, b - radius);
    p.line_to(l, t + radius);
    p.cubic_to(l, t + tension, l + tension, t, l + radius, t);
    p.close();
    p.finish().expect("tile geometry")
}

fn left_mark() -> Path {
    let mut p = PathBuilder::new();
    p.move_to(250.0, 690.0);
    p.line_to(250.0, 422.0);
    p.cubic_to(250.0, 359.0, 276.0, 313.0, 318.0, 289.0);
    p.cubic_to(328.0, 283.0, 342.0, 283.0, 353.0, 290.0);
    p.cubic_to(423.0, 334.0, 480.0, 416.0, 522.0, 507.0);
    p.cubic_to(550.0, 569.0, 536.0, 626.0, 509.0, 662.0);
    p.cubic_to(460.0, 563.0, 402.0, 492.0, 346.0, 451.0);
    p.line_to(346.0, 690.0);
    p.cubic_to(346.0, 707.0, 332.0, 721.0, 315.0, 721.0);
    p.line_to(281.0, 721.0);
    p.cubic_to(264.0, 721.0, 250.0, 707.0, 250.0, 690.0);
    p.close();
    p.finish().expect("left leaf geometry")
}

fn right_mark() -> Path {
    let mut p = PathBuilder::new();
    p.move_to(508.0, 662.0);
    p.cubic_to(479.0, 636.0, 470.0, 577.0, 499.0, 507.0);
    p.cubic_to(541.0, 408.0, 600.0, 332.0, 669.0, 290.0);
    p.cubic_to(680.0, 283.0, 694.0, 283.0, 705.0, 289.0);
    p.cubic_to(749.0, 314.0, 774.0, 361.0, 774.0, 422.0);
    p.line_to(774.0, 690.0);
    p.cubic_to(774.0, 707.0, 760.0, 721.0, 743.0, 721.0);
    p.line_to(710.0, 721.0);
    p.cubic_to(693.0, 721.0, 679.0, 707.0, 679.0, 690.0);
    p.line_to(679.0, 451.0);
    p.cubic_to(622.0, 494.0, 564.0, 565.0, 517.0, 653.0);
    p.cubic_to(514.0, 659.0, 511.0, 662.0, 508.0, 662.0);
    p.close();
    p.finish().expect("right leaf geometry")
}

fn socket(x: f32, y: f32, radius: f32) -> Path {
    let mut p = PathBuilder::new();
    p.push_circle(x, y, radius);
    p.finish().expect("connection mark")
}

fn fill(pixmap: &mut Pixmap, path: &Path, paint: &Paint<'_>, scale: Transform) {
    pixmap.fill_path(path, paint, FillRule::Winding, scale, None);
}

fn stroke(pixmap: &mut Pixmap, path: &Path, paint: &Paint<'_>, width: f32, scale: Transform) {
    let stroke = Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, paint, &stroke, scale, None);
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    p.set_color_rgba8(r, g, b, a);
    p
}

type Rgba = (u8, u8, u8, u8);

fn ramp(from: (f32, f32), to: (f32, f32), stops: &[(f32, Rgba)]) -> Paint<'static> {
    let stops = stops
        .iter()
        .map(|(at, (r, g, b, a))| GradientStop::new(*at, Color::from_rgba8(*r, *g, *b, *a)))
        .collect();
    Paint {
        anti_alias: true,
        shader: LinearGradient::new(
            Point::from_xy(from.0, from.1),
            Point::from_xy(to.0, to.1),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
        .expect("icon gradient"),
        ..Paint::default()
    }
}

#[cfg(test)]
mod tests {
    use super::icon_rgba;

    #[test]
    fn icon_has_transparent_corners_and_a_legible_mark() {
        for edge in [16, 64, 256] {
            let pixels = icon_rgba(edge);
            assert_eq!(pixels.len(), (edge * edge * 4) as usize);
            assert_eq!(&pixels[..4], &[0, 0, 0, 0]);
            let sample = |x: u32, y: u32| {
                let i = ((y * edge / 1024 * edge + x * edge / 1024) * 4) as usize;
                &pixels[i..i + 4]
            };
            assert_eq!(sample(512, 800)[3], 255);
            assert!(sample(300, 560)[1] > 170, "left leaf at {edge}");
            assert!(sample(730, 560)[1] > 160, "right leaf at {edge}");
            assert!(
                sample(512, 715)[1] < 100,
                "open space under the mark at {edge}"
            );
        }
        assert!(icon_rgba(0).is_empty());
        assert!(icon_rgba(5000).is_empty());
    }
}
