//! The tray icon shared by the Unix backends: a white snowflake on a blue disc.

/// A white snowflake on a blue disc as straight (not premultiplied) RGBA, `size * size * 4` bytes.
pub fn snowflake_rgba(size: u32) -> Vec<u8> {
    use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

    let mut pixmap = Pixmap::new(size, size).expect("icon size is non-zero");
    let center = size as f32 / 2.0;

    let mut paint = Paint::default();
    paint.set_color_rgba8(0x2E, 0x7D, 0xD7, 0xFF);
    if let Some(disc) = PathBuilder::from_circle(center, center, center - 0.5) {
        pixmap.fill_path(
            &disc,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    paint.set_color_rgba8(0xFF, 0xFF, 0xFF, 0xFF);
    let stroke = Stroke {
        width: size as f32 / 11.0,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    let arm = center * 0.68;
    let mut builder = PathBuilder::new();
    for step in 0..3 {
        let angle = step as f32 * std::f32::consts::PI / 3.0;
        let (dx, dy) = (angle.cos() * arm, angle.sin() * arm);
        builder.move_to(center - dx, center - dy);
        builder.line_to(center + dx, center + dy);
    }
    if let Some(arms) = builder.finish() {
        pixmap.stroke_path(&arms, &paint, &stroke, Transform::identity(), None);
    }

    // tiny-skia stores premultiplied RGBA.
    let mut data = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.data().as_chunks::<4>().0 {
        let alpha = px[3];
        let straight = |c: u8| {
            if alpha == 0 {
                0
            } else {
                (c as u32 * 255 / alpha as u32).min(255) as u8
            }
        };
        data.extend_from_slice(&[straight(px[0]), straight(px[1]), straight(px[2]), alpha]);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_the_requested_size_and_is_not_blank() {
        let rgba = snowflake_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // The center of the disc is opaque, the corner outside it transparent.
        assert_eq!(rgba[(16 * 32 + 16) * 4 + 3], 255);
        assert_eq!(rgba[3], 0);
    }
}
