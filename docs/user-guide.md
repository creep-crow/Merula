# Merula user guide
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

[中文用户手册](user-guide.zh-CN.md)

## First use

Follow the [build guide](build.md) and start `build/fsa-integration/bin/Merula.exe`. Open Configuration from the tray menu. The legacy NSP installer is for a different product. Use a separate directory and stop competing audio sessions before taking over a Windows endpoint.

1. Check the Windows default playback device and spatial mode.
2. Choose the ASIO driver and channel routing or set the AoIP interface, clock and receiver subscriptions. Experimental WASAPI/LSAC requires a distinct stereo output and a matched filter.
3. Start a session at low volume. Check each speaker before importing EQ or applying convolution. Check the active revision after switching presets.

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
5. Listen at the intended speakers or receiver and check positions and volume.

Select Stop Merula to stop audio. Select Exit to close Merula and finish cleanup.
Pause, camera reset and data-source controls operate the picture and displayed
data.

Advanced > Start with Windows launches Merula at login; use Merula to begin a session.
Auto switch uses application rules, maintained through capture/edit/reload rules.
Stereo/5.1/7.1/Sonic/Atmos/DTS entries select Windows endpoint modes.
Advanced > View log opens Merula logs.

## Playback configuration

Open Configuration > Playback and common DSP. Keep prepared module paths and
adjust your devices and wiring.

| Node | Settings |
| --- | --- |
| Renderer/output | Driver or endpoint, layout and sample rate. Start with the ROAR OLR preset. |
| ASIO routing | Match speaker names to physical outputs, starting at 1, and check the routing preview. |
| AoIP | Sending-interface IPv4, device name, PTP master and receiver subscriptions. Start with the generated identity, TX latency and buffers. |
| LSAC | Physical endpoint, matched filter and shared/exclusive mode. Start with shared mode and 7.1.4-to-stereo output. |
| PCM | Unified spatial/PCM input follows the Merula session endpoint. |
| Joint upmix | Enable PCM capture, unified input and ROAR OLR 7.1.4. Keep model and library paths. Switch upmix off to reduce CPU load. |
| Media Foundation | Enable Apple Music / Films & TV adaptation, then open the corresponding player. |
| Common DSP | Master volume, per-channel trim, delay and limiter. Defaults to dB gain (`0` dB = unity, `-inf` = mute) and ms delay (48 kHz; 1 ms = 48 frames), with toggles to switch to linear gain and source frames. Bypass skips this group. |
| Auto-switch rules | Configure fallback spatial profile, debounce interval, and per-application rules (`merula.ini`) with live reload—no manual INI editing required. |
| Diagnostics and paths | Inspect and copy canonical `%LOCALAPPDATA%\Merula` paths (`merula.ini`, `playback.json`, `merula.log`), and enable recording, statistics, or snapshots for troubleshooting. |
| Backend defaults | Set startup defaults and restart the corresponding backend service. |

Use the header **Start**, **Restart**, and **Stop** controls to manage the active playback session directly from the browser when connected to `Merula.exe`, and use the header **EN / 中文** toggle to switch language live (persisting `[Manager] Language` in `merula.ini` and updating tray labels immediately).

Select Save & Apply Live, Save & Restart, or Save Only:

1. Common DSP and Channel Calibration (bypass, master gain, per-channel trim, delay, and limiter): select **Save & Apply Live** to write `playback.json` and update the running session without restarting it. If no session is running, **Save & Apply Live** saves `playback.json` for the next session start.
2. Structural playback settings (renderer, layout, routing, sample rate, capture, or upmix): select **Save & Restart** (when a session is running) to save `playback.json` and restart the session in one step, or select **Save Only** and restart later.
3. Output backend or AoIP parameters: select **Save & Restart** or **Save Only**, then restart the session.
4. Backend startup defaults: select **Save Only** and restart the corresponding backend service.

For a revision conflict, reload, reapply edits and save. Apply advanced JSON to
the form before saving. System tray **Advanced > Emergency stop Merula** remains available at all times for forced teardown and recovery.

## Recovery and updates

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

Settings (`merula.ini`, `playback.json`), presets, and logs (`merula.log`) are stored under `%LOCALAPPDATA%\Merula` (on first launch, any legacy `merula.ini` beside `Merula.exe` is copied there automatically). The **Diagnostics and paths** section in the web form displays these paths with one-click copy, and **Advanced > View log** opens `merula.log` directly.

Include version, Windows build, output path, capture endpoint, spatial mode,
operation time, status code and meter activity. Add driver details or inference
selection records for network or inference issues. AGENTS.md provides diagnostic
agents with version and log locations.
