# Godex branding

Godex is the name of the GPUI client on desktop and Android and of its
browser extension. This spec covers the name, theme, fonts and logo.

## Name

- Use **Godex** in the window title, notifications, settings, errors, composer
  placeholders and Android launcher. Use **Godex Browser Use** for the extension
  and **Godex** for its default tab group.
- Preserve historical GCode data labels and the legacy backend identity.
  Settings that detect a running official ZCode Desktop instance must name
  that application so users know which window to close.
- **Unchanged internal identifiers**, so existing installs, settings and pairing keep
  working:
  - `~/.zcode` and `setting.json` keys;
  - crate and binary names (`zcode-gpui`, `zcode-backend`, …);
  - `ZCODE_*` environment variables;
  - the `zcode://`, `zcode-gpui://` and `zcode-file:` schemes;
  - the single-instance mutex and registry keys;
  - the OS keyring service, extension key and native messaging host;
  - the Android `applicationId`;
  - HTTP headers and the `ZCode Protocol` name;
  - the paths used to locate the official app (`Programs\ZCode`, `ZCode.exe`, …).

## Theme

The shared GPUI theme is **Nosferatu**. The base, divider and nine colors
are sampled from the supplied screenshot. Secondary surfaces are derived
for this app. Keep existing stored theme preferences untouched.

| Token | Value |
| --- | --- |
| background, panel, inverse | Coffin black `#171a1c` |
| sidebar, window frame | `#121517` |
| border | `#25282a` |
| card, input, menu | `#262a2d` |
| selection, selected, menu hover, tag, accent | `#353a3e` |
| foreground | Bone `#d2d0cb` |
| subtle, subtlest, comments, border hover | Dust `#9fa5ad` |
| destructive | Dried blood `#fd7b6a` |
| brand, properties | Candle flame `#c8a273` |
| tool, strings | Lantern `#f1c760` |
| success, functions | Moss `#cfdac3` |
| info, link, types | Moonlight `#8fa8b4` |
| reasoning, numbers | Plague `#b2a5bb` |
| warning, user, keywords | Dried rose `#ec933f` |
| diff add, deletion, hunk | translucent Moss, Dried blood, Plague |

Use the same hues for Markdown code blocks, Ely syntax and charts, and
`NOSFERATU_ANSI` for terminal colors. Keep text contrast at least 4.5:1 on
the base and card surfaces. Preserve true color and extended ANSI indices.

## Fonts

UI text uses **Geist** and code uses **Geist Mono**. Both are SIL OFL 1.1 (see
`assets/fonts/OFL.txt`) and taken from the vercel/geist-font v1.9.0 static TTFs.
They are embedded at compile time and registered in `theme::register_fonts`, which
runs right after `ely_gpui_component::init`. Ely's `Theme.font_family` and
`mono_family` point at the same names. Android shares this code path.

## Logo

- **Source** — `assets/brand/gcode.svg`, 512×512. The G has a diagonally cut
  terminal and a flat crossbar, with a Candle flame to Dried rose gradient
  on a rounded Coffin black tile. Keep a visible gap between the Moss block
  cursor and the crossbar even in the 16 px Windows icon.
- **In-app mark:** `assets/brand/gcode-mark.svg` is the same mark without the tile.
  It appears above the draft greeting. `draft_greeting.rs` rasterises it at
  exactly display size × window scale factor. Passing the SVG path to `img()`
  instead would rasterise at the intrinsic size and stretch the result, which
  makes the pixels visible.
- **Windows:** `assets/brand/gcode.ico` holds 16, 24, 32, 48, 64, 128 and 256 px
  frames. `build.rs` embeds it as icon resource id 1 (`assets/brand/gcode.rc`),
  which is the id gpui's window class loads. `scripts/package-gpui.mjs` also copies
  it next to the exe.
- **Android** — The adaptive icon in `apps/zcode-gpui-android/android/app/src/main/res`
  uses the same paths for its foreground and monochrome layers. Center the
  artwork inside the 66 dp safe circle on the 108 dp canvas. Use Coffin black
  for the background.
- **Browser extension** — Rasterize the same tile into 16, 32, 48 and 128 px
  PNGs under `apps/zcode-browser-extension/icons`. The extension build copies
  these files alongside its manifest and service worker.

To regenerate the ICO after editing the SVG, use ImageMagick 7 (librsvg delegate):

```sh
for s in 16 24 32 48 64 128 256; do
  magick -background none -density 384 assets/brand/gcode.svg -resize ${s}x${s} /tmp/i$s.png
done
magick /tmp/i{16,24,32,48,64,128,256}.png assets/brand/gcode.ico
```
