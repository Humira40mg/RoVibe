//! Pictures made for agents to read: several Studio screenshots on one image, each with a caption, so a
//! model sees movement (a film strip), several angles, or a before/after in one look; names written on
//! the parts it sees; and players' paths seen from above.
//!
//! Everything is drawn here with the `image` crate and the window's Nunito font (SIL OFL), so the MCP
//! server needs no other library. Images stay small (cells of about 400 px): a model reads them cheaply.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, VariableFont};
pub use image::{Rgba, RgbaImage, imageops};

static FONT: &[u8] = include_bytes!("../../rovibe-gtk/fonts/Nunito.ttf");

pub const INK: Rgba<u8> = Rgba([42, 26, 16, 255]);
pub const CREAM: Rgba<u8> = Rgba([243, 227, 195, 255]);
pub const ORANGE: Rgba<u8> = Rgba([232, 98, 44, 255]);
pub const MUSTARD: Rgba<u8> = Rgba([242, 179, 61, 255]);
const GRID: Rgba<u8> = Rgba([74, 52, 36, 255]);

/// Colours told apart at a glance, one per player.
pub const PLAYER_COLORS: [Rgba<u8>; 8] = [
    Rgba([232, 98, 44, 255]),
    Rgba([64, 160, 200, 255]),
    Rgba([242, 179, 61, 255]),
    Rgba([120, 190, 90, 255]),
    Rgba([200, 90, 170, 255]),
    Rgba([240, 240, 240, 255]),
    Rgba([150, 110, 230, 255]),
    Rgba([60, 200, 170, 255]),
];

fn font() -> FontRef<'static> {
    FontRef::try_from_slice(FONT).expect("the bundled font")
}

/// The same font in its heaviest weight, for words read at a glance over a video.
fn heavy_font() -> FontRef<'static> {
    let mut f = font();
    f.set_variation(b"wght", 900.0);
    f
}

/// Reads a screenshot (PNG, JPEG…).
pub fn decode(bytes: &[u8]) -> anyhow::Result<RgbaImage> {
    Ok(image::load_from_memory(bytes)?.to_rgba8())
}

pub fn png(img: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// A small JPEG of the picture, for what goes back to the agent (photos compress ten times better).
pub fn jpeg(img: &RgbaImage, quality: u8) -> anyhow::Result<Vec<u8>> {
    let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 95))
        .encode_image(&rgb)?;
    Ok(out)
}

/// Scaled to `w` pixels wide, keeping its shape.
pub fn fit_width(img: &RgbaImage, w: u32) -> RgbaImage {
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return RgbaImage::from_pixel(w, w * 9 / 16, INK);
    }
    if iw == w {
        return img.clone();
    }
    let h = ((ih as f64) * (w as f64) / (iw as f64)).round().max(1.0) as u32;
    imageops::resize(img, w, h, imageops::FilterType::Triangle)
}

fn blend(dst: &mut Rgba<u8>, c: Rgba<u8>, a: f32) {
    let a = a.clamp(0.0, 1.0) * (c.0[3] as f32 / 255.0);
    let under = dst.0[3] as f32 / 255.0 * (1.0 - a);
    let all = a + under;
    if all <= 0.0 {
        return;
    }
    for i in 0..3 {
        dst.0[i] = ((dst.0[i] as f32 * under + c.0[i] as f32 * a) / all).round() as u8;
    }
    dst.0[3] = (all * 255.0).round() as u8;
}

/// Width of a text in pixels at `size`.
pub fn text_width(text: &str, size: f32) -> f32 {
    width_in(&font(), text, size)
}

/// Width of a text written with [`heavy`].
pub fn heavy_width(text: &str, size: f32) -> f32 {
    width_in(&heavy_font(), text, size)
}

fn width_in(f: &FontRef, text: &str, size: f32) -> f32 {
    let s = f.as_scaled(PxScale::from(size));
    let mut w = 0.0;
    let mut prev = None;
    for ch in text.chars() {
        let id = s.glyph_id(ch);
        if let Some(p) = prev {
            w += s.kern(p, id);
        }
        w += s.h_advance(id);
        prev = Some(id);
    }
    w
}

/// Writes `text` with its top-left corner at (x, y).
pub fn text(img: &mut RgbaImage, x: f32, y: f32, size: f32, color: Rgba<u8>, text: &str) {
    write_in(&font(), img, (x, y), size, color, text);
}

/// Like [`text`], in the heaviest weight.
pub fn heavy(img: &mut RgbaImage, x: f32, y: f32, size: f32, color: Rgba<u8>, text: &str) {
    write_in(&heavy_font(), img, (x, y), size, color, text);
}

