// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
This module contains the renderer-independent geometry of a box shadow.
*/

use crate::items::ItemRc;
use crate::{
    Color, Coord,
    lengths::{
        LogicalLength, LogicalRect, LogicalVector, PhysicalBorderRadius, PhysicalPx, RectLengths,
        ScaleFactor,
    },
};

/// Struct to store options affecting the rendering of a box shadow
#[derive(Clone, PartialEq, Debug, Default)]
pub struct BoxShadowOptions {
    /// The source paint and geometry for non-inset shadows.
    pub source: Option<(crate::Brush, crate::item_rendering::BorderRectLayout)>,
    /// Scale used to resolve absolute gradient coordinates.
    pub scale_factor: ScaleFactor,
    /// The width of the element in physical pixels.
    pub width: euclid::Length<f32, PhysicalPx>,
    /// The height of the element in physical pixels.
    pub height: euclid::Length<f32, PhysicalPx>,
    /// The color for the box shadow.
    pub color: Color,
    /// The blur to apply to the box shadow in pixels.
    pub blur: euclid::Length<f32, PhysicalPx>,
    /// The radii of the box shadow.
    pub radius: PhysicalBorderRadius,
    /// The spread radius in physical pixels. Positive grows the shadow shape, negative shrinks it.
    pub spread: euclid::Length<f32, PhysicalPx>,
    /// Whether the shadow is rendered inside the element's geometry.
    pub inset: bool,
    /// Horizontal offset in physical pixels.
    /// Only set for inset shadows: renderers apply a drop shadow's offset when drawing it.
    pub offset_x_inset: f32,
    /// Vertical offset in physical pixels. Only used by inset shadows.
    pub offset_y_inset: f32,
}

impl BoxShadowOptions {
    /// Returns the painted outer radii when the source background is opaque.
    pub fn opaque_source_radius(&self) -> Option<PhysicalBorderRadius> {
        let (background, layout) = self.source.as_ref()?;
        background.is_opaque().then_some(layout.outer_radius)
    }

    /// The size of the shadow shape: the element's size grown by the spread on each
    /// side. A negative spread shrinks it, down to nothing.
    pub fn shape_size(&self) -> euclid::Size2D<f32, PhysicalPx> {
        euclid::size2(
            (self.width.get() + 2. * self.spread.get()).max(0.),
            (self.height.get() + 2. * self.spread.get()).max(0.),
        )
    }

    /// The size of the texture a drop shadow is rendered into: the shape padded by the
    /// blur on each side.
    pub fn drop_texture_size(&self) -> euclid::Size2D<f32, PhysicalPx> {
        self.shape_size() + euclid::size2(2. * self.blur.get(), 2. * self.blur.get())
    }

    /// Where the shape sits within the drop shadow texture, i.e. the blur padding.
    pub fn shape_origin(&self) -> euclid::Point2D<f32, PhysicalPx> {
        euclid::point2(self.blur.get(), self.blur.get())
    }

    /// The corner radii of the shadow shape: the radii grown by the spread.
    pub fn outer_radius(&self) -> PhysicalBorderRadius {
        self.radius.spread(self.spread.get())
    }

    /// The corner radii of the hole an inset shadow leaves: the radii shrunk by the spread.
    pub fn inner_radius(&self) -> PhysicalBorderRadius {
        self.radius.spread(-self.spread.get())
    }

    /// The Gaussian sigma corresponding to the CSS blur radius.
    pub fn blur_sigma(&self) -> f32 {
        self.blur.get() / 2.
    }

