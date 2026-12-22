//! The glass the indicator is made of: what is behind the pill, blurred, bent
//! at the edge as a thick rounded piece of glass bends it, lit from the upper
//! left, and tinted no more than the words on it need to be read.
//!
//! The lens is worked out once for a size (`Glass::new`): every pixel knows
//! where the ray through it comes out and how much light its edge catches.
//! A frame then only blurs the backdrop and looks it up.

use std::sync::LazyLock;

use crate::annotate::{Canvas, Color, Rect};

/// How far in from the edge the glass is rounded, as a share of the pill's
/// half height.
const BEZEL: f64 = 0.72;
/// The flat glass under the rounded part, at 96 dpi: the thicker, the further
/// the edge bends what is behind it.
const THICKNESS: f64 = 26.0;
/// Of glass, against air.
const REFRACTION: f64 = 1.5;
/// How much further blue is bent than green, and red less.
const DISPERSION: f32 = 0.05;
/// Three box blurs of this radius each, at 96 dpi.
const BLUR: f64 = 3.4;
const SATURATION: f32 = 1.35;
/// Where the light comes from, on the screen.
const LIGHT: (f64, f64) = (-0.5, -0.866);

/// The least tint, over dark and over light things.
const NIGHT_TINT: f32 = 0.16;
const DAY_TINT: f32 = 0.28;
const NIGHT: [f32; 3] = [12.0, 13.0, 18.0];
const DAY: [f32; 3] = [255.0, 255.0, 255.0];
const LIGHT_INK: [f32; 3] = [255.0, 255.0, 255.0];
const DARK_INK: [f32; 3] = [14.0, 15.0, 20.0];
/// How opaque the smaller words are; the title is all ink.
pub const SOFT_INK: f64 = 0.88;
/// Between the smaller words and the glass, wherever they fall (WCAG AA).
const CONTRAST: f32 = 4.5;

/// The glass where nothing can be seen through it.
pub const SOLID: Color = Color { r: 34, g: 35, b: 43 };

/// Red, green and blue, 0 to 255.
type Rgb = [f32; 3];

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
}

fn saturated(color: Rgb) -> Rgb {
    let grey = color[0] * 0.299 + color[1] * 0.587 + color[2] * 0.114;
    color.map(|c| (grey + (c - grey) * SATURATION).clamp(0.0, 255.0))
}

fn luminance(color: Rgb) -> f32 {
    static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
        std::array::from_fn(|c| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    });
    let linear = |c: f32| LINEAR[(c + 0.5) as u8 as usize];
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// How well the smaller words stand out from tinted glass over `behind`.
fn legible(behind: Rgb, tint: Rgb, ink: Rgb, share: f32) -> f32 {
    let glass = mix(behind, tint, share);
    contrast(mix(glass, ink, SOFT_INK as f32), glass)
}

/// The least of `tint` that makes the smaller words readable over every one
/// of `colors`. Which is the hardest depends on the tint (a pure blue stays
/// darker under white than a green that was as dark), so it is looked for
/// again after each step.
fn tint_for(colors: &[Rgb], tint: Rgb, ink: Rgb, least: f32) -> f32 {
    let mut share = least;
    loop {
        let (mut hardest, mut least) = (tint, f32::MAX);
        for &color in colors {
            let legible = legible(color, tint, ink, share);
            if legible < least {
                (hardest, least) = (color, legible);
            }
        }
        if share >= 0.9 || least >= CONTRAST {
            return share;
        }
        while share < 0.9 && legible(hardest, tint, ink, share) < CONTRAST {
            share += 0.02;
        }
    }
}

/// How the glass is tinted: dark under light words, or light under dark ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    /// 0 for light words, 1 for dark ones, between while it changes over.
    day: f32,
    night_tint: f32,
    day_tint: f32,
}

impl Tone {
    /// For glass over these colours. `now` keeps the words from changing back
    /// and forth over something in between.
    fn over(colors: &[Rgb], now: Option<Tone>) -> Self {
        let night_tint = tint_for(colors, NIGHT, LIGHT_INK, NIGHT_TINT);
        let day_tint = tint_for(colors, DAY, DARK_INK, DAY_TINT);
        let extra = (night_tint - NIGHT_TINT) - (day_tint - DAY_TINT);
        let was_day = now.is_some_and(|now| now.day > 0.5);
        let day = if was_day { extra > -0.1 } else { extra > 0.1 };
        Self { day: f32::from(u8::from(day)), night_tint, day_tint }
    }

