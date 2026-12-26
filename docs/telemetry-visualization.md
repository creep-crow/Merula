# Telemetry and web visualization
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

The Zig control service listens on port 8865 by default. The Python telemetry
service uses port 8866. The Zig web host serves the visualization and
configuration UI on port 8867. The frontend displays object positions,
channel activity and session status.

Build the frontend together with the product. The staged assets are under
`build/nsp-product/web`. Launch the session through FSA and open its web
interface. See the [scheduler guide](scheduler.md) for playback settings
and the [build guide](build.md) for dependencies.
