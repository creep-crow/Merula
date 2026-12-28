# Merula spatial audio observatory and configuration
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

In the Merula tray menu, choose [Open Web UI](http://127.0.0.1:8867/) to inspect
a session or [Configuration](http://127.0.0.1:8867/configuration.html) to
edit settings. Both pages run on the local Zig web host. Use Merula to start
and stop audio sessions.

The host selects English or Simplified Chinese at startup. Both pages remember
the theme locally. On narrow screens, open **More options** for secondary
commands. Device names, paths and JSON keep their original text.
The [local fonts](assets/README.md#merula-artwork-and-local-type) keep the
wordmark, bilingual headings and text separate from fixed-width readings.
All five typefaces ship with the application.

## Preview without audio

From the repository root, run the static server and open
[the demo](http://127.0.0.1:8870/?demo=1). Stop it with Ctrl+C.

```powershell
python modules/visualization-frontend/serve.py
```

The English preview serves the working tree over HTTP on port 8870 by default
without an npm install (avoiding the Zig control service on port 8865; pass
`--port` to override). It has no configuration API, so **Configuration** shows
a connection prompt. The [product build](../../docs/build.md) stages its web
files under `web/` in the product build output.

## Choose a data source

The default page opens **Navigation** and tries the last telemetry endpoint,
initially `ws://127.0.0.1:8866/v1/telemetry`. If the service is offline,
choose **Switch to demo** or **Retry now**. Open **Data source** to change
the address, stop retries, disconnect or return to live telemetry. Escape
closes the drawer and returns focus to its trigger.

- For [live telemetry](../../docs/telemetry-visualization.md), the client
  reads `/v1/capabilities` and the first route's layout, then subscribes
  over WebSocket. It requests full-band data, prefers 10 Hz and waits for
  `negotiated` before accepting snapshots. The service must allow the page
  origin. Retries pause after five unsuccessful attempts. A snapshot becomes
  stale after 1.5 seconds without an update.
- Use `/?demo=1` or `/#demo` for simulation. Choose a motion scenario in
  **Data source** or open `/?demo=1&mode=spectrum` for channel energy.
- Choose **Import contract JSON** to load one or more `layout`, `snapshot` or
  `history` files, up to 2 MiB each. A layout alone updates the reference
  layout. A snapshot or history switches to the imported data. Try
  `layout.json` and `live-six-axis.json` from the
  [contract fixtures](../../contracts/visualization/v0/fixtures). The browser
  checks the [schema](../../contracts/visualization/v0/schema.json), object
  identities, sample ranges, levels and coverage.

### Recorded replay

Place a prepared Wwise replay in `build/wwise-visualization-replay/` with
`manifest.json`, `layout.json` and numbered chunks starting at `chunk-000.json`.
The host serves them under `/replay/`. Choose **Load Wwise 1-minute recording**
in **Data source** or open `/?replay=wwise-minute`. The player displays the
offline render silently at 10 Hz and caches up to three one-second chunks.

Use **Pause replay**, **Restart** and the timeline to control the recording
clock. **Pause view** freezes the displayed frame independently while the
source continues. Hiding the tab suspends drawing and demo updates, and
pauses a playing recording until the tab is visible again.

For optional speech-activity labels, [probe-voice.py](probe-voice.py) reads
`work/wwise-minute/sources/Slot*.wav` and the one-minute manifest. It needs
FFmpeg on PATH and NumPy, ONNX Runtime and Silero VAD 6.2.1 under
`build/voice-vad-deps`. The `&voice=probe` option loads the resulting
`voice-candidates.json`. These labels indicate possible speech activity only.

## Inspect the sound field

**Navigation** shows listener-relative objects from `decoded-input`. The
reference ring marks azimuth, and drop lines connect elevated sources to the
grid. The 3D view compresses radii. Open **Source details** for raw coordinates
and metadata. Motion estimates describe common movement among sources.
Use `?navigation=off` for the baseline view without automatic heading.

On WebGL2, clouds and filaments trace sustained energy. The display shows
up to six strong onset rings plus one near the listener. These visual cues
leave the source data unchanged. See [transient selection](transient-visual.js)
and [weak sources](weak-field.js) for the thresholds.

**Spectrum** maps full-band `render-ready` energy onto the ideal speaker
directions for the matching route and layout revision. LFE has its own meter
and no direction. Check the meters and coverage when the layout is unknown.
These views cannot establish room sound pressure, physical distance or
successful playback at the device.

| Control | Action |
| --- | --- |
| Stage | Drag or use arrows to rotate. Shift increases the arrow step. Scroll or press `+` / `-` to zoom. |
| Navigation views | Choose Angled, Front, Top or Left. **Save angled view** sets the reset target. Double-click the stage or press `R` or `0` to reset. |
| Pause view | Space freezes the view for rotation and inspection. Reception and clip detection continue. Press Space again for the latest frame. |
| Selection | Click a source, speaker or meter, or use the inspector selector. Escape on the stage cancels a drag or clears selection. |
| Azimuth plane | Click a point or focus the plot and use arrows to browse. Enter advances to the next target. Escape clears selection. |

On the azimuth plane, forward is up and positive angles point right. The outer
ring is the horizon. Increasing absolute elevation moves points inward.
A vertical source has no azimuth. Missing and zero vectors have no bearing,
so the selector can list more objects than the plot shows.

Single-key zoom, reset and pause commands require stage focus and can be
disabled under **Data source**. Arrow rotation remains available. The stage
draws at up to 30 fps with a simplified Canvas 2D projection when WebGL2 is
unavailable. **Reduce motion** and the system motion preference suppress
transient animation while keeping meters and clip indicators active.

### Channel energy

The meter bank follows the channel layout. A 7.1.4 output has 12 lanes that
wrap on smaller screens. RMS bars span −60 to 0 dBFS with a 12 ms attack and
280 ms release. Each peak line holds for 800 ms, then falls at 18 dB/s.
Select a lane for sample peak, held peak and clip details.

A sample peak at or above full scale latches **CLIP**. **Clear clip**
resets live peak holds and clip counts. **10 min** and **1 hour** show
windowed channel data and coverage, with clearing disabled. The live source
supplies history, the demo uses fixed fixtures, and replay reads
`history-600.json` and `history-3600.json`. Imported history enables only its
matching window. Choose **Live** to return to the current snapshot.

## Configure playback

The web host reads and validates settings through `/api/web/` and checks
revisions on writes. Playback defaults to `%LOCALAPPDATA%/Merula/playback.json`.
Session details show the endpoint, configuration path and revision. See the
[playback schema](../zig-scheduler/playback.schema.json) for supported fields.

- With a new playback file, select **Choose an output before saving** to
  configure an ASIO driver or pick another output backend.
- On a wide desktop, the section list follows the editor. Pick a speaker on
  the map or focus the plot, move with the arrow keys and press Enter to
  jump to its calibration row. Squares mark bed channels and triangles mark
  height channels. LFE sits outside the plot. The map follows the draft
  layout, so it can differ from the active session. Selecting a position
  leaves audio unchanged.
- Select ASIO, AoIP or WASAPI under **Output backend**. Changing the speaker
  layout migrates calibration and wiring by speaker identity. Device channel
  numbers start at 1 in the form and 0 in JSON.
- Drag a number right or up to increase it after a 3 px threshold. Hold Shift
  for fine adjustment. Use Up and Down to step, Page Up and Page Down for
  larger changes, or double-click to reset. Enter or leaving the field commits
  valid input. Escape or an invalid entry restores the previous value.
- In **Parametric EQ**, choose Global or a channel. The solid curve includes
  preamp, global bands and any selected channel bands. The dashed curve
  isolates the channel. Hover to inspect the response or focus the graph
  and press Left or Right. Drag a handle or use Left and Right for frequency
  and Up and Down for adjustable gain. Expand the band table to edit Q.
  Choose Auto, ±12 dB or ±24 dB. REW and Equalizer APO text import is
  available. LSAC uses its own filters in place of the FIR convolution editor.
- In **Channel calibration**, set trim in dB or linear gain and delay in ms,
  metres, centimetres or frames. Distance uses 343 m/s and rounds to whole
  frames. Drag along an S or M column to apply the first button's target
  state across rows. Solo is session-only. Mute and polarity (Ø) persist
  with saved settings. Toggle polarity one row at a time.
- **Speaker tests produce audio.** In an active session with DSP bypass off,
  choose pink noise, white noise or a sine wave. Start at a low level and
  select **Test** on the intended row. Use **Stop** and check the status,
  even if Solo or Mute makes that channel silent.
- Open **Manage presets** to import or export JSON. Use **A/B**
  to switch back to the previously activated preset. When editing the full
  playback or backend JSON, choose **Apply JSON to form** before saving.

**Save & apply live** writes compatible DSP changes and requests a running
session update. Check the result and revision for confirmation. Without a
session, the saved settings apply at the next start. For structural changes,
choose **Save only** and restart the session in Merula. **Backend defaults**
require a backend restart. Ctrl+S or Cmd+S uses live apply when available
and otherwise saves the file. **Reload file** reads the stored revision.

## Checks

Run from the repository root with Node.js 22. The offline tests use contract
fixtures, simulated browser APIs and DOM controls. They require no audio device.

```powershell
npm --prefix modules/visualization-frontend run test:offline
```

The separate `npm --prefix modules/visualization-frontend run test:spatial-pattern`
check requires the original one-minute Wwise replay. It verifies specific
object slots in the final frame.

For a browser check, test both themes and languages at widths of 320, 375,
390, 768, 1024 and 1440 px. Check the disconnected state, keyboard focus,
demo selection, pause, history and reduced motion. Use the Zig web host for
the configuration editor. Verify numeric cancellation, EQ handles, calibration
and the distinction between live and restart-required changes.