fn write_in(
    f: &FontRef,
    img: &mut RgbaImage,
    (x, y): (f32, f32),
    size: f32,
    color: Rgba<u8>,
    text: &str,
) {
    let s = f.as_scaled(PxScale::from(size));
    let base = y + s.ascent();
    let mut pen = x;
    let mut prev = None;
    let (w, h) = img.dimensions();
    for ch in text.chars() {
        let id = s.glyph_id(ch);
        if let Some(p) = prev {
            pen += s.kern(p, id);
        }
        let g = id.with_scale_and_position(PxScale::from(size), ab_glyph::point(pen, base));
        pen += s.h_advance(id);
        prev = Some(id);
        if let Some(o) = f.outline_glyph(g) {
            let b = o.px_bounds();
            o.draw(|gx, gy, cov| {
                let px = b.min.x as i32 + gx as i32;
                let py = b.min.y as i32 + gy as i32;
                if px >= 0 && py >= 0 && (px as u32) < w && (py as u32) < h {
                    blend(img.get_pixel_mut(px as u32, py as u32), color, cov);
                }
            });
        }
    }
}

pub fn fill_rect(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, c: Rgba<u8>, alpha: f32) {
    let (iw, ih) = img.dimensions();
    for py in y.max(0)..(y + h).min(ih as i32) {
        for px in x.max(0)..(x + w).min(iw as i32) {
            blend(img.get_pixel_mut(px as u32, py as u32), c, alpha);
        }
    }
}

fn dot(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, c: Rgba<u8>) {
    let (iw, ih) = img.dimensions();
    let (x0, x1) = (
        (cx - r - 1.0).max(0.0) as u32,
        ((cx + r + 1.0) as u32).min(iw),
    );
    let (y0, y1) = (
        (cy - r - 1.0).max(0.0) as u32,
        ((cy + r + 1.0) as u32).min(ih),
    );
    for py in y0..y1 {
        for px in x0..x1 {
            let d = ((px as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            if a > 0.0 {
                blend(img.get_pixel_mut(px, py), c, a);
            }
        }
    }
}

fn line(img: &mut RgbaImage, a: (f32, f32), b: (f32, f32), width: f32, c: Rgba<u8>) {
    let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let steps = (len / 0.7).ceil().max(1.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        dot(
            img,
            a.0 + (b.0 - a.0) * t,
            a.1 + (b.1 - a.1) * t,
            width / 2.0,
            c,
        );
    }
}

/// A caption in a box: dark on a light box or light on a dark one.
fn tag(
    img: &mut RgbaImage,
    x: f32,
    y: f32,
    size: f32,
    bg: Rgba<u8>,
    fg: Rgba<u8>,
    s: &str,
) -> (f32, f32) {
    let pad = size * 0.35;
    let w = text_width(s, size) + pad * 2.0;
    let h = size * 1.3;
    fill_rect(
        img,
        x as i32,
        y as i32,
        w.ceil() as i32,
        h.ceil() as i32,
        bg,
        0.88,
    );
    text(img, x + pad, y + size * 0.08, size, fg, s);
    (w, h)
}

/// One picture of a sheet and what it shows.
pub struct Cell {
    pub image: RgbaImage,
    /// Big, in the corner: "3", "top"…
    pub badge: String,
    /// Under the picture: "1.5 s", "before · 14:02"…
    pub caption: String,
}

/// Pictures side by side in `cols` columns, each `cell_w` wide, under an optional title.
pub fn grid(cells: &[Cell], cols: u32, cell_w: u32, title: Option<&str>) -> RgbaImage {
    let cols = cols.clamp(1, cells.len().max(1) as u32);
    let rows = (cells.len() as u32).div_ceil(cols).max(1);
    let scaled: Vec<RgbaImage> = cells.iter().map(|c| fit_width(&c.image, cell_w)).collect();
    let img_h = scaled
        .iter()
        .map(|i| i.height())
        .max()
        .unwrap_or(cell_w * 9 / 16);
    let (gap, cap_h) = (8u32, 26u32);
    let title_h = if title.is_some() { 34 } else { 0 };
    let w = cols * cell_w + (cols + 1) * gap;
    let h = title_h + rows * (img_h + cap_h) + (rows + 1) * gap;
    let mut out = RgbaImage::from_pixel(w, h, INK);
    if let Some(t) = title {
        text(&mut out, gap as f32, 6.0, 20.0, MUSTARD, t);
    }
    for (i, (c, img)) in cells.iter().zip(&scaled).enumerate() {
        let (cx, cy) = (i as u32 % cols, i as u32 / cols);
        let x = gap + cx * (cell_w + gap);
        let y = title_h + gap + cy * (img_h + cap_h + gap);
        imageops::overlay(&mut out, img, x as i64, y as i64);
        if !c.badge.is_empty() {
            tag(
                &mut out,
                x as f32 + 4.0,
                y as f32 + 4.0,
                18.0,
                ORANGE,
                CREAM,
                &c.badge,
            );
        }
        text(
            &mut out,
            x as f32 + 2.0,
            (y + img_h + 3) as f32,
            16.0,
            CREAM,
            &c.caption,
        );
    }
    out
}

/// A name written on the picture, at a fraction of its width and height (0..1).
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub x: f32,
    pub y: f32,
}

/// Writes the names on the picture (scale it to its size on the sheet first, so the names stay readable): a dot where the thing is, its name in a box beside it, moved down
/// when it would cover another name.
pub fn annotate(img: &mut RgbaImage, labels: &[Label]) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let size = (w / 45.0).clamp(13.0, 18.0);
    let mut taken: Vec<(f32, f32, f32, f32)> = vec![];
    for l in labels.iter().take(24) {
        if !(0.0..=1.0).contains(&l.x) || !(0.0..=1.0).contains(&l.y) {
            continue;
        }
        let (px, py) = (l.x * w, l.y * h);
        dot(img, px, py, 4.0, INK);
        dot(img, px, py, 2.6, MUSTARD);
        let name: String = l.text.chars().take(32).collect();
        let bw = text_width(&name, size) + size * 0.7;
        let bh = size * 1.3;
        let mut bx = (px + 7.0).min(w - bw - 2.0).max(2.0);
        // max/min, not clamp: on a picture smaller than the box, clamp would panic.
        let mut by = (py - bh / 2.0).min(h - bh - 2.0).max(2.0);
        for _ in 0..12 {
            let hit = taken
                .iter()
                .any(|&(x, y, tw, th)| bx < x + tw && x < bx + bw && by < y + th && y < by + bh);
            if !hit {
                break;
            }
            by += bh + 2.0;
            if by + bh > h {
                by = 2.0;
                bx = (bx + bw / 2.0).min(w - bw - 2.0);
            }
        }
        taken.push((bx, by, bw, bh));
        tag(img, bx, by, size, CREAM, INK, &name);
    }
}

