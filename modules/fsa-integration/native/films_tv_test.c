// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
#define FSA_FILMS_TV_PORTABLE_ONLY
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "films_tv.h"

int main(void) {
    /* 1. Verify FNV-1a 64-bit mutex name matches films_tv_persistent.h::route_mutex. */
    wchar_t mutex_upper[128] = {0};
    wchar_t mutex_lower[128] = {0};
    films_tv_route_mutex(L"C:\\ProgramData\\Merula\\MftRuntime\\abc123\\merula-mft.ini", mutex_upper, 128);
    films_tv_route_mutex(L"c:\\programdata\\merula\\mftruntime\\abc123\\merula-mft.ini", mutex_lower, 128);
    assert(wcscmp(mutex_upper, mutex_lower) == 0);
    assert(wcsncmp(mutex_upper, L"Local\\Merula.FilmsTV.MFT.", 25) == 0);
    assert(wcslen(mutex_upper) == 25 + 16);

    /* 2. Startup triggers exactly one reconciliation cycle. */
    FSA_FilmsTvState state = {0};
    FSA_FilmsTvPlaybackMeta pb = {0};
    pb.found = 1;
    wcscpy(pb.path, L"C:\\Users\\alice\\AppData\\Local\\Merula\\playback.json");
    pb.write_time = 1000;
    pb.create_time = 900;
    pb.file_size = 128;

    assert(films_tv_evaluate_reconcile(&state, 1000, &pb, L"{0.0.0.00000000}.{ep-1}", 0) == 1);
    assert(state.initialized == 1);
    assert(state.launched == 1);

    /* Simulate watcher becoming active after initial reconciliation. */
    state.watching = 1;

    /* 3. 5-minute+ steady-state run (600 ticks @ 1s = 10 minutes) triggers 0 spawns. */
    int steady_spawns = 0;
    for (uint64_t t = 2000; t <= 602000; t += 1000) {
        steady_spawns += films_tv_evaluate_reconcile(&state, t, &pb, L"{0.0.0.00000000}.{ep-1}", 1);
    }
    assert(steady_spawns == 0);

    /* 4. Changing playback.json triggers exactly one reconciliation cycle. */
    pb.write_time = 2000;
    assert(films_tv_evaluate_reconcile(&state, 603000, &pb, L"{0.0.0.00000000}.{ep-1}", 1) == 1);
    assert(films_tv_evaluate_reconcile(&state, 604000, &pb, L"{0.0.0.00000000}.{ep-1}", 1) == 0);

    /* 5. Changing default audio endpoint triggers exactly one reconciliation cycle. */
    assert(films_tv_evaluate_reconcile(&state, 605000, &pb, L"{0.0.0.00000000}.{ep-2}", 1) == 1);
    assert(films_tv_evaluate_reconcile(&state, 606000, &pb, L"{0.0.0.00000000}.{ep-2}", 1) == 0);

    /* 6. Missing watcher mutex while watching triggers one reconciliation cycle. */
    assert(films_tv_evaluate_reconcile(&state, 607000, &pb, L"{0.0.0.00000000}.{ep-2}", 0) == 1);
    assert(state.watching == 0);

    /* 7. When disabled (watching == 0), missing watcher mutex triggers 0 spawns over 5+ minutes. */
    int disabled_spawns = 0;
    for (uint64_t t = 608000; t <= 968000; t += 1000) {
        disabled_spawns += films_tv_evaluate_reconcile(&state, t, &pb, L"{0.0.0.00000000}.{ep-2}", 0);
    }
    assert(disabled_spawns == 0);

    /* 8. Failed launch backoff retries once after 30s, not before. */
    state.retry_due = 970000 + FSA_FILMS_TV_RETRY_MS;
    assert(films_tv_evaluate_reconcile(&state, 999999, &pb, L"{0.0.0.00000000}.{ep-2}", 0) == 0);
    assert(films_tv_evaluate_reconcile(&state, 1000000, &pb, L"{0.0.0.00000000}.{ep-2}", 0) == 1);
    assert(state.retry_due == 0);

    printf("films_tv_test: PASS\n");
    return 0;
}