    /// LIQUIFY-PATCH: the blurred drop shadow of a uniformly painted shape
    /// changes only within its corners' reach of each end; between them every
    /// column (row) is the same. Shrinks such a shadow along each axis to
    /// that reach on both sides plus a few identical texels in the middle,
    /// so a renderer can stretch the middle (`nine_slice_texture_split`) and
    /// every size of the shape shares one small texture: resizing a window
    /// then renders no new shadow, and a wide bar's shadow is a few kilobytes.
    /// The two sides are kept equally long so the middle is the texture's
    /// center. Returns whether anything was shrunk.
    pub fn reduce_for_nine_slice(&mut self) -> bool {
        if self.inset {
            return false;
        }
        let uniform = |b: &crate::Brush| matches!(b, crate::Brush::SolidColor(_));
        match self.source.as_ref() {
            Some((background, layout)) if uniform(background) && uniform(&layout.border_color) => {}
            _ => return false,
        }
        // The radii as drawn: one factor for all of them when two on a side
        // overflow it (femtovg's rounded_rect_varying, CSS's rule).
        let r = self.radius.spread(self.spread.get());
        let shape = self.shape_size();
        let blur = self.blur.get();
        let Some((_, layout)) = self.source.as_mut() else { return false };
        let (w, h) = (f64::from(shape.width), f64::from(shape.height));
        let (tl, tr, br, bl) =
            (f64::from(r.top_left), f64::from(r.top_right), f64::from(r.bottom_right), f64::from(r.bottom_left));
        let scale = [(w, tl + tr), (w, bl + br), (h, tl + bl), (h, tr + br)]
            .into_iter()
            .filter(|&(_, sum)| sum > 0.0)
            .map(|(side, sum)| side / sum)
            .fold(1.0f64, f64::min);
        let eff = |r: f64| (r * scale) as f32;
        // How far from each end a column still differs: the corner, the
        // border, femtovg's Gaussian reach (3 sigma = 1.5 blur) and a texel of
        // linear filtering.
        let reach = (1.5 * blur).ceil() + layout.border_width.get().ceil() + 2.;
        let side_x = eff(tl).max(eff(tr)).max(eff(br)).max(eff(bl)).ceil() + reach;
        // Six identical texels in the middle: the center one and its
        // neighbours, whatever the fractional blur padding. The reduced
        // length is the same for every size (a fractional one included), so
        // all sizes share one cache entry; a sharp edge may land up to a
        // pixel from where the full texture had it.
        let keep_x = 2. * side_x + 6.;
        let keep_y = keep_x;
        let spread = self.spread.get();
        let mut shrunk = false;
        // Each rectangle keeps its offset from the element's size, and the
        // new lengths are computed the same way for every size, so equal
        // reductions compare equal.
        if shape.width - keep_x >= 2. {
            let (old, new) = (layout.brush_size.width, keep_x - 2. * spread);
            layout.background_rect.size.width = new + (layout.background_rect.size.width - old);
            layout.border_rect.size.width = new + (layout.border_rect.size.width - old);
            layout.brush_size.width = new;
            self.width = euclid::Length::new(new);
            shrunk = true;
        }
        if shape.height - keep_y >= 2. {
            let (old, new) = (layout.brush_size.height, keep_y - 2. * spread);
            layout.background_rect.size.height = new + (layout.background_rect.size.height - old);
            layout.border_rect.size.height = new + (layout.border_rect.size.height - old);
            layout.brush_size.height = new;
            self.height = euclid::Length::new(new);
            shrunk = true;
        }
        shrunk
    }


    /// Extracts the rendering specific properties from the BoxShadow item and scales the logical
    /// coordinates to physical pixels used in the BoxShadowOptions. Returns None if for example the
    /// alpha on the box shadow would imply that no shadow is to be rendered.
    pub fn new(
        item_rc: &ItemRc,
        box_shadow: core::pin::Pin<&crate::items::BoxShadow>,
        scale_factor: ScaleFactor,
    ) -> Option<Self> {
        let color = box_shadow.color();
        if color.alpha() == 0 {
            return None;
        }
        let geometry = item_rc.geometry();
        let width = geometry.width_length().cast() * scale_factor;
        let height = geometry.height_length().cast() * scale_factor;
        if width.get() < 1. || height.get() < 1. {
            return None;
        }
        let inset = box_shadow.inset();
        let (offset_x_inset, offset_y_inset) = if inset {
            (
                (box_shadow.offset_x().cast() * scale_factor).get(),
                (box_shadow.offset_y().cast() * scale_factor).get(),
            )
        } else {
            (0., 0.)
        };
        let source = if inset {
            None
        } else {
            let mut layout = crate::item_rendering::BorderRectLayout::new(
                box_shadow,
                geometry.size,
                scale_factor,
            )?;
            let spread = (box_shadow.spread().cast() * scale_factor).get();
            if spread != 0. {
                // Fill under the border before spreading it. An opaque border normally
                // lets us inset the fill, but shrinking both independently opens a gap.
                layout.background_rect =
                    euclid::Rect::from_size(layout.brush_size).inflate(spread, spread);
                layout.background_radius = layout.outer_radius.spread(spread);
            }
            if layout.border_width.get() > 0. {
                layout.border_width =
                    euclid::Length::new((layout.border_width.get() + 2. * spread).max(0.));
            }
            Some((box_shadow.background(), layout))
        };
        Some(Self {
            source,
            scale_factor,
            width,
            height,
            color,
            blur: box_shadow.blur().cast() * scale_factor, // This effectively becomes the blur radius, so scale to physical pixels
            radius: box_shadow.logical_border_radius().cast() * scale_factor,
            spread: box_shadow.spread().cast() * scale_factor,
            inset,
            offset_x_inset,
            offset_y_inset,
        })
    }
}

