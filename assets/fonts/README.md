# Annotation font

The font compiled into the crate for `annotate` (`src/annotate.rs`). It is under the SIL
OFL 1.1 (`LICENSE-Iosevka.md`, with no reserved font name), which allows subsetting and
bundling.

## Iosevka Slab Mono Fixed

`IosevkaSlabMonoFixed-{Regular,Bold}.woff2`: Iosevka 34.8.1, slab serifs, `spacing = "fixed"`.
The font is monospaced with no ligatures: every glyph advances exactly 0.5 em (combining
marks 0), so a line of N characters at font size S is N × S / 2 pixels wide. `->`, `==` and
`|-` stay separate characters, so ASCII-art boxes and tables line up.

Built from the Iosevka repository with this plan in `private-build-plans.toml`:

```toml
[buildPlans.IosevkaSlabMonoFixed]
family = "Iosevka Slab Mono Fixed"
spacing = "fixed"
serifs = "slab"
exportGlyphNames = false

[buildPlans.IosevkaSlabMonoFixed.weights.Regular]
shape = 400
menu = 400
css = 400

[buildPlans.IosevkaSlabMonoFixed.weights.Bold]
shape = 700
menu = 700
css = 700

[buildPlans.IosevkaSlabMonoFixed.slopes.Upright]
angle = 0
shape = "upright"
menu = "upright"
css = "normal"

[buildPlans.IosevkaSlabMonoFixed.widths]
Normal = "default.Normal"
```

```sh
npm run build -- ttf-unhinted::IosevkaSlabMonoFixed
```

Then each weight is subset and compressed:

```sh
U="U+0020-007E,U+00A0-024F,U+02B0-036F,U+0370-03FF,U+0400-052F,U+1E00-1FFF,U+2000-206F,\
U+2070-209F,U+20A0-20C0,U+2100-218F,U+2190-23FF,U+2400-243F,U+2460-24FF,U+2500-25FF,\
U+2600-26FF,U+2700-27BF,U+27C0-27FF,U+2800-28FF,U+2900-297F,U+2B00-2BFF,U+1FB00-1FBFF,U+FFFD"
pyftsubset IosevkaSlabMonoFixed-Regular.ttf --unicodes="$U" \
  --layout-features='ccmp,locl,mark,mkmk' --no-hinting --name-IDs='*' --name-languages='*' \
  --output-file=IosevkaSlabMonoFixed-Regular.subset.ttf
python3 -c "from fontTools.ttLib import woff2; \
  woff2.compress('IosevkaSlabMonoFixed-Regular.subset.ttf', \
                 'IosevkaSlabMonoFixed-Regular.woff2', transform_tables=set())"
```

The subset keeps these ranges:

- **Text:** Latin (with Latin-1, Extended-A/B and Extended Additional), Greek (with polytonic
  Greek), Cyrillic, combining marks, punctuation, super- and subscripts, currency,
  letterlike symbols and number forms.
- **Notation:** arrows, math operators, technical symbols, control pictures, circled numbers
  (①–⑳), geometric shapes, miscellaneous symbols and dingbats (✓ ✗ ★ ⚠).
- **ASCII art:** box drawing and block elements, Braille patterns (dot plots and sparklines),
  and the legacy-computing sextants.

That is 3930 characters and 4885 glyphs, about 0.4 MB per weight as TTF (5.8 MB before
subsetting).

**`transform_tables=set()` is required.** It writes the WOFF2 null transform, which the
crate's decoder (`src/woff2.rs`) reads. The default glyf transform is about 15 % smaller,
but it needs glyph reconstruction, so the decoder refuses it with an error. fontdb reads
only TTF/OTF, so the fonts are decoded once, the first time an annotation is drawn.

It is every generic family. Characters outside the subset, and families an overlay names
explicitly, fall back to the system's fonts. (DejaVu Sans, 1.47 MB, was bundled before this
font and is no longer.)
