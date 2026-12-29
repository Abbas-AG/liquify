# femtovg 0.28.0, patched for Liquify

Unmodified femtovg 0.28.0 (MIT/Apache-2.0) except for `src/transient.rs` and
new tests at the end of `src/layers.rs` (pooled transient images, below), and
Liquify 5.1's Liquid Glass (the last section). `Cargo.toml` at the Liquify root
points `[patch.crates-io] femtovg` here.

## Why

Slint draws `backdrop-blur`, opacity layers and filters through femtovg's
transient (offscreen) images. Upstream deletes every transient image at each
flush, so an element that blurs or fades on every frame recreates its textures
each frame, and the GL backend creates a new framebuffer object for each one.
On NVIDIA's driver, framebuffer setup busy-waits (a `clock_gettime` spin in
`libnvidia-glcore`), which `perf` showed as the largest cost of a frame. With
the floating player bar's blur, a 144 Hz display dropped to 81–112 fps.

## What changed

- A transient image that was used recently and has been released stays in the
  pool after the flush. That holds up to `DEFAULT_RETAIN` (48 MiB), and lasts
  until it has gone `RETAIN_FLUSHES` (8) flushes without being used. Slint
  flushes twice per frame. The next frame takes the same image back, along
  with its cached framebuffer.
- Under budget pressure, the oldest pooled images are evicted first. Idle
  frames empty the pool, so a static window holds no extra memory.

Measured on an RTX 2070 SUPER with headless Weston at 144 Hz, rendering
continuously: about 940 framebuffer creations per second fell to none, UI
thread CPU went from 70 % to 43 % of a core, and the frame rate held 144 fps
(it was 81–112 fps).

## Tests

`cargo test --lib` covers the patch with `used_transients_are_reused_across_frames`,
`pooled_transients_are_evicted_under_budget_pressure`,
`backdrop_blur_reuses_scratches_across_frames` and
`backdrop_blur_reuse_survives_two_flushes_per_frame`. The crate's text tests
`include_bytes!` fonts from upstream's `examples/assets`, which isn't in the
crates.io package. Copy that directory from the femtovg repository (tag v0.28.0)
before running the whole suite.

## Liquid Glass (Liquify 5.1)

`src/glass.rs` adds `Canvas::glass_rect`, which draws Liquid Glass over what is
already drawn. It is a port of the material of Glass-HQ's liquid-glass (MIT,
<https://github.com/Glass-HQ/liquid-glass>, `packages/liquid-glass`): the map
shader `src/gpu/maps.wgsl`, the SVG filter graph of `src/dom/material-graph.ts`
and `lens-layers.ts`, the constants of `src/core/materials.ts` and the rim
light of `src/dom/specular.ts`. There, WebGPU renders a displacement and light
map per shape and SVG filters apply them to live DOM; here one fragment shader
(`renderGlass` in `src/renderer/opengl/main-fs.glsl`, `ShaderType::FillGlass`)
evaluates the same things per pixel:

- the distance field and normal of a continuous corner (a superellipse with
  the squircle's reach of 1.8125 R and the circular corner's 45° point,
  relaxing to a circular cap for capsules; the fill's tessellated outline uses
  the same formula),
- refraction: the backdrop sampled `refraction · edge(depth)` inward along the
  normal, over a convex bevel 20 CSS px deep,
- Regular's frost (blur 7.33 CSS px) lightened (light) or darkened (dark) by a
  wider fill blur (23 / 21.8 CSS px) and mixed back at 34 % / 65 %,
- each material's tone curve and chroma, and tint by luminance,
- the rim (light along top and bottom, shade at the sides), the two specular
  lobes on the light's axis, and the press/hover glow under the pointer.

Pass structure, kept small because every offscreen pass switches the render
target and NVIDIA's driver makes that costly:

- Clear glass on the screen reads a copy of the screen in its one draw
  (`CommandType::FinishBlur::screen_src`): no offscreen pass.
- Regular glass copies its footprint at half resolution (each pixel the 2×2
  average beneath it) and blurs it once; the wider fill blur is a 15-tap ring
  over that frost in the shader.
- A progressive blur reads the screen copy at its clear end and one blurred
  level, widened by the same ring toward its strongest edge.

`src/renderer/opengl.rs`:

- One copy of the screen per flush serves every read whose region nothing has
  drawn over since (`copy_screen`, `screen_dirty`): each read of the screen
  makes the GPU finish what was drawn first, and glass reads it once per
  surface.
- The screen's sample buffers and alpha bits are queried once (5.4: not
  again at each new size; a live resize brings one every frame) instead of
  on every copy (a `glGet` waits for NVIDIA's driver thread).

Tests: `glass::tests` (outline shape and area, corner exponent, capsules,
scratch quantization). The crate's text tests `include_bytes!` fonts from
upstream's `examples/assets` (see Tests above).

## Liquify 5.4

- **Tinted images without a texture of their own**: `Paint::image_colorized`
  paints a color wherever an image is opaque (the image's alpha times the
  color, as compositing the color `SourceIn` over it gives). The image paint
  reads it as texture type 3 (`ALPHA_MASK_TEX_TYPE`) in `paintTexel`. Slint's
  icons with a solid `colorize` use it, so an icon no longer renders into a
  new image (and framebuffer) per element and per scale step.
- **Recycled images**: `Canvas::create_image_empty_recycled` and
  `Canvas::recycle_image`. A recycled image waits after the flush that
  released it (`transient::Recycled`, `RECYCLE_SECS` 4 s within
  `RECYCLE_BYTES` 32 MiB) for a request of the same size, format and flags,
  and keeps its framebuffer. Slint's offscreen textures (layers, shadows,
  filter results) are created and dropped through them.
