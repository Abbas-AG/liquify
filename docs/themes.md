# Themes

Liquid Glass is the default and looks as it always did. Thirteen others sit beside it in
Settings → Desktop → Theme (on a phone: Settings → Display).

| Theme | In a word | Dark / light |
|---|---|---|
| Eleven Panes | mica, acrylic menus, 4 and 8 px corners, a small accent line at what's picked | both |
| Googol | a palette made from the cover, round shapes that change under a press, a wave for the song | both |
| Slide to Unlock | brushed metal, leather, gloss | light only |
| Rolling Hills | blue title bar, tabs, green blocks, the hill behind the full player | both |
| Llama | bevels, LCD digits, a spectrum | dark only |
| Phosphor | one colour of light and scanlines | green, or amber for light |
| Inkpaper | sixteen greys, a serif, nothing moves | both |
| Walnut | wood, a brushed faceplate, needles | both |
| Ulm | off-white, quiet, one orange dot | both |
| Dot Matrix | black, white and red, dotted type | both |
| Baghdad Nights | blue tilework, brass, eight-pointed stars | dark only |
| Lights Out | true black and type | dark only |
| Five Apples | pink gingham, 2 px outlines, flat stamped shadows, a red bow, five apples along the song | light only |

## How it fits together

- `ui/looks.slint` holds the table, `Looks.all`. One entry (`Look`) is one theme: two tones
  (colours and the plate each kind of surface is made of), corners, room, type, motion, and
  which **face** draws each control. Global `Skin` is the entry that's on.
- `ui/skins.slint` holds the painters: `PlateView` (any surface), and a face per control
  (slider, switch, tabs, sidebar mark, play button, window buttons, title bar, scene, meters).
  `Preview` puts the same painters together small, which is the picker's picture.
- `ui/theme.slint` hands out colours, type, icons and durations: Liquid Glass's own when
  `Skin.glass`, the theme's otherwise. The rest of the interface asks `Theme` and `Skin` only.
- `ui/glass.slint`'s controls take a `part` (sidebar, bar, menu, button...). With Liquid Glass
  they draw glass as before; otherwise the plate for that part.
- `src/ui/themes.rs` reads the table, sets the theme from the settings (`theme`, an id; empty
  is Liquid Glass; an id this version doesn't know shows Liquid Glass and is kept), and runs
  the change: a picture of the window as it was closes like an iris on the card picked.
- `vendor/i-slint-core/animations.rs`: `set_house_motion` scales every animation's time and
  gives springs the theme's curve; `set_steady_text` lays letters on whole pixels.
- `vendor/femtovg`: three passes over the finished picture (paper, tube, red only) next to the
  glass materials. They read the picture once per frame and cost nothing when nothing moves.

## What a theme decides, and what it leaves

A theme with only one tone holds Appearance ("Set by the theme"); Frozen is Liquid Glass's and
waits there; Reduce transparency counts where there is glass or acrylic; Bass visualizer switches
whatever moves with the music. None of those settings is changed by picking a theme. Reduce
motion always wins.

What moves with the music (wave, spectrum, needles, dots) uses the visualizer's clock, which only
runs while a song plays and the window can be seen.

## Adding a theme

1. Copy an entry in `Looks.all` and give it an `id` that is never changed again, a `name` and a
   `note`. Reuse faces that exist; with no new face that's all there is to do: the picker,
   the setting and the motion follow from the table.
2. For a control of its own, add a value to `Face` and an `if root.face == Face.x` branch to that
   painter in `ui/skins.slint`. Leave out what an existing face does already.
3. Text on every plate needs 4.5:1. `cargo test every_theme_is_readable` checks text, secondary text, selected rows
   and buttons of every entry.
4. Fonts go through `dev/themes/fonts.py` (Latin subsets; other scripts fall back to the
   system's) and into `ui/fonts/LICENSES.md`; textures come from `dev/themes/textures.py`, icon
   weights from `dev/themes/icons.py`.
5. Look at it: `LIQUIFY_TEST_UI=theme:<id>@3000,snap:/tmp/a.png@4500` (see `test_hooks` in
   `src/ui/test_hooks.rs`), in both appearances, at 420 px wide with `state:touch`, and as the mini player.

A plate whose `shade` has no blur is drawn as a second shape beneath it, and a press closes it.

Names hint; they are never a company's, and nothing here copies a logo, a font or artwork.
