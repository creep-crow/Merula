# Listener reference and stage projection
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

[`toilet-wire.js`](toilet-wire.js) keeps the legacy asset path. It builds the listener's circular head, short ear axis and directional vane procedurally. The vane points toward `−Z`, the front of the listener. The mesh exposes `listenerLines`, `listenerFaces`, `listenerConeFaces` and `listenerCore`. Covered edges dim according to projected triangles. With a stationary camera and listener, the renderer reuses its occlusion mask.

The ring spans `y = −0.377` to `−0.363` around the core at `[0, −0.37, 0]`. The default display offset of `+0.20` places the reference at `y = −0.17`. The view still restores `merula.defaultView` and `merula.listenerHeight`, including the old `toiletHeight` property and `merula.toiletHeight` key. These coordinates use relative visual units. Display offsets and inferred motion leave the audio origin and the underlying telemetry unchanged.

[`stage-overlay.js`](../stage-overlay.js) uses the WebGL camera projection for the calibrated direction ring, object dots, elevation guides and selection labels. A speaker with an elevated direction uses a triangle. Bed speakers use squares. LFE has no direction and stays in the channel bank. Object projections intersect the current reference grid along listener Y. With a narrow viewport or a shallow viewing angle, crowded labels yield to the source positions.

The oblique view restores the saved camera. Front, top and left views fit the available sources, speaker directions and listener. The annotation canvas accepts no input. Pointer hit tests on the underlying scene use the same projected coordinates, even when the display reserves extra space for the touch controls.

Before telemetry arrives, the instrument shows the loaded reference directions without assigning levels. After the first snapshot, speaker positions require a matching route and layout revision. Selecting a located source draws its signed bearing from the listener's forward axis. A source directly above or below the listener has no horizontal bearing.

When WebGL2 is unavailable, [`projected-canvas.js`](../projected-canvas.js) draws the same projected vertices on Canvas 2D. Camera controls, selection, channel samples and the spectrum keep working. The shader-based density field, cloud shading and weak-source filaments require WebGL2.

## Merula artwork and local type

The interface uses the project's `01-icon-master.svg` as [merula.svg](merula.svg) and `01-icon-micro-16px.svg` as [merula-micro.svg](merula-micro.svg). Both originate in `docs/assets/merula-art-review-01/`. Only whitespace was normalized in the frontend copies.

[fonts.css](../fonts.css) loads seven local WOFF2 files for the five families below. The [license page](../licenses.html) links directly to their copyright and license texts. The host needs no network font service.

| Family and role | Source | Packaged files in `fonts/` | Copyright and license |
| --- | --- | --- | --- |
| Sora 2.000, wordmark and headings | [@fontsource-variable/sora 6.0.0](https://registry.npmjs.org/@fontsource-variable/sora/-/sora-6.0.0.tgz) | `sora-latin.woff2` | [SIL OFL 1.1](fonts/sora-OFL.txt) |
| DM Sans 4.004, labels and body text | [@fontsource-variable/dm-sans 6.0.0](https://registry.npmjs.org/@fontsource-variable/dm-sans/-/dm-sans-6.0.0.tgz) | `dm-sans-latin.woff2`, `dm-sans-extra.woff2` | [SIL OFL 1.1](fonts/dm-sans-OFL.txt) |
| Geist Mono 1.701, measurements and units | [@fontsource-variable/geist-mono 6.0.0](https://registry.npmjs.org/@fontsource-variable/geist-mono/-/geist-mono-6.0.0.tgz) | `geist-mono-latin.woff2`, `geist-mono-extra.woff2` | [SIL OFL 1.1](fonts/geist-mono-OFL.txt) |
| Merula Han UI, Chinese labels and body text | [Noto Sans SC 2.004](https://github.com/google/fonts/tree/main/ofl/notosanssc) | `merula-han-ui.woff2` | [SIL OFL 1.1](fonts/merula-han-ui-OFL.txt) |
| Merula Han Motion, Chinese headings | [Smiley Sans (得意黑) 2.0.1](https://github.com/atelier-anchor/smiley-sans/releases/tag/v2.0.1) | `merula-han-motion.woff2` | [SIL OFL 1.1](fonts/merula-han-motion-OFL.txt) |

Each Fontsource file comes unchanged from `package/files/<family>-<subset>-wght-normal.woff2` in the corresponding archive. The Latin subsets contain U+2212 (minus). DM Sans and Geist Mono load their additional symbols, including U+221E (infinity), on demand. Local Arial and Consolas fallback metrics align text baselines and digit widths while the files load.

### Updating the Chinese subsets

After adding Chinese text to the interface, run the following from the repository root. [Build-UiFonts.py](../../../tools/Build-UiFonts.py) lists the pinned Python dependencies, upstream URLs, required input filenames and expected SHA-256 digests. Place the two original TTF fonts and their two OFL texts in a local directory. This example uses `work/ui-font-sources`.

```sh
python tools/Build-UiFonts.py --source work/ui-font-sources
```

The script verifies all four inputs and collects the Chinese characters and punctuation used in frontend source files. It renames the resulting subsets to Merula Han UI and Merula Han Motion, retains the original copyright and license records, and writes the WOFF2 files and their OFL texts to `assets/fonts/`. System fonts cover other characters in user-supplied text.
