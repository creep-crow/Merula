# Telemetry and web visualization
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

The Zig control service listens on port 8865 by default. The Python telemetry
service uses port 8866. The Zig web host serves the visualization and
configuration UI on port 8867, while the standalone static preview
(`modules/visualization-frontend/serve.py`) defaults to port 8870 so it does not
collide with the control service. The frontend displays object positions,
channel activity and session status.

Build the frontend from `modules/visualization-frontend` together with the
Merula product. Launch the session through Merula and open **Open Web UI** or
**Configuration** from the tray menu. See the [scheduler guide](scheduler.md)
for playback settings and the [build guide](build.md) for dependencies.