/// LIQUIFY-PATCH: how a shadow texture `texture` texels long stands for one
/// `full` texels long (see [`BoxShadowOptions::reduce_for_nine_slice`]):
/// `(source start, source end, destination start, destination end)` pieces;
/// the middle texel column (row) is stretched over the difference.
pub fn nine_slice_texture_split(texture: f32, full: f32) -> ([[f32; 4]; 3], usize) {
    if full <= texture + 0.5 {
        return ([[0., texture, 0., texture], [0.; 4], [0.; 4]], 1);
    }
    let c = (texture / 2.).floor();
    let extra = full - texture;
    ([[0., c, 0., c], [c, c + 1., c, c + 1. + extra], [c + 1., texture, c + 1. + extra, full]], 3)
}

/// The area a drop shadow paints, in the coordinates of the element's `geometry`.
pub fn drop_shadow_bounding_rect(
    geometry: LogicalRect,
    offset: LogicalVector,
    blur: LogicalLength,
    spread: LogicalLength,
) -> LogicalRect {
    let pad = blur + LogicalLength::new(spread.get().max(0 as Coord));
    geometry.outer_rect(euclid::SideOffsets2D::from_length_all_same(pad)).translate(offset)
}

#[cfg(test)]
mod liquify_nine_slice_tests {
    use super::*;
    use crate::lengths::PhysicalBorderRadius;

    fn bar(width: f32, height: f32, radius: f32, brush: crate::Brush) -> BoxShadowOptions {
        let size = euclid::size2(width, height);
        let layout = crate::item_rendering::BorderRectLayout {
            brush_size: size,
            outer_radius: PhysicalBorderRadius::new_uniform(radius),
            background_rect: euclid::Rect::from_size(size),
            background_radius: PhysicalBorderRadius::new_uniform(radius),
            border_rect: euclid::Rect::from_size(size),
            border_radius: PhysicalBorderRadius::new_uniform(radius),
            border_width: euclid::Length::new(0.),
            border_color: crate::Brush::SolidColor(Color::default()),
        };
        BoxShadowOptions {
            source: Some((brush, layout)),
            width: euclid::Length::new(width),
            height: euclid::Length::new(height),
            color: Color::from_argb_u8(80, 0, 0, 0),
            blur: euclid::Length::new(28.),
            radius: PhysicalBorderRadius::new_uniform(radius),
            ..Default::default()
        }
    }

    #[test]
    fn every_width_of_a_bar_shares_one_reduced_shadow() {
        let solid = crate::Brush::SolidColor(Color::from_rgb_u8(1, 2, 3));
        let mut a = bar(1162., 76., 30., solid.clone());
        let mut b = bar(900.5, 76., 30., solid);
        assert!(a.reduce_for_nine_slice());
        assert!(b.reduce_for_nine_slice());
        assert_eq!(a, b, "one cache entry for both widths");
        // corner 30 + Gaussian reach 42 + 2 on each side, 6 in the middle
        assert_eq!(a.width.get(), 2. * (30. + 42. + 2.) + 6.);
        assert_eq!(a.height.get(), 76., "already shorter than its corners' reach");
    }

    #[test]
    fn gradients_and_small_shapes_keep_their_full_texture() {
        let gradient = crate::Brush::LinearGradient(crate::graphics::LinearGradientBrush::new(90., []));
        let mut g = bar(1162., 76., 30., gradient);
        assert!(!g.reduce_for_nine_slice());
        let mut small = bar(120., 76., 30., crate::Brush::SolidColor(Color::default()));
        assert!(!small.reduce_for_nine_slice());
    }

    #[test]
    fn the_split_stretches_the_middle_texel() {
        assert_eq!(nine_slice_texture_split(100., 100.), ([[0., 100., 0., 100.], [0.; 4], [0.; 4]], 1));
        let (s, n) = nine_slice_texture_split(101., 1201.);
        assert_eq!(n, 3);
        assert_eq!(s[0], [0., 50., 0., 50.]);
        assert_eq!(s[1], [50., 51., 50., 1151.]);
        assert_eq!(s[2], [51., 101., 1151., 1201.]);
    }
}
