# Merula user guide
<!-- Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md. -->

[中文用户手册](user-guide.zh-CN.md)

## First use

Follow the [build guide](build.md) and start `build/fsa-integration/bin/Merula.exe`. Open Configuration from the tray menu. The legacy NSP installer is for a different product. Use a separate directory and stop competing audio sessions before taking over a Windows endpoint.

1. Check the Windows default playback device and spatial mode.
2. In **First-run setup**, choose the output backend and device. For headphones, follow the [stereo setup](#headphones) below. For speakers, choose the ASIO driver and channel routing or set the AoIP interface, clock and receiver subscriptions. ROAR and LIRA on WASAPI require a distinct stereo endpoint and an LSAC matrix.
3. Choose **Save output** and confirm the output backend and device. Start a session at low volume. Check each output channel before importing EQ or applying convolution. Check the active revision after switching presets.

## Headphones

1. Save your speaker calibration as a preset. In **Output & Device**, select WASAPI or ASIO, then choose **Binaural headphones**. Keep the WASAPI output separate from the capture endpoint. Disable Windows spatial sound and other headphone virtualization on the playback endpoint to avoid processing the scene twice.
2. Keep the 7.1.4 core layout. Merula also accepts extended native bed positions and objects. Check the L/R output mapping and apply headphone EQ to those two channels. Binaural rendering cannot be combined with AoIP or LSAC.
3. Start with **Hybrid spatial**, the built-in SADIE II H7 profile, BiMagLS, third order and 16 direct objects. H7 is a measured human profile. Localization varies by listener.

### Listening modes and files

| Listening mode | Setup |
| --- | --- |
| Hybrid spatial | For a personal measurement, select **Custom SOFA**. Supply a two-ear `SimpleFreeFieldHRIR` file at 8–192 kHz, specified in whole hertz. Merula converts it to 48 kHz on load. BiMagLS or MagLS-PC decodes the bed and objects beyond the direct limit. |
| Reference crossfeed | Use this stereo reference to check the left/right balance. |
| Measured room | Choose a `SingleRoomMIMOSRIR` room SOFA, a 16-channel Impulcifer WAV or a 14-channel HeSuVi WAV. The original four-channel 48 kHz matrix supports up to 65,536 frames in LL, LR, RL, RR order. The first letter is the input speaker and the second is the receiving ear. |

Use absolute paths to local files of at most 128 MiB each. An invalid file prevents startup. During playback, select a new head or room profile path, click **Apply Live** and wait for confirmation. If preparation fails, the current profiles remain active. To replace a file in place, save a new copy and select its new path. Restart playback after switching decoders.

Multichannel WAV files need the indicated channel order and 32-bit float or signed PCM samples. Leave the decay limit blank to retain the measured decay. A shorter time in seconds shortens a tail with a reliable decay estimate. Leave this field blank for four-channel matrices. Avoid loading the same room again in output convolution.

During playback, you can switch between prepared modes and adjust room level (0–1), midband RT60 (0.1–0.8 s), LFE gain (−24 to 10 dB), **Front protection (dB)** (0–24 dB, default 3 dB), **Room dimensions (m)** (Width, Depth and Height, 2.5–12 m per axis, total volume 30–250 m³, default 4.2 × 5 × 2.8 m), head radius (70–110 mm), the direct object limit (0–64), Ambisonic order (3 or 4) and near-field compensation (DVF). Front protection and virtual room dimensions appear in **Hybrid spatial** mode and apply live without restarting playback. In hybrid mode, DVF affects direct objects closer than 1 m. When the head radius remains at its nominal default, DVF uses the measured ear spacing from the active SOFA when available. A non-default head radius is an explicit override.

If a source below you changes tone during a handoff and you have CPU headroom, compare third and fourth order on the same passage. Fourth order often preserves more directional detail, though the balance between ears can get worse in some directions. Return to third order if playback breaks up. Headphone EQ affects every direction and cannot correct an isolated directional difference.

### Head tracking and Windows spatial sound

Tracking is off by default. In **Head tracking (restart required)**, pick a **Tracker source** first (this checks **Enable head tracking** automatically), configure its settings, save and restart playback. Face the screen, wait for a fresh sample and choose **Recenter now** or press `Ctrl+Alt+H` on the Configuration page or in the Observatory **Signal path** panel while head tracking is active. After 100 ms without a sample the renderer eases toward neutral. It smoothly reacquires the pose when reports resume.

| Source | Setup |
|---|---|
| OpenTrack | Choose **OpenTrack · 127.0.0.1:4242** and send six little-endian doubles to `127.0.0.1:4242` in centimetres and degrees. Use the **Reverse rotation** dropdown to invert Yaw, Pitch, Roll, or a combination of axes if any direction is reversed. |
| CCTrack | Choose **CCTrack · USB-CDC** and enter the COM port number, such as 5 for COM5. Keep the factory conjugated quaternion output. Merula discards stale startup packets. |
| Supperware MIDI | Choose **Supperware · USB-MIDI**, click **List inputs**, and pick a device from **MIDI inputs** (or choose **Custom device ID…** to paste an ID from `merula-scheduler.exe list-tracker-midi`). Enable quaternion output on the tracker. Listing inputs leaves devices closed and unchanged. |
| Bridgehead OSC | Choose **Supperware Bridgehead · OSC** and match the local UDP port and OSC address to the [Bridgehead profile](https://supperware.net/headtracker/profile-txt/). Send four floats in `qw,qx,qy,qz` order in one message. Profiles that send four separate messages are incompatible. |

With WASAPI shared output, the configuration page and tray warn if Windows Sonic, Dolby Atmos or DTS is also processing the selected output. The warning names the active format. Turn off Windows spatial sound on that endpoint, or select exclusive mode in Merula, save and restart. Check the endpoint manually if the format is unknown or unavailable. Merula leaves Windows settings unchanged.

### Device sample rate

Rendering, EQ, delay and recording stay at 48 kHz. For ASIO or WASAPI exclusive, choose a rate the device supports from 44.1, 48, 88.2, 96, 176.4 or 192 kHz. For WASAPI shared, **Follow Windows mix rate** saves `48000` and follows the endpoint's stereo mix across those six rates. If you specify any explicit non-automatic rate, the Windows mix rate must match.

After startup or recovery, compare **Device request** with **Reported device rate** in **Signal path**. Saving checks the configuration. The driver confirms the rate when the device opens.

### SOFA libraries and catalog downloads

In Configuration under **Head and room profiles**, use the **SOFA libraries** panel to scan local folders of `.sofa` files into `%LOCALAPPDATA%\Merula\sofa-libraries.json` (up to 256 entries across `listener`, `reference-5128`, `reference-711`, `room`, `simulation`, and `unknown` roles) for quick-pick selection. To fetch external datasets without bundling third-party files in Merula, expand **Download extended SOFA libraries (optional)**, review and acknowledge the upstream license terms, optionally choose a destination folder and automatic library scan, and click **Download selected libraries**. Library scans and downloads update immediately; switching to a newly selected head or room profile applies live with **Apply Live**.

### Blind ear-selection wizard

From the **SOFA libraries** panel, click **Start blind ear-selection wizard** to open the **Blind ear-selection wizard** and audition candidate SOFA profiles in blind A/B rounds. Choose the round count (default 7), select **Built-in spatial audition (WAV)** or **Live session A/B preview**, and optionally enable **Lock active headphone calibration** to keep headphone EQ fixed during testing. Use `1`/`A`, `2`/`B`, and `Space` to play options (`Esc` cancels). Applying the winning profile updates `binaural.sofaFile` and applies live with **Apply Live**.

### Headphone calibration and FR curve compiler

Under **Headphone calibration** (`outputProcessing.headphoneCalibration`), set the calibration **Headphone calibration source** (`bypass`, `model-5128`, or `personal`), FIR `.wav` file, SHA-256 digest, and **Compensation policy** (`auto`, `bypass-on-brir`, or `force-apply`). To build a calibration FIR from measured headphone frequency response (`.csv` or `.txt`, up to 512 KiB per file and 1 MiB combined), open **FR curve to calibration FIR**, load a primary/left FR file (plus an optional right-ear or custom target file), pick a curve mode, FIR tap count (default 2048), and **Speaker target preset** (**Flat** 0/0 dB—recommended with Mode 2 room coupling/preference tilt or Mode 3 BRIR—**Studio nearfield monitor**, **Domestic listening-room speaker**, **Cinema / Atmos room speaker**, or **Custom speaker target**), then click **Compile FR to calibration FIR**. Compilation populates the L/R calibration FIR and digest, and saving with **Apply Live** stages the calibration in the running session without restarting playback.

When **Headphone calibration source** is set to `personal`, expand **Personal L1 5-reseating compiler** to compile a personal HpTF calibration filter from repeated reseating measurements. Enter up to 5 measurement paths per ear (**Left measurements** and **Right measurements**, with at least one left and one right `.csv`, `.txt`, or `.wav` file), choose a **Sensitivity** preset (**Conservative**, **Nominal**, or **Sensitive**), and click **Compile Personal L1 FIR**. When compilation succeeds, the status line reports the left/right seal-leak status, leave-one-out (LOO) RMS error (dB), and gain range (dB), and automatically populates the `personal` calibration fields (`source`, `firFile`, and `digest`); save with **Apply Live** to stage the compiled filter in the running session.

### Mode 2 room coupling and preference tilt

In **Hybrid spatial** mode, adjust **Room low-end coupling & wet DI (0–1)** (`binaural.drrFrComp`, 0–1, default 0) to apply loudspeaker directivity `DI(f)` strictly to room reflections (wet path only) and compute sub-Schroeder (<200 Hz) low-end room coupling from room dimensions, RT60, room level, and front protection while keeping direct sound flat (0 dB) above 500 Hz. Use **Monitor preference tilt (dB/oct)** (`binaural.preferenceTiltDbPerOct`, −1.2 to +0.6 dB/oct, default 0, 1 kHz pivot) for optional subjective broadband tonal balance. Both controls apply only in Hybrid spatial mode, bypass LFE and measured BRIR, and take effect live with **Apply Live** without restarting playback.

### Low-latency scheduling

In **Hybrid spatial** mode, expand **Acoustic geometry** and set **Low-latency mode** (`binaural.lowLatencyMode`) to **Automatic** (`auto`, default), **Standard** (`standard`), or **Just in time** (`jit`). Selecting `jit` requires head tracking to be enabled (`headTracking.enabled: true`); renderer DSP, BRIR, HpTF, and recording stay on the 48 kHz source timeline. Changing `lowLatencyMode` applies live with **Apply Live** when head tracking is already active, while enabling head tracking for `jit` requires saving and restarting playback.

### Observatory Binaspect panel

When binaural telemetry is active in Observatory (`http://127.0.0.1:8867/#live`), expand **Binaspect** in the side inspector to inspect live binaural diagnostics. The panel reports the active tap point (**Binaural output (pre-HpTF)**, **Post-HpTF calibration**, **Pre-binaural input**, **Post-binaural stage**, **Pre-HpTF stage**, **Post-output processing**, **Render-ready output**, **Device output**, or **Analysis output**), headphone calibration status (source, compensation policy, and active/inactive state), gate validity ratio, direct head-tracking pose status, low/high-band interaural correlation, spectral entropy, peak width, HOA input and IAMF ingress status, and ITD/ILR histograms. Binaspect is a live read-only telemetry view and updates automatically without restarting playback.

See the [renderer guide](../modules/binaural-renderer/README.md) and [measurement limits](binaural/VALIDATION.md) for profile formats and handoff tests.

## Tray and browser

Find Merula in the taskbar notification area; expand the hidden-icons arrow when
needed. Left-click or right-click opens the tray menu immediately. Select
**Open Web UI** or **Configuration** to start the local web host (if needed),
wait until it is listening, and open the target page in your default browser.
You can also launch them from a terminal or shortcut with `--web-ui` or
`--config`.

- Home: `http://127.0.0.1:8867/`.
- Configuration: `http://127.0.0.1:8867/configuration.html`.
- Live data: `http://127.0.0.1:8867/#live`.

Merula controls audio sessions; browser controls operate configuration and
visualization.

## Start and stop

1. Select Merula in the tray menu and wait for startup.
2. Play audio using the selected Windows capture endpoint.
3. Open Configuration and check the current status, endpoint and configuration.
4. Select Data source > Connect with `ws://127.0.0.1:8866/v1/telemetry`, or open
   the live-data address. Inspect input, output and channel meters.
5. Check positions and volume at the intended speakers, headphones or receiver.

Select Stop Merula to stop audio. Select Exit to close Merula and finish cleanup.
Pause, camera reset and data-source controls operate the picture and displayed
data.

Advanced > Start with Windows launches Merula at login; use Merula to begin a session.
Auto switch uses application rules, maintained through capture/edit/reload rules.
Stereo/5.1/7.1/Sonic/Atmos/DTS entries select Windows endpoint modes.
Advanced > View log opens Merula logs.

## Playback configuration

Open Configuration > Playback and DSP. Keep prepared module paths and
adjust your devices and wiring.

| Node | Settings |
| --- | --- |
| Renderer/output | Choose the driver or endpoint, layout and sample rate. Start with ROAR OLR for speakers or Binaural headphones for stereo headphones. |
| ASIO routing | Match speaker names to physical outputs, starting at 1, and check the routing preview. |
| AoIP | Sending-interface IPv4, device name, PTP master and receiver subscriptions. Start with the generated identity, TX latency and buffers. |
| LSAC | ROAR and LIRA on WASAPI require a 48 kHz 7.1.4-to-stereo matrix (`.nbf`). Choose **Use built-in stereo downmix**, save and restart the session, or supply your own matrix. A reverb WAV is incompatible. |
| PCM | **Unified spatial + regular PCM input** follows the Merula session endpoint. The form sets `sourceStream` to `0` and disables separate PCM routing. |
| Joint upmix | Use the 7.1.4 core layout with ROAR or binaural rendering. Select unified input and enable regular PCM capture. Set absolute paths to the Joint DLL, model and FreeSurround DLL. Disable upmix to reduce CPU load. |
| Media Foundation | Enable Apple Music / Films & TV adaptation, then open the corresponding player. |
| Common DSP | Master volume, per-channel trim, delay and limiter. The form shows gain in dB (0 dB for unity, −∞ for mute) and delay in milliseconds. You can switch to linear gain and source frames. At 48 kHz, 1 ms equals 48 frames. Bypass skips this group. |
| Diagnostics | Enable recording, statistics or snapshots for troubleshooting and check disk space. |
| Backend defaults | Set startup defaults and restart the corresponding backend service. |

The built-in mix uses conservative gain for stereo checks. It provides no device calibration or headphone spatial cues. For spatial listening on headphones, select **Binaural headphones**. ROAR and binaural rendering support unified input. LIRA requires a fixed source stream.

The save button changes with the session and your edits.

- **Apply Live** saves `playback.json` and submits compatible changes to the running session. These include common DSP, channel calibration and the live headphone controls above. Wait for confirmation and check the active revision.
- **Save for Next Restart** appears when no session is active or when any change needs a restart. Start a new session after changing renderer, layout, routing, sample rate, capture, upmix, decoder or tracker settings.
- Settings that require a restart take effect on the next session start. If you change the resident AoIP configuration or layout, restart Merula (FSA) before starting the session. After saving backend defaults, restart the corresponding backend service.

For a revision conflict, reload, reapply edits and save. Apply advanced JSON to
the form before saving. Use Merula for start/stop, endpoint modes and emergency stop.

### Balancing stereo with Atmos

With ordinary PCM capture enabled, adjust Original stereo PCM gain beside master volume. Save to apply it live. The range is −60 to 0 dB with a default of 0 dB. If stereo sounds louder, try −6 dB and adjust by ear. This trim precedes mixing and upmixing. It leaves master volume and spatial objects rendered to headphones unchanged.

Check Detected PCM input in the session details. Padded stereo detection is on by default for common 5.1 and 7.1 streams carrying only front left and right. A surround intro can match temporarily. The first nonzero sample on any additional channel disqualifies that stream for the rest of its generation. Disable detection and restart the session for strict 2.0 matching.

Amber ≥0 marks floating-point peaks at or above full scale before master volume and limiting. Check the post-DSP sample peak, session maximum and over-range frame count in the signal path. Red indicates samples above 0 dBFS. This meter precedes device resampling and cannot establish intersample true peaks or analog distortion. Missing levels are left unavailable.

## Recovery and updates

If stereo works and Atmos goes silent, keep the session running and compare the Media Foundation state, PCM frames and received and written output frames before and after the switch. These totals should be read over time. A ready watcher only confirms controller startup. Static channels alone do not establish Atmos delivery. If the controller reports code 24, check installation and folder permissions. Keep runtime folders protected.

For silence, check the application output, capture endpoint, live meters,
volume and physical routing. For AoIP, check clock synchronization and receiver
subscriptions. For a browser connection failure, confirm Merula is running and
select **Open Web UI** or **Configuration** from the tray menu (or run Merula with
`--web-ui` / `--config`); check **Advanced > View log** if the web host reports
a startup or readiness error. For high upmix CPU load, switch upmix off, save and restart.

For an unfinished session or fault lock, select Stop Merula for stop and
verification, wait for cleanup, then start again. Online status checks also
handle recoverable old sessions. Advanced > Emergency stop Merula
runs teardown and recovery. After Windows updates, use capture-layout update or
import the matching layout.

Exit Merula and back up settings and presets before upgrading. Stage the new build separately and verify paths and output devices.

## Feedback

Settings and reports are under `%LOCALAPPDATA%/Merula`; the web form
shows the configuration path. Open logs through Advanced > View log.

Include version, Windows build, output path, capture endpoint, spatial mode,
operation time, status code and meter activity. Add driver details or inference
selection records for network or inference issues. AGENTS.md provides diagnostic
agents with version and log locations.