    /// One frame of the way to `goal`.
    fn toward(self, goal: Tone) -> Self {
        let step = |from: f32, to: f32| if (to - from).abs() < 0.02 { to } else { from + (to - from) * 0.4 };
        Self {
            day: step(self.day, goal.day),
            night_tint: step(self.night_tint, goal.night_tint),
            day_tint: step(self.day_tint, goal.day_tint),
        }
    }

    fn tinted(&self, color: Rgb) -> Rgb {
        mix(mix(color, NIGHT, self.night_tint), mix(color, DAY, self.day_tint), self.day)
    }

    /// The colour of what is written on the glass.
    pub fn ink(&self) -> Color {
        let [r, g, b] = mix(LIGHT_INK, DARK_INK, self.day).map(|c| c.round() as u8);
        Color { r, g, b }
    }
}

/// What the lens does at one pixel.
#[derive(Clone, Copy, Default)]
struct Point {
    /// How much of the pixel is glass.
    cover: f32,
    /// How dark the shadow is beside it.
    shadow: f32,
    /// Where the ray through it comes from, in pixels from here.
    bend: (f32, f32),
    /// The light its edge catches, 0 to 1.
    shine: f32,
    /// How close to the edge it is, 1 at it: there the picture is sharper.
    edge: f32,
}

pub struct Glass {
    width: usize,
    height: usize,
    scale: f64,
    /// The pixels wholly inside, to look at what the words will be over.
    inside: (usize, usize, usize, usize),
    points: Vec<Point>,
}

/// How far a ray falling straight on the glass is moved sideways, `depth` in
/// from its edge. The surface is a quarter of a squircle, as Apple rounds.
fn sideways(depth: f64, bezel: f64, thickness: f64) -> f64 {
    let along = (depth / bezel).clamp(0.0, 1.0);
    let rest = 1.0 - along;
    let height = (1.0 - rest.powi(4)).powf(0.25);
    let slope = rest.powi(3) / height.powi(3).max(1e-6);
    let falling = slope.atan();
    let inside = (falling.sin() / REFRACTION).asin();
    (falling - inside).tan() * (height * bezel + thickness)
}

impl Glass {
    /// The lens for a pill in a window of this many pixels.
    pub fn new(width: usize, height: usize, pill: Rect, scale: f64) -> Self {
        let (cx, cy) = pill.center();
        let radius = pill.height() / 2.0;
        let straight = pill.width() / 2.0 - radius;
        // From the pill's middle line outward, and how far past its edge.
        let from_edge = |x: f64, y: f64| {
            let (dx, dy) = (x - cx - (x - cx).clamp(-straight, straight), y - cy);
            let length = dx.hypot(dy);
            let out = if length > 1e-6 { (dx / length, dy / length) } else { (0.0, 0.0) };
            (length - radius, out)
        };
        let (bezel, thickness) = (radius * BEZEL, THICKNESS * scale);
        let mut points = Vec::with_capacity(width * height);
        for row in 0..height {
            for column in 0..width {
                let (x, y) = (column as f64 + 0.5, row as f64 + 0.5);
                let (past, out) = from_edge(x, y);
                let mut point = Point { cover: (0.5 - past).clamp(0.0, 1.0) as f32, ..Default::default() };
                if point.cover < 1.0 {
                    let below = from_edge(x, y - 3.0 * scale).0.max(0.0) / (5.5 * scale);
                    let close = past.max(0.0) / (1.5 * scale);
                    point.shadow = (0.24 * (-below * below).exp() + 0.12 * (-close).exp()) as f32;
                }
                if point.cover > 0.0 {
                    let depth = (-past).max(0.0);
                    let bend = sideways(depth, bezel, thickness).min(radius);
                    point.bend = ((-out.0 * bend) as f32, (-out.1 * bend) as f32);
                    point.edge = (1.0 - depth / bezel).max(0.0) as f32;
                    // Bright where the edge faces the light, and again across
                    // from there, where the light leaves the glass.
                    let facing = out.0 * LIGHT.0 + out.1 * LIGHT.1;
                    let caught = if facing > 0.0 { facing.powi(3) } else { 0.6 * (-facing).powi(3) };
                    let line = (1.0 - (depth - 0.6 * scale).max(0.0) / (0.9 * scale)).clamp(0.0, 1.0);
                    let glow = (-depth / (3.5 * scale)).exp();
                    point.shine = (line * (0.22 + 0.68 * caught) + glow * 0.2 * caught).min(1.0) as f32;
                }
                points.push(point);
            }
        }
        let inside = (
            (pill.left + radius * 0.3).max(0.0) as usize,
            (pill.top + radius * 0.3).max(0.0) as usize,
            ((pill.right - radius * 0.3) as usize).min(width),
            ((pill.bottom - radius * 0.3) as usize).min(height),
        );
        Self { width, height, scale, inside, points }
    }

