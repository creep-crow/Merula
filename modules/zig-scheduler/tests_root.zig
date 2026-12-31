// Unified Zig scheduler unit test entry point.
// Imports every standalone scheduler test module so `zig test` compiles,
// links, and deduplicates all unit tests in a single invocation.
comptime {
    _ = @import("native.zig");
    _ = @import("stop_proof.zig");
    _ = @import("json_value.zig");
    _ = @import("common.zig");
    _ = @import("fault.zig");
    _ = @import("host.zig");
    _ = @import("tracker.zig");
    _ = @import("tracker_protocols.zig");
    _ = @import("tracker_midi.zig");
    _ = @import("phase2_native_tests.zig");
    _ = @import("tracker_bridge_tests.zig");
    _ = @import("profile_reload.zig");
    _ = @import("profile_worker.zig");
    _ = @import("routing.zig");
    _ = @import("presets.zig");
    _ = @import("http_request.zig");
    _ = @import("host_teardown.zig");
    _ = @import("control.zig");
    _ = @import("backend.zig");
    _ = @import("endpoint_retirement.zig");
    _ = @import("output_control_tests.zig");
    _ = @import("output_processing_config_tests.zig");
    _ = @import("aoip_config_tests.zig");
    _ = @import("aoip_resident.zig");
    _ = @import("output_stream_tests.zig");
    _ = @import("output_layout_tests.zig");
    _ = @import("pcm_capture_tests.zig");
    _ = @import("desktop_playback_tests.zig");
    _ = @import("profile_refresh_tests.zig");
    _ = @import("profile_cli_tests.zig");
    _ = @import("media_foundation.zig");
    _ = @import("module_guard.zig");
    _ = @import("pcm_window_identity.zig");
    _ = @import("primary_election.zig");
    _ = @import("signal_levels.zig");
    _ = @import("sofa_library_web.zig");
    _ = @import("validate_binaural.zig");
    _ = @import("hptf_loader.zig");
    _ = @import("lsac_filter.zig");
    _ = @import("web_host.zig");
}