- **Time-based retention of pooled transients**: an image used within
  `RETAIN_SECS` (4 s) stays pooled however many flushes go by. A window
  redrawing its progress bar flushed past `RETAIN_FLUSHES` between two
  animations and recreated every scratch at the next one's first frame.
  `TransientPool::set_retain_secs(0.0)` keeps the flush-only rule (tests).
- `LIQUIFY_FBO_LOG=1` logs every framebuffer and transient image created, and
  `femtovg=debug` logs the time spent compiling shader programs.

Tests: `recently_used_transients_outlive_idle_flushes`,
`recycled_images_are_reused_by_exact_size` and `recycled_images_expire` in
`layers.rs` (337 tests pass with upstream's `examples/assets`).

## Liquify 5.5

- **Dithered glass**: `renderGlass` adds interleaved gradient noise of
  ±0.75 of an 8-bit level (scaled by the glass's alpha) to its result. The
  frost is a slow, dark gradient of the backdrop, and rounded straight to
  8 bits it showed visible bands inside the sidebar and player panels.

## Phones (tiled GPUs): fewer screen copies, smaller blurs

Measured on an HONOR BKQ-N49 (Adreno, 1256×2808, 120 Hz) with GPU timer queries
(`debug.liquify.gputime`, see Liquify's `src/android.rs`), scrolling Home:

- `glass.rs` `blur_scale`: a glass blur's copy is made at the scale the blur
  runs at. At a half, a dense screen's frost (7.33 CSS px × 2.975) exceeded the
  shader's per-pass bound, so the chain halved it again, blurred and scaled it
  back up: three more passes, each switching the render target. Now a quarter
  (an eighth for wide progressive blurs), the skipped columns averaged by a short
  blur along x in the copy; the frost already came from quarter-resolution data.
  Desktops at 1–2× keep the half. Test: `a_dense_screen_blurs_glass_at_the_scale_the_blur_runs_at`.
- `GlassMaterial::Rim` (Slint `glass-material: 5`, shader `rimOnly`, `FinishBlur::over`):
  Clear glass's rim light, side shade, glow and specular over a faint veil (or its
  tint), drawn source-over without reading the backdrop. Every screen read makes
  a tiled GPU write out and reload the frame drawn so far; glass over glass (a
  lens on a bar, a button on the player bar) cost one each, for a refraction of
  frost that barely shows. Liquify uses it for Clear glass on touch screens:
  full-screen copies went from 5 to 2–3 a frame.
- With Liquify's backdrop drawn once into a layer (`cache-rendering-hint` in
  `ui/app.slint`), GPU time per frame went from p50 ≈ 4.0 / p90 8–9 / max 10.4 ms
  to p50 2.0–2.5 / p90 5–5.9 / max 6.2 ms: every frame inside 120 Hz's 8.33 ms.

## Liquify 0.4: glass that flows together

`Glass::union` takes up to two more shapes (`[x, y, width, height, radius]` from the glass's
origin) and `Glass::blend`: they are drawn as one body with the first, SwiftUI's
GlassEffectContainer. The shader's distance field (`glassBoxField` per shape) is their
polynomial smooth minimum of width `blend` (`glassMerge`): closer than that, a neck grows between
the shapes, the bevel, refraction and rim following it; apart, it thins and parts. The normal is
the two shapes' normals mixed by the same weight (the field's exact gradient).

- The fill is the shapes' bounding box (plus a quarter of the blend, where the neck can bulge):
  the field gives the coverage (`cover`). The erase before the glass uses the glass program in a
  coverage-only mode (`Params::glass_union[11]` = `GLASS_UNION_ERASE`), not a plain fill, which
  would erase the whole box.
- Four more uniform rows (`frag[16..20]`, `UNIFORMARRAY_SIZE` 20): the two rects on screen, their
  radii, the blend, the mode and the whole body's box (its sheen is laid out on it). Where shapes
  blend (`glassNeck`) the side shade and specular soften: the concave neck flipped them sharply.
  One shape alone leaves the rows zero and draws as before.

Test: `glass::tests::joined_glass_is_one_draw_over_all_its_shapes`.

## Filters for themes

`GlassMaterial::Paper` (sixteen greys, Bayer dither), `Tube` (the tint's ramp, scanlines, a little
bleed and vignette) and `RedOnly` (greys, red kept) go through `renderGlass` in `main-fs.glsl` with
the glass's shape but no refraction, blur or rim: one read of the frame drawn so far.

## Liquify 0.8: shaders at a phone's start

- `renderer/opengl/program.rs`: linked programs are kept as files (`PROGRAM_CACHE`, a folder the
  app names; none by default) and loaded back with `glProgramBinary`. The file's name carries the
  sources' and the driver's checksum, its content one of its own; a program the driver won't take
  is built from its sources again. Building them took 160 ms of the start on a Mali-G57, loading
  takes 3.
- `renderer/opengl.rs`: on Android a program is built when something is first drawn with it
  (`has_program`), not all of them at the start.
