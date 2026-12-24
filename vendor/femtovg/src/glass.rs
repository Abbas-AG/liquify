//! LIQUIFY-PATCH: Liquid Glass.
//!
//! A port of the material of Glass-HQ's liquid-glass (MIT License,
//! <https://github.com/Glass-HQ/liquid-glass>, packages/liquid-glass: the map
//! shader `src/gpu/maps.wgsl`, the filter graph `src/dom/material-graph.ts`
//! and `lens-layers.ts`, the constants of `src/core/materials.ts`, and the
//! rim light of `src/dom/specular.ts`). There, WebGPU renders a displacement
//! and light map per shape and SVG filters apply them to live DOM. Here one
//! fragment shader (`FillGlass` in `main-fs.glsl`) evaluates the same field,
//! displacement, frost, tone, tint, rim light and specular per pixel, reading
//! a copy of what is already drawn beneath the glass.
//!
//! The outline is a continuous corner: a superellipse whose reach along each
//! edge is that of the library's squircle (Figma smoothing 0.8125, reach
//! 1.8125 R) and whose 45° point is the circular corner's, relaxing to a
//! circular cap as the shape becomes a capsule. The tessellated path below
//! and the shader's distance field use the same formula, so the antialiased
//! edge of the fill and the rim the shader lights agree.

use crate::filters::{blur_passes, filter_work};
use crate::paint::GlyphTexture;
use crate::renderer::{Command, CommandType, Params, Renderer};
use crate::{Canvas, Color, ErrorKind, FillRule, ImageFilter, ImageFlags, ImageId, Path, Transform2D};

/// How far a continuous corner reaches along each edge, in radii.
pub const CORNER_REACH: f32 = 1.8125;
/// The superellipse exponent of a fully smoothed corner: the one whose 45°
/// point is the circular corner's, `a (1 - 2^(-1/n)) = R (1 - 1/√2)` with
/// `a = 1.8125 R`.
pub const CORNER_EXPONENT: f32 = 3.9330;

/// Which material the glass is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlassMaterial {
    /// Clear glass: the sharp backdrop, refracted and toned.
    Clear,
    /// Regular glass: a frosted backdrop (two blurs blended), refracted and
    /// toned.
    Regular,
    /// A progressive blur, strongest at the top edge and clear at the bottom.
    ProgressiveTop,
    /// A progressive blur, strongest at the bottom edge and clear at the top.
    ProgressiveBottom,
    /// LIQUIFY-PATCH: rim glass. Clear glass's rim light, side shade, glow
    /// and specular over a faint veil (or its tint), drawn over what is there
    /// without reading it: no screen copy and no offscreen pass. On a tiled
    /// mobile GPU every screen copy makes it write out and reload the whole
    /// frame drawn so far; glass over glass (a lens on a bar) cost one each,
    /// for a refraction of frost that barely shows.
    Rim,
    /// LIQUIFY-PATCH: filters over what is drawn, for themes (the glass's shape, no optics).
    /// Electronic paper: greys only, sixteen of them, the ones between dithered.
    Paper,
    /// A one-colour picture tube: the tint's ramp, scanlines, a little bleed.
    Tube,
    /// Greys, and red where it is red.
    RedOnly,
}

impl GlassMaterial {
    fn code(self) -> f32 {
        match self {
            Self::Clear => 1.0,
            Self::Regular => 2.0,
            Self::ProgressiveTop => 3.0,
            Self::ProgressiveBottom => 4.0,
            Self::Rim => 5.0,
            Self::Paper => 6.0,
            Self::Tube => 7.0,
            Self::RedOnly => 8.0,
        }
    }

    fn progressive(self) -> bool {
        matches!(self, Self::ProgressiveTop | Self::ProgressiveBottom)
    }
}

