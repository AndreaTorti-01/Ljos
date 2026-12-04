# Ljós

A lean, GPU-accelerated raw photo editor (Rust, wgpu, egui) modeled on Adobe Camera Raw's
pipeline and controls. Edits live in XMP sidecars next to the raw files.

```
ljos [files or folders...]          # open the editor
ljos render <raw> <out.jpg|tif|png> [--long N] [--quality Q] [--space srgb|p3|adobe|prophoto]
            [--settings file.json] [--set path=value ...] [--variants list.txt]
ljos settings                       # default settings as JSON
```

Keys: ←/→ previous/next photo, X mark rejected, Z fit/100 %, C crop tool, Esc leave tool.
Rejected photos are moved (with their sidecar) into a `Rejected` subfolder, never deleted.

Developer documentation: [CLAUDE.md](CLAUDE.md) and [docs/](docs/) (architecture, color and
tone, the film profile, testing, status).

## Third-party data and code

- **spektrafilm** by Andrea Volpato (GPLv3; profile data CC BY-SA 4.0): the Kodak Gold 200
  profile (`data/kodak_gold_200.lut.gz`) is baked from it by `tools/gen_gold200_lut.py`, and
  the grain and halation models of that profile are measured from it.
- **lensfun** database (CC BY-SA 3.0): `data/lensfun-db.xml.gz`.
- **Adobe DNG SDK** ACR3 default tone curve (`data/acr3_tone_curve.txt`), as distributed in
  RawTherapee (GPLv3).
- Raw decoding by rawler (LGPL-2.1), color management by moxcms, JPEG by mozjpeg.

## License

GPL-3.0-or-later (see `LICENSE`).
