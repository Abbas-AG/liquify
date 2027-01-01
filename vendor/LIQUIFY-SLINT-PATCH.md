# Slint 1.19.0, patched for Liquify's Liquid Glass

Four Slint crates (five with the Android backend, see the end) are vendored
unmodified from crates.io 1.19.0 except for
the changes below. `Cargo.toml` at the Liquify root points `[patch.crates-io]`
at them. Every change is marked `LIQUIFY-PATCH` in the source.

## Why

Liquify's glass is ported from [Glass-HQ's liquid-glass](https://github.com/Glass-HQ/liquid-glass)
(MIT). That library refracts browser DOM with SVG filters and renders its
displacement maps with WebGPU, so it can't run in a native Slint window, and
adding a browser engine for it was ruled out. The same material is drawn here
by Liquify's renderer instead (see `femtovg/LIQUIFY-PATCH.md`). Slint needed a
way to ask for it per element.

## Frame pacing on Windows (i-slint-renderer-femtovg `opengl.rs`)

- `windows_pacing` (since Liquify 0.4.3): after each swap, `DwmFlush` waits for the
  compositor's next frame and the swap interval goes to 0, because NVIDIA's OpenGL driver
  waits for vsync by spinning a CPU core inside SwapBuffers. Frames stay at the monitor's
  refresh rate (the winit backend's frame timer paces them); if `DwmFlush` fails, vsync
  stays on.

## i-slint-common

- `sharedfontique.rs`, `register_path` (since Liquify 0.8): the files in `SLINT_FONT_PATH` are
  mapped (`memmap2`, which fontique has already) instead of read. On a phone they are Inter
  and the system's fonts for other scripts, 45 MB together, 32 of them Chinese, Japanese and
  Korean: all of it was in Liquify's own memory from the first frame on.
- Left out: the variable Inter for the web build.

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

- Liquify 0.4: eleven more, `glass-join-a-x/-y/-width/-height/-radius`, the same for `b`, and
  `glass-join-smooth`: up to two more shapes drawn as one body with the element (see femtovg's
  "glass that flows together"). Plumbed like the rest (typeregister, builtin_elements,
  lower_shadows' `GLASS_PROPERTIES`, items.rs, and `blur_backdrop`'s `Glass::union`).

## i-slint-core

- `items.rs`: `BackdropBlur` gets the nine fields.
- `properties/properties_animations.rs`: an animation's value is computed from
  the exact time elapsed, not from whole milliseconds (`sub_ms` added to
  `time_progress` for easing curves and springs; `current_velocity` uses the
  exact time). Rounded down, 120 Hz frames (8.33 ms) advanced animations by
  8, 8, 9 ms and 240 Hz frames by 4, 4, 4, 5 ms: an uneven pace that reads as
  judder. Delays, iterations and the end of an animation still count whole
  milliseconds. The 70 animation tests of the crate pass.
- The same file, `compute_interpolated_value` (since Liquify 0.5.4): an animation of 0 ms
  is at its target without reading the clock. Reading it made the property change with
  the next clock step, so each change of a value under `animate { duration: 0ms }` drew one
  more frame, and one more for every such property bound to it.

- The same file, `AnimatedBindingCallable::evaluate` (since Liquify 0.5.4): an animated
  property at rest, worked out again to the value it has, stays at rest without reading the
  clock. And `animations.rs`, `animation_tick`: `animation-tick()` read in a callback asks for
  no frame of its own. Measured on a 240 Hz screen (nested KWin): the bass light drew 115
  frames a second for its 60 steps, the snow 111.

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

## i-slint-backend-android-activity (Android port, branch `android`)

Upstream's Android backend only draws with Skia, which would lose the glass.
The vendored copy draws with the patched femtovg renderer instead:

- `glcontext.rs` (new): an OpenGL ES context on the activity's native window
  (glutin/EGL, GLES 3.0 with fallback, 8-bit stencil for femtovg's path
  fills, vsync), implementing femtovg's `OpenGLInterface`. Modelled on Slint's
  winit `renderer/femtovg/glcontext.rs`.
- `androidwindowadapter.rs`: the renderer is `FemtoVGOpenGLRenderer`, created
  suspended; `InitWindow` makes an `EglContext` and hands it over
  (`set_opengl_context`); `TerminateWindow` calls `clear_graphics_context`,
  which drops the EGL surface, context and window; `LowMemory` is a no-op
  (femtovg has no cache flush). The Skia-only `DummyDisplayHandle` is gone.
- `lib.rs`: `mod glcontext`, no Skia import.
- `Cargo.toml`: `i-slint-renderer-femtovg` (`opengl`) and `glutin` (`egl`)
  replace `i-slint-renderer-skia`; `unstable-wgpu-29/30` stay as empty
  features so the slint crate's feature list resolves.
- `build.rs`: the Java helper compiles with `--source/--target 11` (JDK 27
  dropped 8).

- Pointer hook (`lib.rs` `set_pointer_hook`, `PointerPhase`): sees every
  touch (down, move, up, cancel) with its logical position before Slint routes
  it, like the desktop's winit window-event hook. Liquify feeds the glass
  highlights (`State.pointer-*`) from it, so they follow the finger while a
  control holds the touch, and stay where it lifted.
- Vsync-aligned clock (`lib.rs` `duration_since_start`, `vsync.rs`
  `frame_callback`): the Choreographer's frame callback records each vsync's
  time and the period between two; while vsyncs are recent (animating) the
  platform clock reads as the start of the current vsync interval, so every
  frame advances animations by exactly one refresh period; idle, it is the
  plain monotonic clock, and it never goes backwards. Measured on the phone (a
  2.5 s glide): animation time per frame went from 6-12 ms (p5 7, p95 9) to
  8.25-8.29 ms for frames shown every 8.33 ms.
- Frame-rate vote (`glcontext.rs` `vote_frame_rate`, `lib.rs` event loop,
  `max_refresh_rate` in the Java helper): while Slint animates and for 1.5 s
  after, the window votes for the display's top refresh rate
  (`ANativeWindow_setFrameRateWithChangeStrategy`, looked up at run time);
  idle, the vote is withdrawn so the panel can slow down. Stock Android follows
  it. HONOR's MagicOS "Dynamic" refresh mode caps apps' render rate at 60 Hz
  once no finger is down and follows the vote only sometimes (measured: 60.8
  fps for touch-free animations 4-8 s after a touch without the vote; 60-119
  fps with it). `preferredDisplayModeId` was tried too: MagicOS switches the
  panel to 120 Hz but still renders apps at 60 (a separate render-rate cap), so
  it only costs battery and is not used.

- App services through the Java helper (`SlintAndroidJavaHelper`, its bindings in
  `javahelper.rs`, entry points in `lib.rs`): `open_url` (an ACTION_VIEW intent),
  `has_permission` / `request_permission` (runtime permissions; no callback reaches a
  NativeActivity, so the app checks again when the window regains focus),
  `move_task_to_back` (Back at the start of the history keeps the app running), and the
  media session: `media_update(MediaInfo)` sets the session's metadata and playback state,
  builds the media notification (channel "playback", the app's `ic_stat_media` drawable),
  starts the app's foreground service with it (the service, a class of the app, is named in
  `MediaInfo::service`; the notification travels in the start intent, as the two live in
  different class loaders) and holds a partial wake lock while playing (on Tecno, Infinix and
  itel phones silence plays along, `playSilence`: they freeze an app without sound); the session's
  transport controls come back through the native `mediaCommand` (bound as
  `media_command`: the binding macro maps native names to camelCase) to
  `set_media_command_hook` on the UI thread.
- Audio focus (`audio_focus` in `lib.rs`, `focusChanged` in the Java helper): asked for while
  the app's own player plays, given back when it's paused. What comes of it are the media
  commands `Yield` (pause: the sound is somebody else's), `Play` (after a call or a voice
  message) and `Duck` (quieter under something short: Android can't do that by itself with
  AAudio). AAudio never asks by itself, so before this a call sounded over the music.

Measured on an HONOR BKQ-N49 (Adreno, 120 Hz), `android/glass-check`: glass
dragged over a busy backdrop holds 120 fps, femtovg draws a frame in about
1 ms (worst 2.2 ms).

## Full graphics memory

`i-slint-renderer-femtovg/opengl.rs` `present_surface`: an `eglSwapBuffers` that fails with
"out of memory" is tried again for up to a minute. Seen live (Dec 2026, NVIDIA, 8 GB card with
a local AI model holding 5.5 GB): the driver refused the next buffer, Slint ended the event
loop and Liquify was gone, at start or in the middle of a song.

## Liquify 0.4: scrolling on a computer

- `builtin_elements.rs`: `Flickable`'s `mouse-drag-pan-enabled` defaults to false: a mouse drag
  never scrolls (touch still does, as `accepts_pan_event` tells the two apart).
- `widgets/fluent/scrollview.slint`: the scroll bar is a glass capsule (rim glass over a veil)
  that shows while the list moves or under the pointer and fades when idle, instead of Fluent's
  line with a grey track and arrow buttons.

## Liquify themes

- `i-slint-core/animations.rs`, `properties/properties_animations.rs`: `set_house_motion`
  (`HouseMotion { curve, scale }`): durations and delays times `scale`, springs replaced by
  `curve`. Looping animations keep their own. `set_steady_text`: glyphs land on whole pixels of
  the screen even where their item lies between two (`draw_glyph_run` in the FemtoVG renderer);
  off for Liquid Glass, whose pixels stay as they were.
- `i-slint-renderer-femtovg/itemrenderer.rs`: `glass-material` 6, 7, 8 are femtovg's `Paper`,
  `Tube` and `RedOnly` (see `femtovg/LIQUIFY-PATCH.md`); `glass-tint` is the tube's colour. 9 marks
  what is drawn so far to be left alone by a filter above it (the theme picker's pictures): it takes
  two parts in 255 off the alpha, and the filter's shader skips alpha 253.
- `widgets/fluent/scrollview.slint`: global `ScrollBarLook` (exported from `std-widgets.slint`)
  picks one of four other scroll bars; 0 is the glass capsule.

## Liquify 0.8: a phone's start

- `android-activity` 0.6.1 (`native_activity/glue.rs`): `onNativeWindowRedrawNeeded` returns
  once the app has drawn (1.5 s at most), as its documentation asks. Android puts the splash
  screen away then: it showed a black window for ~0.4 s before the first frame.
- `i-slint-backend-android-activity`: `frame_period_ms`; the Java helper keeps phones upright;
  the screen's scale is known before the interface is built.
- The graphics driver is loaded on a thread of its own as soon as the process runs
  (`glcontext::warm_up`, called first in `android_main`), and `get_proc_address` asks
  `libGLESv3.so` before the driver: only extensions (names that end in a capital) need it.
- Linked shader programs are kept in `code_cache/shaders` (see `femtovg/LIQUIFY-PATCH.md`):
  Android empties that folder with every update of the app or the system.
- `share`: Android's sheet for sending a text to someone.

## Liquify 0.8: a finger on a list

- `Flickable`'s `snap-x` (`builtin_elements.rs`, `items/flickable.rs`,
  `animations/simulations/android.rs`): let go, the content comes to rest on a multiple of it.
  Steps wider than half of the element go by one at a time, as a pager's.
- A touch that stops a glide does only that: it isn't also a press on what's under it (as
  Android's own lists).
- A `Flickable` that only goes up and down takes a finger only when it goes more that way than
  sideways, so a shelf on a page gets its swipes; the other way round too.
- `window.rs`, `process_key_input` (since Liquify 0.10): a key pressed while nothing has the
  focus (a text field that went with its panel, or let go) goes to the window's first focusable
  item, Liquify's key handler. It went nowhere, and an unhandled Back closes Android's activity.
- `input.rs`, `window.rs`: the press a `Flickable` holds back (100 ms) goes to what's inside as
  soon as the finger has moved on in a way the `Flickable` doesn't scroll. A quick flick across a
  shelf was over before the shelf knew of it, and got lost.
- Tests (in Liquify): `a_shelfs_songs_go_by_a_column_at_a_time`,
  `a_phones_long_list_builds_only_what_is_on_the_screen`.

## Liquify 0.8: a phone's graphics that last

- `glcontext.rs`: when the window goes (the screen off, another app in front) the context stays,
  without a surface (`KEPT`), and the next window gets a surface for it. Mali's driver keeps ten
  threads and some memory of every context ever made, also of one that was destroyed: six times
  the screen off and on made 82 threads 140. The renderer still empties the context each time.
- `androidwindowadapter.rs`, `do_render` and `connect`: a frame that can't be drawn (the driver
  was reset, the window went in the middle of it) ended the event loop, and with it the app and
  its music. Now the graphics start anew: a new surface first; the second time in a row, or when
  the context is lost, a new context too; from then on every half second.
- `i-slint-renderer-femtovg/lib.rs`, `clear_graphics_context`: the caches go even when the context
  can't be made current any more.
- `androidwindowadapter.rs`, `input_method_request`: no cursor handle in an empty field.
- `androidwindowadapter.rs`, `wanted_scale`, `rescale`: the phone's text size (`fontScale`) is
  part of the window's scale. Slint only changes its default font size by it, and every text in
  Liquify has a size of its own.
- `SlintAndroidJavaHelper.java`, `setText`: text the app changed by itself (a field cleared with
  its ×) starts the keyboard's input anew. It went on with the word it was on, and a suggestion
  brought the deleted text back. `mTyped` tells such a change from a late echo of fast typing.

## Liquify 0.11: other languages, and those written from the right

- `i-slint-core/translations.rs`, `TRANSLATOR`: a function of the app's that gives the
  translation of an `@tr` text, with its `{}` still in it. Slint's own ways are gettext (a C
  library, no Windows or Android without more) or translations built into the program, where a
  listener can't add one.
- `i-slint-core/mirror.rs` (new): Slint lays everything out from the left. After `mirror::set`,
  `ItemRc::geometry` (`item_tree.rs`) gives each item's place mirrored in its parent, and that's
  what the renderer, the pointer and the focus ask, so the whole window turns around with no word
  of it in the `.slint` files. To their bindings nothing changes: `x`, a `TouchArea`'s `mouse-x`,
  a `Flickable`'s `content-x` and `absolute-position` count from the right edge then
  (`items/input_items.rs`, `items/flickable.rs`, `i-slint-common/builtin_functions.rs`).
- Text aligned to the left is aligned to the right there, and the other way round
  (`textlayout/sharedparley.rs`, `textlayout/sharedparley/layout.rs`, femtovg's
  `itemrenderer.rs`); the places inside a glass surface (its glow, what it merges with) turn
  around in `blur_backdrop`.
- What keeps its direction is inside a `SwipeGestureHandler { enabled: false; handle-swipe-up: true; }`
  (`Ltr` in `ui/theme.slint`): Slint has no element for it, and the app uses that one for nothing else.
- Drawing remembers whether it's inside one (`item_rendering.rs`, `mirror::drawing`), so a frame
  doesn't climb the tree for every item. From the left, `geometry` costs one look at a flag.