/// One glass surface: see [`Canvas::glass_rect`].
#[derive(Clone, Copy, Debug)]
pub struct Glass {
    /// Clear, Regular, or a progressive blur.
    pub material: GlassMaterial,
    /// Dark appearance.
    pub dark: bool,
    /// The glass's `[x, y, width, height]` in path units: the current
    /// transform maps it to the screen.
    pub rect: [f32; 4],
    /// Continuous corner radius, in path units.
    pub radius: f32,
    /// Displacement at the rim, in path units.
    pub refraction: f32,
    /// Colored glass, or `None` for neutral glass.
    pub tint: Option<Color>,
    /// Brightness of the two rim highlights, 0 to 1.
    pub specular: f32,
    /// The axis of the highlights, in radians on screen with y down.
    pub light_angle: f32,
    /// Path units per CSS pixel of the material (the window's scale factor):
    /// the bevel depth, rim widths and frost radii are CSS lengths.
    pub scale: f32,
    /// A progressive blur's strongest standard deviation, in path units.
    pub blur: f32,
    /// Light inside interactive glass, 0 to 1: Glass-HQ's press and hover
    /// glow (white 30 %, 16 % in dark appearance, fading out radially).
    pub glow: f32,
    /// Where the glow is centered, in path units from the rect's origin.
    pub glow_at: [f32; 2],
    /// LIQUIFY-PATCH (0.4): up to two more shapes drawn as one body with this one, each
    /// `[x, y, width, height, radius]` in path units from the rect's origin (a width or
    /// height of zero is no shape). Within `blend` of each other they flow together
    /// (a smooth union: a neck grows between them, then thins and parts as they move
    /// apart), as SwiftUI's GlassEffectContainer merges glass closer than its spacing.
    pub union: [[f32; 5]; 2],
    /// How near two shapes must come to start merging, in path units.
    pub blend: f32,
}

impl Glass {
    /// The extra shapes that are there.
    fn joined(&self) -> impl Iterator<Item = &[f32; 5]> {
        self.union.iter().filter(|s| s[2] > 0.0 && s[3] > 0.0)
    }
}

/// The corner box `a` (how far the curve reaches along each edge) and the
/// superellipse exponent of a `width` x `height` glass with corner radius
/// `radius`. Mirrored by `glassCorner` in `main-fs.glsl`.
pub fn glass_corner(width: f32, height: f32, radius: f32) -> (f32, f32) {
    let half = 0.5 * width.min(height);
    let r = radius.clamp(0.0, half.max(0.0));
    if r <= 1e-3 {
        return (0.0, 2.0);
    }
    let a = (CORNER_REACH * r).min(half);
    // A corner squeezed toward a capsule gives up its smoothing, as the
    // library's squircle does, and ends as a circular cap.
    let t = ((a / r - 1.0) / (CORNER_REACH - 1.0)).clamp(0.0, 1.0);
    (a, 2.0 + (CORNER_EXPONENT - 2.0) * t)
}