    /// Draw the glass and its shadow over `backdrop` (BGRA, the window's
    /// size). Returns the tone it has, one step from `tone` toward the one
    /// this backdrop asks for, or that one at once without a `tone` before.
    pub fn render(&self, backdrop: &[u8], tone: Option<Tone>, at_once: bool, out: &mut [u8]) -> Tone {
        let (width, height) = (self.width, self.height);
        let mut sharp: Vec<Rgb> = backdrop
            .chunks_exact(4)
            .map(|pixel| [f32::from(pixel[2]), f32::from(pixel[1]), f32::from(pixel[0])])
            .collect();
        blur(&mut sharp, width, height, (self.scale * 0.8).round().max(1.0) as usize);
        // So soft that half the size loses nothing, at a quarter of the work.
        let (mut soft, across, down) = halved(&sharp, width, height);
        for _ in 0..3 {
            blur(&mut soft, across, down, (self.scale * BLUR / 2.0).round().max(1.0) as usize);
        }
        let soft_at = |x: f32, y: f32| sample(&soft, across, down, (x - 0.5) / 2.0, (y - 0.5) / 2.0);
        let goal = self.tone_over(&soft, across, tone);
        let tone = match tone {
            Some(now) if !at_once => now.toward(goal),
            _ => goal,
        };

        let shine_to = 255.0;
        for (index, (point, pixel)) in self.points.iter().zip(out.chunks_exact_mut(4)).enumerate() {
            let shadow = point.shadow * (1.0 - point.cover);
            if point.cover <= 0.0 {
                pixel.copy_from_slice(&[0, 0, 0, (shadow * 255.0 + 0.5) as u8]);
                continue;
            }
            let (x, y) = ((index % width) as f32, (index / width) as f32);
            let sharpness = point.edge * point.edge * 0.75;
            let look = |bend: f32| {
                let (x, y) = (x + point.bend.0 * bend, y + point.bend.1 * bend);
                let soft = soft_at(x, y);
                if sharpness < 0.02 { soft } else { mix(soft, sample(&sharp, width, height, x, y), sharpness) }
            };
            let color = if point.bend.0.abs() + point.bend.1.abs() < 4.0 {
                // Too little for the colours to part.
                look(1.0)
            } else {
                [look(1.0 - DISPERSION)[0], look(1.0)[1], look(1.0 + DISPERSION)[2]]
            };
            let color = tone.tinted(saturated(color));
            let lit = color.map(|c| c + (shine_to - c) * point.shine);
            // Rounded by the cast: `round` is a call for each.
            let byte = |c: f32| (c * point.cover + 0.5) as u8;
            let alpha = ((point.cover + shadow) * 255.0 + 0.5) as u8;
            pixel.copy_from_slice(&[byte(lit[2]), byte(lit[1]), byte(lit[0]), alpha]);
        }
        tone
    }

    fn tone_over(&self, soft: &[Rgb], across: usize, now: Option<Tone>) -> Tone {
        let (x0, y0, x1, y1) = self.inside;
        let places = (y0 / 2..y1 / 2).step_by(2).flat_map(|y| (x0 / 2..x1 / 2).step_by(2).map(move |x| y * across + x));
        let colors: Vec<Rgb> = places.map(|place| saturated(soft[place])).collect();
        Tone::over(&colors, now)
    }
}

/// A small round piece of the same glass on the pill: a button.
pub fn bead(canvas: &mut Canvas, (x, y): (f64, f64), radius: f64, scale: f64, fill: Color, opacity: f64) {
    canvas.fill_round_rect(Rect::at(x, y).inflate(radius), radius, fill, opacity);
    // Its edge catches the light on the same two sides as the pill's.
    let arc = |from: f64, to: f64| -> Vec<(f64, f64)> {
        (0..=10)
            .map(|step| {
                let angle = (from + (to - from) * f64::from(step) / 10.0).to_radians();
                (x + (radius - 0.5 * scale) * angle.cos(), y + (radius - 0.5 * scale) * angle.sin())
            })
            .collect()
    };
    // One arc in the other, so that the light fades toward their ends.
    for reach in (1..=8).map(|step| f64::from(step) * 10.0) {
        canvas.stroke_path(&arc(240.0 - reach, 240.0 + reach), scale, Color::WHITE, 0.075, 1.0);
        canvas.stroke_path(&arc(60.0 - reach, 60.0 + reach), scale, Color::WHITE, 0.04, 1.0);
    }
}