/// A player's path seen from above: times (s) and positions (x, z in studs).
pub struct Trail {
    pub name: String,
    pub points: Vec<(f32, f32, f32)>,
    /// Moments worth a mark: (time, text), such as "died".
    pub events: Vec<(f32, String)>,
}

fn trail_length(t: &Trail) -> f32 {
    t.points
        .windows(2)
        .map(|w| ((w[1].1 - w[0].1).powi(2) + (w[1].2 - w[0].2).powi(2)).sqrt())
        .sum()
}

/// One panel per player, all on the same scale (north up: -Z), with a grid every few studs, the
/// start (circle) and the end (square), and a line of numbers under each.
pub fn trails(players: &[Trail], panel: u32, title: Option<&str>) -> RgbaImage {
    let all = players.iter().flat_map(|p| p.points.iter());
    let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for &(_, x, z) in all {
        x0 = x0.min(x);
        x1 = x1.max(x);
        z0 = z0.min(z);
        z1 = z1.max(z);
    }
    if x0 > x1 {
        (x0, x1, z0, z1) = (-10.0, 10.0, -10.0, 10.0);
    }
    let span = ((x1 - x0).max(z1 - z0)).max(10.0) * 1.15;
    let (cxw, czw) = ((x0 + x1) / 2.0, (z0 + z1) / 2.0);
    let margin = 12.0;
    let scale = (panel as f32 - margin * 2.0) / span;
    let to_px = |x: f32, z: f32| {
        (
            panel as f32 / 2.0 + (x - cxw) * scale,
            panel as f32 / 2.0 + (z - czw) * scale,
        )
    };
    // A round grid step: 5, 10, 25, 50, 100… studs, about 6 lines across.
    let step = [1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0]
        .into_iter()
        .find(|s| span / s <= 8.0)
        .unwrap_or(2500.0);
    let cells: Vec<Cell> = players
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let color = PLAYER_COLORS[i % PLAYER_COLORS.len()];
            let mut img = RgbaImage::from_pixel(panel, panel, Rgba([30, 18, 11, 255]));
            let mut g = (x0 - span).div_euclid(step) * step;
            while g < x1 + span {
                let (px, _) = to_px(g, czw);
                if (0.0..panel as f32).contains(&px) {
                    fill_rect(&mut img, px as i32, 0, 1, panel as i32, GRID, 1.0);
                }
                g += step;
            }
            let mut g = (z0 - span).div_euclid(step) * step;
            while g < z1 + span {
                let (_, py) = to_px(cxw, g);
                if (0.0..panel as f32).contains(&py) {
                    fill_rect(&mut img, 0, py as i32, panel as i32, 1, GRID, 1.0);
                }
                g += step;
            }
            for w in p.points.windows(2) {
                line(
                    &mut img,
                    to_px(w[0].1, w[0].2),
                    to_px(w[1].1, w[1].2),
                    2.5,
                    color,
                );
            }
            if let Some(&(_, x, z)) = p.points.first() {
                let (a, b) = to_px(x, z);
                dot(&mut img, a, b, 6.0, CREAM);
                dot(&mut img, a, b, 4.0, color);
            }
            if let Some(&(_, x, z)) = p.points.last() {
                let (a, b) = to_px(x, z);
                fill_rect(&mut img, a as i32 - 5, b as i32 - 5, 10, 10, CREAM, 1.0);
                fill_rect(&mut img, a as i32 - 3, b as i32 - 3, 6, 6, color, 1.0);
            }
            for (t, what) in &p.events {
                let at = p
                    .points
                    .iter()
                    .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()));
                if let Some(&(_, x, z)) = at {
                    let (a, b) = to_px(x, z);
                    tag(
                        &mut img,
                        a + 6.0,
                        b - 8.0,
                        13.0,
                        CREAM,
                        INK,
                        &format!("{what} {t:.0}s"),
                    );
                }
            }
            text(
                &mut img,
                6.0,
                panel as f32 - 20.0,
                13.0,
                CREAM,
                &format!("grid {step} studs"),
            );
            let secs = p.points.last().map(|l| l.0).unwrap_or(0.0)
                - p.points.first().map(|f| f.0).unwrap_or(0.0);
            Cell {
                image: img,
                badge: p.name.clone(),
                caption: format!("{:.0} studs in {secs:.0} s", trail_length(p)),
            }
        })
        .collect();
    let cols = (players.len() as u32).clamp(1, 4);
    grid(&cells, cols, panel, title)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: Rgba<u8>) -> RgbaImage {
        RgbaImage::from_pixel(w, h, c)
    }

    #[test]
    fn a_sheet_of_frames() {
        let cells: Vec<Cell> = (0..8)
            .map(|i| Cell {
                image: solid(1280, 720, Rgba([i * 30, 100, 200, 255])),
                badge: (i + 1).to_string(),
                caption: format!("{:.1} s", i as f32 * 0.5),
            })
            .collect();
        let g = grid(&cells, 4, 400, Some("Film"));
        // 4 columns of 400 px and gaps; two rows of 225 px pictures with captions, and the title.
        assert_eq!(g.width(), 4 * 400 + 5 * 8);
        assert_eq!(g.height(), 34 + 2 * (225 + 26) + 3 * 8);
        // The badge is drawn in orange over the first picture.
        let p = g.get_pixel(8 + 6, 34 + 8 + 6);
        assert!(p.0[0] > 180 && p.0[1] < 140, "{p:?}");
        // Text was drawn: the caption row is not uniform.
        let row: Vec<_> = (8..200)
            .map(|x| *g.get_pixel(x, 34 + 8 + 225 + 12))
            .collect();
        assert!(row.iter().any(|p| *p != INK));
        let bytes = png(&g).unwrap();
        assert_eq!(decode(&bytes).unwrap().dimensions(), g.dimensions());
    }

    #[test]
    fn labels_stay_on_the_picture_and_apart() {
        // A picture smaller than a name's box takes it without panicking.
        let mut tiny = solid(2, 2, Rgba([10, 10, 10, 255]));
        annotate(
            &mut tiny,
            &[Label {
                text: "Baseplate".into(),
                x: 0.5,
                y: 0.5,
            }],
        );
        let mut img = solid(640, 360, Rgba([10, 10, 10, 255]));
        let labels: Vec<Label> = (0..5)
            .map(|i| Label {
                text: format!("Part{i}"),
                x: 0.5,
                y: 0.5,
            })
            .chain([Label {
                text: "Outside".into(),
                x: 1.5,
                y: 0.2,
            }])
            .collect();
        annotate(&mut img, &labels);
        assert_ne!(*img.get_pixel(320, 180), Rgba([10, 10, 10, 255]));
        // Five boxes, one under the other: something is drawn well below the first one.
        let below = (0..640).any(|x| *img.get_pixel(x, 180 + 60) != Rgba([10, 10, 10, 255]));
        assert!(below);
    }

    #[test]
    fn trails_share_a_scale() {
        let a = Trail {
            name: "Player1".into(),
            points: (0..20)
                .map(|i| (i as f32 * 0.5, i as f32 * 5.0, 0.0))
                .collect(),
            events: vec![(9.5, "died".into())],
        };
        let b = Trail {
            name: "Player2".into(),
            points: vec![(0.0, 0.0, 0.0), (1.0, 0.0, 30.0)],
            events: vec![],
        };
        assert_eq!(trail_length(&a), 95.0);
        let img = trails(&[a, b], 300, Some("Paths"));
        assert_eq!(img.width(), 2 * 300 + 3 * 8);
    }
}
