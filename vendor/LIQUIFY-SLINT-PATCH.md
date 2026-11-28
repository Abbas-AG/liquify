# Slint 1.19.0, patched for Liquify's Liquid Glass

Three Slint crates are vendored unmodified from crates.io 1.19.0 except for
the changes below. `Cargo.toml` at the Liquify root points `[patch.crates-io]`
at them. Every change is marked `LIQUIFY-PATCH` in the source.

## Why

Liquify's glass is ported from [Glass-HQ's liquid-glass](https://github.com/Glass-HQ/liquid-glass)
(MIT). That library refracts browser DOM with SVG filters and renders its
displacement maps with WebGPU, so it can't run in a native Slint window, and
adding a browser engine for it was ruled out. The same material is drawn here
by Liquify's renderer instead (see `femtovg/LIQUIFY-PATCH.md`). Slint needed a
way to ask for it per element.

## i-slint-compiler

- `typeregister.rs`: nine reserved properties join `backdrop-blur` on every
  element (an error unless it's a `Rectangle`): `glass-material` (int: 0 off,
  1 Clear, 2 Regular, 3/4 progressive blur strongest at the top/bottom edge),
  `glass-dark` (bool), `glass-refraction` (length), `glass-tint` (color),
  `glass-specular` (float, 0–1), `glass-light-angle` (angle), `glass-glow`
  (float, 0–1) and `glass-glow-x`/`-y` (length).
- `builtin_elements.rs`: the internal `BackdropBlur` item gets the same nine
  properties.
- `passes/lower_shadows.rs`: the pass that turns `backdrop-blur` into a
  `BackdropBlur` element also moves the `glass-*` bindings onto it, and
  creates the element when only `glass-*` is set. Two-way and inherited
  bindings follow the same rule as `backdrop-blur`.

## i-slint-core

- `items.rs`: `BackdropBlur` gets the nine fields.

## i-slint-renderer-femtovg

- `itemrenderer.rs`, `blur_backdrop`: an item with `glass-material` set draws
  femtovg's Liquid Glass (`Canvas::glass_rect`) instead of a blur, sized to
  the element, with its top-left radius as the continuous corner. A failure
  (a budget, a multisampled screen) leaves the backdrop as it is and is
  logged once.
- `itemrenderer.rs`, `visit_clip`: a rounded clip (`clip: true` with a border
  radius, such as every rounded cover) is a femtovg clip shape, evaluated in
  the fragment shader of each draw under it, instead of rendering the
  children into an offscreen layer every frame. `LIQUIFY_CLIP_LAYERS=1` brings
  back the layer path.

## Liquify 5.4: drawing cost

- `i-slint-core/graphics/boxshadow.rs`, `boxshadowcache.rs`: **nine-sliced
  drop shadows.** `BoxShadowOptions::reduce_for_nine_slice` shrinks the
  shadow of a solidly painted shape to its corners' reach (corner radius,
  border, femtovg's Gaussian reach of 1.5 × blur, a texel) on both sides plus
  six identical texels in the middle, to the same length for every size, so
  all sizes share one cache entry. `get_box_shadow` takes a `nine_slice`
  flag (the femtovg renderer passes it for drop shadows). Gradients, insets
  and shapes too small to gain keep their full texture.
  `nine_slice_texture_split` gives the pieces the renderer draws.
- `i-slint-renderer-femtovg/itemrenderer.rs`, `draw_box_shadow`: draws a
  reduced shadow as up to nine pieces, stretching the middle texel column
  and row. `draw_image_impl`: a solid `colorize` paints with
  `femtovg::Paint::image_colorized` at draw time instead of rendering a
  colorized copy per element (gradients still do).
- `i-slint-renderer-femtovg/images.rs`: `Texture::new_empty_on_gpu` takes a
  recycled image (`create_image_empty_recycled`) and returns it when
  dropped (`recycle_image`).
- `LIQUIFY_FBO_LOG=1` also logs each shadow rendered.

Tests: `graphics::boxshadow::liquify_nine_slice_tests` (448 `i-slint-core`
tests pass; they need Slint's `internal/common/sharedfontique/Inter-VariableFont.ttf`
next to the vendored crates as `vendor/common/sharedfontique/`).

## Tests

`cargo test` in Liquify runs the UI interaction tests (`src/ui/ui_tests.rs`)
against the patched compiler; `cargo test --lib` in `femtovg` covers the
glass outline and the pass structure.