#[inline]
fn sample(image: &[Rgb], width: usize, height: usize, x: f32, y: f32) -> Rgb {
    let (x, y) = (x.clamp(0.0, (width - 1) as f32), y.clamp(0.0, (height - 1) as f32));
    let (left, top) = (x as usize, y as usize);
    let (right, bottom) = ((left + 1).min(width - 1), (top + 1).min(height - 1));
    let row = |y: usize| mix(image[y * width + left], image[y * width + right], x - left as f32);
    mix(row(top), row(bottom), y - top as f32)
}

/// The picture at half its size, and that size.
fn halved(image: &[Rgb], width: usize, height: usize) -> (Vec<Rgb>, usize, usize) {
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut half = Vec::with_capacity(across * down);
    for y in 0..down {
        let (upper, lower) = (2 * y * width, (2 * y + 1).min(height - 1) * width);
        for x in 0..across {
            let (left, right) = (2 * x, (2 * x + 1).min(width - 1));
            let four = [image[upper + left], image[upper + right], image[lower + left], image[lower + right]];
            half.push(std::array::from_fn(|i| four.iter().map(|pixel| pixel[i]).sum::<f32>() / 4.0));
        }
    }
    (half, across, down)
}

/// One box blur, across and then down; past the edges the last pixel goes on.
fn blur(image: &mut [Rgb], width: usize, height: usize, radius: usize) {
    let share = 1.0 / (2 * radius + 1) as f32;
    let mut line = vec![[0.0; 3]; width];
    for row in image.chunks_exact_mut(width) {
        line.copy_from_slice(row);
        let mut sum: Rgb = line[0].map(|c| c * radius as f32);
        for ahead in 0..=radius {
            add(&mut sum, &line[ahead.min(width - 1)], 1.0);
        }
        for x in 0..width {
            row[x] = sum.map(|c| c * share);
            add(&mut sum, &line[(x + radius + 1).min(width - 1)], 1.0);
            add(&mut sum, &line[x.saturating_sub(radius)], -1.0);
        }
    }
    let source = image.to_vec();
    let row = |y: usize| &source[y * width..(y + 1) * width];
    let mut sums: Vec<Rgb> = row(0).iter().map(|pixel| pixel.map(|c| c * radius as f32)).collect();
    for ahead in 0..=radius {
        sums.iter_mut().zip(row(ahead.min(height - 1))).for_each(|(sum, pixel)| add(sum, pixel, 1.0));
    }
    for y in 0..height {
        let (enters, leaves) = (row((y + radius + 1).min(height - 1)), row(y.saturating_sub(radius)));
        let blurred = &mut image[y * width..(y + 1) * width];
        for (x, sum) in sums.iter_mut().enumerate() {
            blurred[x] = sum.map(|c| c * share);
            add(sum, &enters[x], 1.0);
            add(sum, &leaves[x], -1.0);
        }
    }
}