/// The outline of a glass of `width` x `height` at (`x`, `y`) with
/// continuous corners of `radius`, as a polygon of `steps` points per
/// corner.
pub fn glass_outline(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Path {
    let mut path = Path::new();
    if width <= 0.0 || height <= 0.0 {
        return path;
    }
    let (a, n) = glass_corner(width, height, radius);
    if a <= 1e-3 {
        path.rect(x, y, width, height);
        return path;
    }
    const STEPS: usize = 24;
    let e = 2.0 / n;
    // Corner centers (the superellipse's), clockwise from top right, with
    // the quadrant each corner's curve occupies.
    let corners = [
        (x + width - a, y + a, 1.0, -1.0),
        (x + width - a, y + height - a, 1.0, 1.0),
        (x + a, y + height - a, -1.0, 1.0),
        (x + a, y + a, -1.0, -1.0),
    ];
    let mut first = true;
    for (index, (cx, cy, sx, sy)) in corners.into_iter().enumerate() {
        for step in 0..=STEPS {
            // Clockwise on screen: top right runs from the top edge down to
            // the right edge, and so on round. θ = 0 lies on the horizontal
            // axis of the corner; the top-right and bottom-left corners
            // start on the vertical one, so they swap the axes.
            let theta = step as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            let (s, c) = theta.sin_cos();
            // |cos|^(2/n), |sin|^(2/n): the superellipse of exponent n.
            let (px, py) = (c.abs().powf(e) * a, s.abs().powf(e) * a);
            let (px, py) = if index % 2 == 0 { (py, px) } else { (px, py) };
            let point = (cx + sx * px, cy + sy * py);
            if first {
                path.move_to(point.0, point.1);
                first = false;
            } else {
                path.line_to(point.0, point.1);
            }
        }
    }
    path.close();
    path
}

/// Rounds a scratch size up so a surface that resizes a little each frame
/// keeps taking the same pooled image (and its framebuffer).
fn quantize(size: u32) -> u32 {
    size.div_ceil(64).max(1) * 64
}

impl<T: Renderer> Canvas<T> {
    /// Draws Liquid Glass over what is already drawn: `glass` refracts,
    /// frosts and lights the pixels beneath it, inside its continuous-corner
    /// outline (or its rect, for a progressive blur).
    ///
    /// The glass is laid out axis-aligned: the current transform's scale and
    /// translation apply, a rotation does not. Global alpha fades it and the
    /// scissor and clip path clip it, as they do a fill. Requirements and
    /// errors are those of [`blur_path`](Self::blur_path).
    pub fn glass_rect(&mut self, glass: &Glass) -> Result<(), ErrorKind> {
        if self.layers.iter().any(|layer| layer.image.is_some()) {
            return Err(ErrorKind::UnsupportedOperation);
        }
        let alpha = self.state().alpha;
        if alpha <= 0.0 || self.commands_suppressed() {
            return Ok(());
        }
        let [rx, ry, rw, rh] = glass.rect;
        if rw <= 0.0 || rh <= 0.0 {
            return Ok(());
        }
        let transform = self.state().transform;
        let Transform2D([a, b, c, d, ..]) = transform;
        let (sx, sy) = ((a * a + b * b).sqrt(), (c * c + d * d).sqrt());
        if !(sx > 0.0 && sy > 0.0) {
            return Ok(());
        }
        let k = (sx * sy).sqrt();
        let (ox, oy) = transform.transform_point(rx, ry);
        let shape = [ox.min(ox + rw * a), oy.min(oy + rh * d), rw * sx, rh * sy];
        let radius = glass.radius * k;
        let refraction = (glass.refraction * k).max(0.0);
        let css = (glass.scale * k).max(1e-3);

        // Several shapes as one body: the fill covers all of them (and the bulge of the
        // neck between them); the shader's distance field gives the outline and coverage.
        let joined = !glass.material.progressive() && glass.joined().next().is_some();
        let blend = glass.blend.max(0.0);

        // The outline in path units, mapped like any fill.
        let path = if glass.material.progressive() {
            let mut path = Path::new();
            path.rect(rx, ry, rw, rh);
            path
        } else if joined {
            let (mut x0, mut y0, mut x1, mut y1) = (rx, ry, rx + rw, ry + rh);
            for &[x, y, w, h, _] in glass.joined() {
                (x0, y0) = (x0.min(rx + x), y0.min(ry + y));
                (x1, y1) = (x1.max(rx + x + w), y1.max(ry + y + h));
            }
            // A smooth union bulges at most a quarter of the blend past its shapes.
            let pad = 0.25 * blend + 2.0 / k;
            let mut path = Path::new();
            path.rect(x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad);
            path
        } else {
            glass_outline(rx, ry, rw, rh, glass.radius)
        };
        self.reconcile_current_clip_plane();
        let mut shared = None;
        let (clip, path_cache, fringe_width) =
            self.fill_outline(&path, &transform, true, FillRule::NonZero, &mut shared);
        let Some([x, y, width, height]) = self.fill_region(path_cache.expanded_bounds(), &clip) else {
            return Ok(());
        };

        // Standard deviations of the two blurs the material reads, in
        // device pixels: Regular's frost and its wider fill (light 23,
        // dark 21.8 CSS px); a progressive blur's middle and full levels.
        // Passes, fewest first. Every offscreen pass switches the render
        // target, which on NVIDIA costs about as much as its pixels do, so:
        // - Clear glass on the screen reads a copy of the screen in its one
        //   draw: no offscreen pass at all.
        // - Regular glass blurs a half-resolution copy once (the frost, 7.33
        //   CSS px); its wider fill blur (21.8 to 23 CSS px) is a ring of taps
        //   over that frost in the shader, not a second blur pyramid.
        // - A progressive blur reads the screen copy where it is clear and
        //   one blurred level (half its strongest sigma), widened by the
        //   same ring toward its strongest edge.
        let on_screen = self.current_render_target == crate::RenderTarget::Screen;
        let rim = glass.material == GlassMaterial::Rim;
        let blur_sigma = match glass.material {
            GlassMaterial::Regular => 7.33 * css,
            GlassMaterial::ProgressiveTop | GlassMaterial::ProgressiveBottom => 0.5 * (glass.blur * k).clamp(0.0, 64.0 * css),
            _ => 0.0,
        };
        // The ring reaches about twice the blur beyond it.
        let ring = match glass.material {
            GlassMaterial::Regular => (if glass.dark { 21.8 } else { 23.0 }) * css,
            _ => 2.0 * blur_sigma,
        };
        // What the shader samples: the drawn region, the refraction's reach
        // inward (a clipped surface samples past its visible part), the
        // blur's and the ring's reach. The scratch is larger still once
        // quantized; the copy clamps at the target's edges, so a blur near
        // them sees the edge repeated rather than transparency.
        let reach = (3.0 * blur_sigma + ring).max(refraction).ceil() as i64 + 2;
        let fx = i64::from(x) - reach;
        let fy = i64::from(y) - reach;
        let iw = quantize(width + 2 * reach as u32);
        let ih = quantize(height + 2 * reach as u32);
        let (target_width, target_height) = self.render_target_size();
        let (target_width, target_height) = (target_width as i64, target_height as i64);
        let left = fx.clamp(0, target_width);
        let top = fy.clamp(0, target_height);
        let right = (fx + i64::from(iw)).clamp(0, target_width);
        let bottom = (fy + i64::from(ih)).clamp(0, target_height);
        if right <= left || bottom <= top {
            return Ok(());
        }
        let src = [left as u32, top as u32, (right - left) as u32, (bottom - top) as u32];

        // Scratches are read upright under the FLIP_Y convention; a reduced
        // resolution one spans the same footprint as a full one would, so
        // the shader samples every image with one normalized coordinate.
        //
        // LIQUIFY-PATCH (phones): the blur runs on a copy reduced by `down`,
        // normally a half. When the blur at a half would exceed the shader's
        // bound (a dense screen: 7.33 CSS px at 3 device px each), the chain
        // would halve it again, blur, and scale it back up: three more
        // passes, and every pass switches the render target, which a tiled
        // mobile GPU pays for in memory traffic (heat). Copying straight at
        // the scale the blur runs at reads the same quarter (or eighth) of
        // the pixels with no halving or upscaling pass; the copy averages
        // the columns it skips (a short blur along x, the rows being left to
        // the wide vertical blur that follows).
        let flags = ImageFlags::PREMULTIPLIED | ImageFlags::FLIP_Y;
        let (down, prefilter) = blur_scale(blur_sigma);
        let (hw, hh) = (iw / down, ih / down);
        let mut taken = Vec::with_capacity(3);
        let copy = |canvas: &mut Self, w: u32, h: u32, scale: f32, sigma: f32, taken: &mut Vec<ImageId>| -> Result<ImageId, ErrorKind> {
            let work = filter_work(&blur_passes(0.0, 0.0), w as usize, h as usize);
            if !canvas.reserve_filter_work(work) {
                return Err(ErrorKind::FilterWorkBudgetExceeded);
            }
            let image = canvas.acquire_transient_image(w as usize, h as usize, flags)?;
            taken.push(image);
            // At half scale each pixel lands where four of the target's
            // meet: one linear tap is their average.
            let mut cmd = Command::new(CommandType::StartBlur {
                target_image: image,
                src,
                sigma,
                sample_transform: Transform2D([scale, 0.0, 0.0, scale, fx as f32, fy as f32]),
            });
            cmd.triangles_verts = Some(canvas.push_device_quad([0, 0, w, h]));
            canvas.append_cmd(cmd);
            Ok(image)
        };
        let result = (|| -> Result<(Option<ImageId>, Option<ImageId>), ErrorKind> {
            // The image slot: the frost (Regular), else a sharp copy unless
            // the screen itself is read.
            let sharp = match glass.material {
                GlassMaterial::Regular | GlassMaterial::Rim => None,
                _ if on_screen => None,
                _ => Some(copy(self, iw, ih, 1.0, 0.0, &mut taken)?),
            };
            if blur_sigma <= 0.0 {
                return Ok((sharp, None));
            }
            let small = copy(self, hw, hh, down as f32, prefilter, &mut taken)?;
            let blurred = self.acquire_transient_image(hw as usize, hh as usize, flags)?;
            taken.push(blurred);
            self.filter_image_chain(blurred, &[ImageFilter::gaussian_blur(blur_sigma / down as f32)], small)?;
            Ok(match glass.material {
                GlassMaterial::Regular => (Some(blurred), None),
                _ => (sharp, Some(blurred)),
            })
        })();
        let (first, second) = match result {
            Ok(images) => images,
            Err(err) => {
                for id in taken {
                    self.release_transient_image(id);
                }
                return Err(err);
            }
        };
        // Clear glass and a progressive blur's sharp end read the screen.
        let screen_src = (first.is_none() && glass.material != GlassMaterial::Regular && !rim).then_some(src);

        // Fragments sample the scratches where they lie on screen, read the
        // FLIP_Y way up.
        let sample_transform = Transform2D([1.0, 0.0, 0.0, -1.0, -(fx as f32), ih as f32 + fy as f32]);
        let tint = glass.tint.filter(|tint| tint.a > 0.0);
        let mut fill_params = Params::blur_fill([iw as f32, ih as f32], 0.0, &sample_transform, alpha, &clip, self.fringe_width);
        fill_params.shader_type = crate::renderer::ShaderType::FillGlass;
        if screen_src.is_some() {
            fill_params.tex_type = crate::renderer::GLASS_SCREEN_SOURCE;
        }
        let tint_rgb = tint.map_or([1.0; 3], |tint| [tint.r, tint.g, tint.b]);
        fill_params.inner_col = [tint_rgb[0], tint_rgb[1], tint_rgb[2], alpha];
        fill_params.outer_col = shape;
        fill_params.radius = radius;
        fill_params.feather = refraction;
        fill_params.image_blur_filter_direction = [glass.specular.clamp(0.0, 1.0), glass.light_angle];
        fill_params.image_blur_filter_sigma = css;
        fill_params.image_blur_filter_coeff = [
            glass.material.code(),
            if glass.dark { 1.0 } else { 0.0 },
            if tint.is_some() { 1.0 } else { 0.0 },
        ];
        // The ring's radius, in device pixels, rides in the stroke threshold's
        // place: a fill reads no threshold below -0.5.
        fill_params.stroke_thr = -1.0 - ring;
        // The glow rides in the paint matrix's spare w components and the
        // conic angle, which the glass shader doesn't otherwise read.
        if glass.glow > 0.0 {
            let (gx, gy) = transform.transform_point(rx + glass.glow_at[0], ry + glass.glow_at[1]);
            fill_params.paint_mat[3] = gx;
            fill_params.paint_mat[7] = gy;
            fill_params.paint_mat[11] = glass.glow.clamp(0.0, 1.0);
            // Glass-HQ: 0.9 of the longer side, 36 to 180 CSS px.
            fill_params.conic_start_angle = (0.9 * shape[2].max(shape[3])).clamp(36.0 * css, 180.0 * css);
        }
        if joined {
            // The shapes on screen, as the first one is (`shape`), and the blend in device
            // pixels; the last slot says the field is a union (and, for the erase, that
            // only its coverage is drawn: see Command::finish_blur_draws).
            let mut shapes = glass.joined().map(|&[x, y, w, h, r]| {
                let (px, py) = transform.transform_point(rx + x, ry + y);
                ([px.min(px + w * a), py.min(py + h * d), w * sx, h * sy], r * k)
            });
            let (first, second) = (shapes.next(), shapes.next());
            let [mut x0, mut y0] = [shape[0], shape[1]];
            let [mut x1, mut y1] = [shape[0] + shape[2], shape[1] + shape[3]];
            for (i, shape) in [first, second].into_iter().enumerate() {
                if let Some((rect, radius)) = shape {
                    fill_params.glass_union[i * 4..i * 4 + 4].copy_from_slice(&rect);
                    fill_params.glass_union[8 + i] = radius;
                    (x0, y0) = (x0.min(rect[0]), y0.min(rect[1]));
                    (x1, y1) = (x1.max(rect[0] + rect[2]), y1.max(rect[1] + rect[3]));
                }
            }
            fill_params.glass_union[12..16].copy_from_slice(&[x0, y0, x1 - x0, y1 - y0]);
            fill_params.glass_union[10] = (blend * k).max(1e-3);
            fill_params.glass_union[11] = crate::renderer::GLASS_UNION_DRAW;
        }
        let stencil_params = (!path_cache.is_convex()).then(|| Params::stencil().with_hard_clip_mask(&clip));
        let mut cmd = Command::new(CommandType::FinishBlur {
            stencil_params,
            fill_params,
            // Glass replaces what it covers by its coverage, translucent
            // backdrop or not: erase first, then add. Rim glass is drawn over.
            erase: !rim,
            over: rim,
            screen_src,
        });
        cmd.image = first;
        cmd.glyph_texture = second.map_or(GlyphTexture::None, GlyphTexture::ColorTexture);
        cmd.fill_rule = FillRule::NonZero;
        self.push_fill(&mut cmd, &path_cache, fringe_width);
        self.append_cmd(cmd);

        for id in taken {
            self.release_transient_image(id);
        }
        Ok(())
    }
}


/// LIQUIFY-PATCH: how far a glass blur's copy is reduced, and the blur along x (source
/// pixels) the copy averages the skipped columns with. A half normally; on a dense screen,
/// where the blur at a half would exceed the shader's per-pass bound and the chain would
/// halve it again (and scale it back up), the copy is made at the scale the blur runs at,
/// up to an eighth.
fn blur_scale(blur_sigma: f32) -> (u32, f32) {
    let mut down = 2u32;
    while blur_sigma / down as f32 > crate::renderer::MAX_BLUR_SIGMA && down < 8 {
        down *= 2;
    }
    (down, if down > 2 { 0.4 * down as f32 } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{GLASS_UNION_DRAW, GLASS_UNION_ERASE, ShaderType};

    fn glass(rect: [f32; 4]) -> Glass {
        Glass {
            material: GlassMaterial::Regular,
            dark: true,
            rect,
            radius: 20.0,
            refraction: 12.0,
            tint: None,
            specular: 1.0,
            light_angle: 0.0,
            scale: 1.0,
            blur: 0.0,
            glow: 0.0,
            glow_at: [0.0; 2],
            union: [[0.0; 5]; 2],
            blend: 0.0,
        }
    }

    /// Shapes joined into one glass are one draw over all of them, whose erase takes the
    /// glass shader's coverage (a plain fill would erase the whole box around them).
    #[test]
    fn joined_glass_is_one_draw_over_all_its_shapes() {
        let commands = crate::filters::blur_commands(
            |canvas| canvas.scale(2.0, 2.0),
            |canvas| {
                let mut g = glass([10.0, 10.0, 40.0, 40.0]);
                g.union[0] = [44.0, 0.0, 40.0, 40.0, 20.0];
                g.union[1] = [0.0, 0.0, 0.0, 40.0, 20.0]; // no width: no shape
                g.blend = 12.0;
                canvas.glass_rect(&g).unwrap();
            },
        );
        let fill = commands.fill.unwrap();
        let u = fill.params.glass_union;
        assert_eq!(&u[0..4], &[108.0, 20.0, 80.0, 80.0], "the second shape on screen");
        assert_eq!(&u[4..8], &[0.0; 4], "an empty slot stays empty");
        assert_eq!((u[8], u[10], u[11]), (40.0, 24.0, GLASS_UNION_DRAW));
        assert_eq!(&u[12..16], &[20.0, 20.0, 168.0, 80.0], "the whole body's box");
        assert!(!fill.stencil, "its fill is a box");
        let [(_, erase), (_, draw)] = fill.draws[..] else { panic!("a glass takes an erase") };
        assert_eq!(erase.shader_type, ShaderType::FillGlass);
        assert_eq!(erase.glass_union[11], GLASS_UNION_ERASE);
        assert_eq!(draw.glass_union[11], GLASS_UNION_DRAW);
        // The read reaches past the second shape's right edge (188 device px).
        let [x, _, w, _] = commands.src.unwrap();
        assert!(x + w >= 188, "{x} + {w}");

        // One shape alone erases with a plain fill, as before.
        let fill = crate::filters::blur_commands(|_| {}, |canvas| canvas.glass_rect(&glass([10.0, 10.0, 40.0, 40.0])).unwrap()).fill.unwrap();
        assert_eq!(fill.params.glass_union, [0.0; 16]);
        assert_eq!(fill.draws[0].1.shader_type, ShaderType::FillColor);
    }

    #[test]
    fn a_dense_screen_blurs_glass_at_the_scale_the_blur_runs_at() {
        // Regular's frost (7.33 CSS px): a half at 1x and 2x, as before.
        assert_eq!(blur_scale(7.33), (2, 0.0));
        assert_eq!(blur_scale(7.33 * 2.0), (2, 0.0));
        // A phone at 2.975 device px per CSS px: a quarter, the columns averaged.
        assert_eq!(blur_scale(7.33 * 2.975), (4, 1.6));
        assert!(7.33 * 2.975 / 4.0 <= crate::renderer::MAX_BLUR_SIGMA);
        // A wide progressive blur: an eighth, and no further.
        assert_eq!(blur_scale(47.6), (8, 3.2));
        assert_eq!(blur_scale(500.0).0, 8);
        // Clear glass blurs nothing.
        assert_eq!(blur_scale(0.0), (2, 0.0));
    }

    #[test]
    fn corner_keeps_the_circular_45_degree_point() {
        let (a, n) = glass_corner(400.0, 300.0, 20.0);
        assert!((a - 36.25).abs() < 1e-4);
        let offset = a * (1.0 - 2f32.powf(-1.0 / n));
        let circular = 20.0 * (1.0 - std::f32::consts::FRAC_1_SQRT_2);
        assert!((offset - circular).abs() < 0.01, "{offset} vs {circular}");
    }

    #[test]
    fn capsule_corner_is_circular() {
        let (a, n) = glass_corner(200.0, 40.0, 20.0);
        assert_eq!(a, 20.0);
        assert_eq!(n, 2.0);
        // Between: smoothing relaxes continuously.
        let (_, n_mid) = glass_corner(200.0, 60.0, 20.0);
        assert!(n_mid > 2.0 && n_mid < CORNER_EXPONENT);
    }

    #[test]
    fn outline_stays_inside_the_rect_and_touches_each_edge() {
        let path = glass_outline(10.0, 20.0, 300.0, 120.0, 28.0);
        let mut points = vec![];
        for verb in path.verbs() {
            match verb {
                crate::Verb::MoveTo(x, y) | crate::Verb::LineTo(x, y) => points.push((x, y)),
                _ => {}
            }
        }
        assert_eq!(points.len(), 4 * 25);
        for &(x, y) in &points {
            assert!((10.0 - 1e-3..=310.0 + 1e-3).contains(&x) && (20.0 - 1e-3..=140.0 + 1e-3).contains(&y));
        }
        // A simple clockwise polygon: its area is the rect's less the four
        // corners' cut-offs, and every turn goes the same way.
        let area: f32 = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum::<f32>()
            / 2.0;
        assert!(area > 0.95 * 300.0 * 120.0 && area < 300.0 * 120.0, "area {area}");
        let touches = |f: &dyn Fn(f32, f32) -> bool| points.iter().any(|&(x, y)| f(x, y));
        assert!(touches(&|_, y| (y - 20.0).abs() < 1e-3));
        assert!(touches(&|_, y| (y - 140.0).abs() < 1e-3));
        assert!(touches(&|x, _| (x - 10.0).abs() < 1e-3));
        assert!(touches(&|x, _| (x - 310.0).abs() < 1e-3));
    }

    #[test]
    fn scratch_sizes_are_quantized() {
        assert_eq!(quantize(1), 64);
        assert_eq!(quantize(64), 64);
        assert_eq!(quantize(65), 128);
    }
}
