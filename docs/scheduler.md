# FSA and playback configuration
<!-- Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md. -->

Open `build/fsa-integration/bin/Merula.exe` from the trusted installation
described in the [build guide](build.md). In the tray, choose **Configuration**
and save an output device. Choose **Merula** in the tray to start the session.
The tray starts the Zig backend on demand. The web console can be available
while audio is idle. Playback settings default to
`%LOCALAPPDATA%/Merula/playback.json`.

Use the [playback schema](../modules/zig-scheduler/playback.schema.json)
and the [playback example](../modules/zig-scheduler/playback.example.json)
for field names and values. The
[WASAPI example](../modules/zig-scheduler/playback.wasapi.example.json)
illustrates the stereo output path. Apply backend changes by restarting the
corresponding session. Browser identity is optional and uses Node.js at
runtime. See the [project README](../README.md#optional-nodejs-runtime).


FSA handles runtime control. Saving web settings leaves a running session
in place. Ordinary session changes apply on the next start. Restart
FSA for resident AoIP configuration/layout changes.

If preflight reports missing files, check the complete Windows package and
install permissions. Session setup requires `modules/zig-scheduler/Run-GameTelemetry.ps1`.
Recovery uses `tools/zig-scheduler/Confirm-EndpointRestore.ps1` and
`modules/pipeline-init/Spatial-Format.ps1`. Keep their relative paths intact.
The controller checks the launch script before committing a new session.
Only a synchronous failure to create the child permits rollback of that intent.
A zero PID in an old record is insufficient evidence to clear a lock.

On a locked or unfinished session, use the same Merula tray entry to request stop
and verification. A successful cleanup allows the next click to start. The
online controller may also recover an old session during status checks. See
the [user guide](user-guide.md) for startup and recovery, and
[capture compatibility](capture-compatibility.md) for layout status/import.