#[inline]
fn add(sum: &mut Rgb, pixel: &Rgb, times: f32) {
    for (total, c) in sum.iter_mut().zip(pixel) {
        *total += c * times;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 200;
    const HEIGHT: usize = 92;

    fn glass() -> Glass {
        Glass::new(WIDTH, HEIGHT, Rect::new(14.0, 14.0, 186.0, 78.0), 1.0)
    }

    fn backdrop(color: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        (0..WIDTH * HEIGHT)
            .flat_map(|at| {
                let [r, g, b] = color(at % WIDTH, at / WIDTH);
                [b, g, r, 0]
            })
            .collect()
    }

    fn at(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        pixels[(y * WIDTH + x) * 4..][..4].try_into().unwrap()
    }

    #[test]
    fn it_is_solid_to_the_mouse_and_leaves_the_corners_alone() {
        let mut out = vec![9u8; WIDTH * HEIGHT * 4];
        glass().render(&backdrop(|_, _| [90, 90, 90]), None, true, &mut out);
        assert_eq!(at(&out, 100, 46)[3], 255);
        assert_eq!(at(&out, 0, 0), [0, 0, 0, 0]);
        let below = at(&out, 100, 80);
        assert!(below[3] > 20 && below[3] < 120 && below[..3] == [0, 0, 0], "a shadow: {below:?}");
        // Premultiplied: no colour is ever more than the alpha.
        assert!(out.chunks_exact(4).all(|pixel| pixel[..3].iter().all(|&c| c <= pixel[3])));
    }

    #[test]
    fn the_edge_bends_what_is_behind_it_and_the_middle_does_not() {
        let (bezel, thickness) = (23.0, 26.0);
        assert!(sideways(0.0, bezel, thickness) > 25.0);
        assert!(sideways(8.0, bezel, thickness) < sideways(3.0, bezel, thickness));
        assert_eq!(sideways(bezel, bezel, thickness), 0.0);
        // Red behind the lower half only: the upper edge shows none of it,
        // the lower edge shows the green from further in.
        let mut out = vec![0u8; WIDTH * HEIGHT * 4];
        glass().render(&backdrop(|_, y| if y > 68 { [230, 0, 0] } else { [0, 150, 0] }), None, true, &mut out);
        let [_, green, red, _] = at(&out, 100, 75);
        assert!(green > red, "the lower edge shows what is further in: green {green}, red {red}");
    }

    #[test]
    fn words_can_be_read_over_anything() {
        let shades = [0.0, 60.0, 110.0, 150.0, 200.0, 255.0];
        let mut colors: Vec<Rgb> = Vec::new();
        for r in shades {
            for g in shades {
                colors.extend(shades.map(|b| [r, g, b]));
            }
        }
        for &one in &colors {
            for &other in &colors {
                for before in [None, Some(Tone { day: 1.0, night_tint: 0.2, day_tint: 0.3 })] {
                    let tone = Tone::over(&[one, other], before);
                    let ink = tone.ink();
                    let ink = [f32::from(ink.r), f32::from(ink.g), f32::from(ink.b)];
                    for behind in [one, other] {
                        let glass = tone.tinted(behind);
                        let read = contrast(mix(glass, ink, SOFT_INK as f32), glass);
                        assert!(read >= CONTRAST - 0.01, "{read} over {behind:?} with {tone:?}");
                    }
                    let tint = if tone.day > 0.5 { tone.day_tint } else { tone.night_tint };
                    assert!(tint < 0.7, "still glass over {one:?} and {other:?}: {tone:?}");
                }
            }
        }
    }

    #[test]
    fn dark_words_over_a_white_page_and_light_ones_over_a_dark_one() {
        let glass = glass();
        let mut out = vec![0u8; WIDTH * HEIGHT * 4];
        let white = backdrop(|_, _| [250, 250, 250]);
        let night = glass.render(&backdrop(|_, _| [24, 26, 30]), None, true, &mut out);
        assert_eq!(night.ink(), Color::WHITE);
        // It changes over in steps, and settles.
        let first = glass.render(&white, Some(night), false, &mut out);
        assert!(first.day > 0.0 && first.day < 1.0);
        let settled = (0..30).fold(first, |tone, _| glass.render(&white, Some(tone), false, &mut out));
        assert_eq!(settled.day, 1.0);
        assert_eq!(settled, glass.render(&white, Some(settled), false, &mut out));
        assert_eq!(glass.render(&white, Some(night), true, &mut out).day, 1.0, "at once without animations");
    }

    /// How long a frame takes at 150%: `cargo test --release a_frame -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn a_frame_is_quick() {
        let (width, height) = (642, 138);
        let glass = Glass::new(width, height, Rect::new(21.0, 21.0, 621.0, 117.0), 1.5);
        let behind: Vec<u8> = (0..width * height * 4).map(|at| (at * 7 % 251) as u8).collect();
        let mut out = vec![0u8; behind.len()];
        let began = std::time::Instant::now();
        let tone = (0..200).fold(None, |tone, _| Some(glass.render(&behind, tone, false, &mut out)));
        println!("{:?} a frame, {tone:?}", began.elapsed() / 200);
    }

    #[test]
    fn a_blur_keeps_an_even_colour_even() {
        let mut image = vec![[80.0, 120.0, 200.0]; 40 * 12];
        blur(&mut image, 40, 12, 30);
        assert!(image.iter().flatten().zip([80.0, 120.0, 200.0].iter().cycle()).all(|(a, b)| (a - b).abs() < 0.1));
    }
}
