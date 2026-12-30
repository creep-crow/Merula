// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifdef _WIN32
#include "final_spatial_audio.c"
#else
#include "nsp_state.h"
#include "nsp_control.h"
#endif
#undef NDEBUG
#include <assert.h>
#include <stdio.h>

static int mock_http_calls=0;
static int mock_http_result=NSP_UNKNOWN;
static int mock_process_calls=0;
static int mock_process_result=NSP_UNKNOWN;

static int fake_http_status(void) {
    mock_http_calls++;
    return mock_http_result;
}
static int fake_process_control(const wchar_t *action) {
    assert(action && !wcscmp(action,L"status"));
    mock_process_calls++;
    return mock_process_result;
}
static void reset_mocks(int http_res,int proc_res) {
    mock_http_calls=0;
    mock_http_result=http_res;
    mock_process_calls=0;
    mock_process_result=proc_res;
}

static void test_parse_and_mapping(void) {
    unsigned short port=0;
    char token[64]={0};
    assert(nsp_parse_runtime_json("{\"pid\":1234,\"scheduler\":\"zig\",\"port\":8865,\"token\":\"abc123def\"}",&port,token,sizeof(token)));
    assert(port==8865 && !strcmp(token,"abc123def"));
    assert(!nsp_parse_runtime_json("{\"port\":0,\"token\":\"abc\"}",&port,token,sizeof(token)));
    assert(!nsp_parse_runtime_json("{\"port\":70000,\"token\":\"abc\"}",&port,token,sizeof(token)));
    assert(!nsp_parse_runtime_json("{\"port\":8865,\"token\":\"\"}",&port,token,sizeof(token)));
    assert(!nsp_parse_runtime_json("{\"port\":8865,\"token\":\"bad\\r\\nheader\"}",&port,token,sizeof(token)));
    assert(!nsp_parse_runtime_json("{\"nested\":{\"port\":8865,\"token\":\"abc\"}}",&port,token,sizeof(token)));

    const char *body=NULL;
    size_t body_len=0;
    const char *ok_body="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0}";
    char ok_resp[256];
    int ok_len=snprintf(
        ok_resp,sizeof(ok_resp),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n%s",
        strlen(ok_body),ok_body);
    assert(ok_len>0 && ok_len<(int)sizeof(ok_resp));
    assert(nsp_http_status_ok_body(ok_resp,(size_t)ok_len,&body,&body_len));
    assert(body_len==strlen(ok_body) && !memcmp(body,ok_body,body_len));
    assert(nsp_map_status_response(body,body_len,1000)==NSP_RUNNING);

    /* Non-200, missing Content-Length, Transfer-Encoding, Content-Encoding, duplicate Content-Length, truncated body, embedded NUL must fail. */
    const char *err_resp="HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\n{}";
    assert(!nsp_http_status_ok_body(err_resp,strlen(err_resp),&body,&body_len));
    const char *no_cl="HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0}";
    assert(!nsp_http_status_ok_body(no_cl,strlen(no_cl),&body,&body_len));
    const char *chunked="HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}";
    assert(!nsp_http_status_ok_body(chunked,strlen(chunked),&body,&body_len));
    const char *gzipped="HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 2\r\n\r\n{}";
    assert(!nsp_http_status_ok_body(gzipped,strlen(gzipped),&body,&body_len));
    const char *dup_cl="HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}";
    assert(!nsp_http_status_ok_body(dup_cl,strlen(dup_cl),&body,&body_len));
    /* Truncated HTTP body (fewer bytes than Content-Length) must be rejected. */
    assert(!nsp_http_status_ok_body(ok_resp,(size_t)(ok_len-1),&body,&body_len));
    /* Extra trailing bytes beyond Content-Length must be rejected. */
    char extra_resp[280];
    int extra_len=snprintf(extra_resp,sizeof(extra_resp),"%sX",ok_resp);
    assert(extra_len>0 && !nsp_http_status_ok_body(extra_resp,(size_t)extra_len,&body,&body_len));
    /* Embedded NUL inside HTTP response must be rejected. */
    char nul_resp[128];
    memcpy(nul_resp,"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{\0}",41);
    assert(!nsp_http_status_ok_body(nul_resp,41,&body,&body_len));

    /* Variable-sized response larger than 16 KiB succeeds when complete and fails when truncated at 16 KiB. */
    size_t pad_len=20000u;
    size_t big_cap=pad_len+512u;
    char *big_body=(char *)malloc(big_cap);
    char *big_resp=(char *)malloc(big_cap+256u);
    assert(big_body && big_resp);
    int prefix_len=snprintf(big_body,big_cap,"{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0,\"session\":{\"pad\":\"");
    assert(prefix_len>0);
    memset(big_body+prefix_len,'a',pad_len);
    int suffix_len=snprintf(big_body+prefix_len+pad_len,big_cap-(size_t)prefix_len-pad_len,"\"}}");
    assert(suffix_len>0);
    size_t big_body_len=(size_t)prefix_len+pad_len+(size_t)suffix_len;
    int big_resp_len=snprintf(
        big_resp,big_cap+256u,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %zu\r\n\r\n%s",
        big_body_len,big_body);
    assert(big_resp_len>16384);
    assert(nsp_http_status_ok_body(big_resp,(size_t)big_resp_len,&body,&body_len));
    assert(nsp_map_status_response(body,body_len,1000)==NSP_RUNNING);
    /* Simulated 16 KiB truncation must leave the result unknown. */
    assert(!nsp_http_status_ok_body(big_resp,16383u,&body,&body_len));
    assert(nsp_map_status_response(big_body,16000u,1000)==NSP_UNKNOWN);
    free(big_resp);
    free(big_body);

    /* Verified status proof & backend/hook agreement vs disagreement. */
    const char *run_ok="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0}";
    const char *idle_ok="{\"checkedAt\":1000,\"sessionState\":\"idle\",\"hookVerified\":true,\"observedCode\":10}";
    const char *stop_ok="{\"checkedAt\":1000,\"sessionState\":\"stopped\",\"hookVerified\":true,\"observedCode\":10}";
    const char *start_ok="{\"checkedAt\":1000,\"sessionState\":\"starting\",\"hookVerified\":true,\"observedCode\":11}";
    const char *stopping_ok="{\"checkedAt\":1000,\"sessionState\":\"stopping\",\"hookVerified\":true,\"observedCode\":11}";
    assert(nsp_map_status_response(run_ok,strlen(run_ok),1000)==NSP_RUNNING);
    assert(nsp_map_status_response(run_ok,strlen(run_ok),1005)==NSP_RUNNING);
    assert(nsp_map_status_response(idle_ok,strlen(idle_ok),1002)==NSP_STOPPED);
    assert(nsp_map_status_response(stop_ok,strlen(stop_ok),1002)==NSP_STOPPED);
    assert(nsp_map_status_response(start_ok,strlen(start_ok),1002)==NSP_BUSY);
    assert(nsp_map_status_response(stopping_ok,strlen(stopping_ok),1002)==NSP_BUSY);

    /* Disagreement between backend state and hook observation must fail closed to NSP_UNKNOWN. */
    const char *run_unverified="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":false,\"observedCode\":20}";
    const char *run_no_proof="{\"checkedAt\":1000,\"sessionState\":\"running\"}";
    const char *stop_hook_still_on="{\"checkedAt\":1000,\"sessionState\":\"stopped\",\"hookVerified\":false,\"observedCode\":20}";
    const char *stop_contradicts_code="{\"checkedAt\":1000,\"sessionState\":\"stopped\",\"hookVerified\":true,\"observedCode\":0}";
    const char *run_contradicts_code="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":10}";
    const char *faulted="{\"checkedAt\":1000,\"sessionState\":\"faulted\",\"hookVerified\":false,\"observedCode\":20}";
    const char *recovery="{\"checkedAt\":1000,\"sessionState\":\"recovery-required\",\"hookVerified\":false,\"observedCode\":20}";
    assert(nsp_map_status_response(run_unverified,strlen(run_unverified),1000)==NSP_UNKNOWN);
    assert(nsp_map_status_response(run_no_proof,strlen(run_no_proof),1000)==NSP_UNKNOWN);
    assert(nsp_map_status_response(stop_hook_still_on,strlen(stop_hook_still_on),1000)==NSP_UNKNOWN);
    assert(nsp_map_status_response(stop_contradicts_code,strlen(stop_contradicts_code),1000)==NSP_UNKNOWN);
    assert(nsp_map_status_response(run_contradicts_code,strlen(run_contradicts_code),1000)==NSP_UNKNOWN);
    assert(nsp_map_status_response(faulted,strlen(faulted),1002)==NSP_UNKNOWN);
    assert(nsp_map_status_response(recovery,strlen(recovery),1002)==NSP_UNKNOWN);

    /* Stale (> 5s), future-skewed, missing checkedAt, truncated JSON, or trailing garbage must fail closed. */
    assert(nsp_map_status_response(run_ok,strlen(run_ok),1006)==NSP_UNKNOWN);
    assert(nsp_map_status_response(run_ok,strlen(run_ok),999)==NSP_UNKNOWN);
    const char *no_checked="{\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0}";
    assert(nsp_map_status_response(no_checked,strlen(no_checked),1000)==NSP_UNKNOWN);
    const char *trunc_json="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0,\"session\":{\"id\":\"abc";
    assert(nsp_map_status_response(trunc_json,strlen(trunc_json),1000)==NSP_UNKNOWN);
    const char *trailing_json="{\"checkedAt\":1000,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0} trailing";
    assert(nsp_map_status_response(trailing_json,strlen(trailing_json),1000)==NSP_UNKNOWN);

    /* Nested keys inside session/config must not override top-level fields. */
    const char *nested="{\"session\":{\"sessionState\":\"running\",\"checkedAt\":1000,\"hookVerified\":true,\"observedCode\":0},\"checkedAt\":1000,\"sessionState\":\"stopped\",\"hookVerified\":true,\"observedCode\":10}";
    assert(nsp_map_status_response(nested,strlen(nested),1000)==NSP_STOPPED);

    /* Only the live session's binaural WASAPI sink can request a warning.
       The frontend is deliberately active even for the off control. */
    const char *modes[]={"WindowsSonic","DolbyAtmosForHeadphones","DTSHeadphoneX","DolbyAtmosForSpeakers",
                         "DolbyAtmosForHomeTheater","DTSXUltra","DTSXForHomeTheater","off","unknown","unavailable"};
    const NSP_SpatialFormat expected_formats[]={
        NSP_SPATIAL_FMT_WINDOWS_SONIC,NSP_SPATIAL_FMT_ATMOS_HEADPHONES,NSP_SPATIAL_FMT_DTS_HEADPHONES,
        NSP_SPATIAL_FMT_ATMOS_SPEAKERS,NSP_SPATIAL_FMT_ATMOS_HT,NSP_SPATIAL_FMT_DTS_ULTRA,
        NSP_SPATIAL_FMT_DTS_HT,NSP_SPATIAL_FMT_NONE,NSP_SPATIAL_FMT_NONE,NSP_SPATIAL_FMT_NONE};
    char endpoint[512];
    for(size_t i=0;i<sizeof(modes)/sizeof(*modes);i++){
        for(size_t j=0;j<i && i<7;j++)assert(expected_formats[i]!=expected_formats[j]);
        for(int shared=0;shared<=1;shared++){
            const int missing=!strcmp(modes[i],"unknown") || !strcmp(modes[i],"unavailable");
            const int risk=!missing && strcmp(modes[i],"off") && shared;
            int n=snprintf(endpoint,sizeof(endpoint),
                "{\"config\":{\"spatialFormat\":\"WindowsSonic\"},\"session\":{\"playback\":{\"renderer\":\"binaural\","
                "\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"%s\"}},"
                "\"spatialAudio\":{\"format\":\"%s\",\"doubleSpatialization\":%s}}}",
                shared?"shared":"exclusive",modes[i],risk?"true":"false");
            assert(n>0 && (size_t)n<sizeof(endpoint));
            NSP_SpatialFormat observed_format=NSP_SPATIAL_FMT_WINDOWS_SONIC;
            assert(nsp_spatial_observation(endpoint,&observed_format)==(missing?NSP_SPATIAL_MISSING:risk?NSP_SPATIAL_WARNING:NSP_SPATIAL_CLEAR));
            assert(observed_format==(risk?expected_formats[i]:NSP_SPATIAL_FMT_NONE));
            assert(nsp_spatial_observation(endpoint,NULL)==(missing?NSP_SPATIAL_MISSING:risk?NSP_SPATIAL_WARNING:NSP_SPATIAL_CLEAR));
        }
    }
    NSP_SpatialFormat fallback_format=NSP_SPATIAL_FMT_WINDOWS_SONIC;
    assert(nsp_spatial_observation(run_ok,&fallback_format)==NSP_SPATIAL_MISSING && fallback_format==NSP_SPATIAL_FMT_NONE);
    fallback_format=NSP_SPATIAL_FMT_WINDOWS_SONIC;
    assert(nsp_spatial_observation("{\"session\":{\"playback\":{\"renderer\":\"binaural\",\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"exclusive\"}},\"spatialAudio\":{\"format\":\"WindowsSonic\",\"doubleSpatialization\":true}}}",&fallback_format)==NSP_SPATIAL_MISSING && fallback_format==NSP_SPATIAL_FMT_NONE);
    fallback_format=NSP_SPATIAL_FMT_WINDOWS_SONIC;
    assert(nsp_spatial_observation("{\"session\":{\"playback\":{\"renderer\":\"roar\",\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"shared\"}},\"spatialAudio\":{\"format\":\"WindowsSonic\",\"doubleSpatialization\":true}}}",&fallback_format)==NSP_SPATIAL_MISSING && fallback_format==NSP_SPATIAL_FMT_NONE);

    /* Fault category extraction from structured fault payload. */
    char fault_cat[64]={0};
    const char *with_fault="{\"checkedAt\":1000,\"sessionState\":\"faulted\",\"fault\":{\"code\":\"HookActivationFailed\",\"category\":\"hook_activation\"}}";
    assert(nsp_extract_fault_category(with_fault,fault_cat,sizeof(fault_cat)));
    assert(!strcmp(fault_cat,"hook_activation"));
    assert(nsp_extract_fault_category("{\"fault\":{\"code\":\"LsacFilterInvalid\",\"category\":\"config_invalid\"}}",fault_cat,sizeof(fault_cat)));
    assert(!strcmp(fault_cat,"LsacFilterInvalid"));
    assert(nsp_extract_fault_category("{\"fault\":{\"code\":\"LsacFilterUnavailable\",\"category\":\"device_unavailable\"}}",fault_cat,sizeof(fault_cat)));
    assert(!strcmp(fault_cat,"device_unavailable"));
    assert(!nsp_extract_fault_category(run_ok,fault_cat,sizeof(fault_cat)));
    assert(fault_cat[0]==0);

    assert(nsp_blocks_rules(NSP_RUNNING));
    assert(nsp_blocks_rules(NSP_BUSY));
    assert(nsp_blocks_rules(NSP_UNKNOWN));
    assert(!nsp_blocks_rules(NSP_STOPPED));
    assert(nsp_verified(NSP_RUNNING,1,0));
    assert(!nsp_verified(NSP_UNKNOWN,1,0));
    assert(!nsp_verified(NSP_RUNNING,0,0));
    assert(!nsp_verified(NSP_RUNNING,1,1));

    /* Pre-start playback.json output readiness guard checks. */
    const char *empty_asio="{\"outputBackend\":\"asio\",\"driver\":\"\"}";
    const char *missing_driver="{\"outputBackend\":\"asio\"}";
    const char *prefix_only="{\"outputBackend\":\"asio\",\"driver\":\"asio:\"}";
    const char *valid_asio="{\"outputBackend\":\"asio\",\"driver\":\"asio:{fixture}\"}";
    const char *implicit_asio="{\"driver\":\"asio:ASIO4ALL\"}";
    const char *implicit_empty="{\"master\":1}";
    const char *valid_wasapi="{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"{0.0.0.00000000}.{1111}\"}}";
    const char *null_wasapi="{\"outputBackend\":\"wasapi\",\"wasapi\":null}";
    const char *valid_aoip="{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\"}}";
    const char *unknown_backend="{\"outputBackend\":\"jack\"}";
    assert(!nsp_playback_json_output_ready(empty_asio,strlen(empty_asio)));
    assert(!nsp_playback_json_output_ready(missing_driver,strlen(missing_driver)));
    assert(!nsp_playback_json_output_ready(prefix_only,strlen(prefix_only)));
    assert(nsp_playback_json_output_ready(valid_asio,strlen(valid_asio)));
    assert(nsp_playback_json_output_ready(implicit_asio,strlen(implicit_asio)));
    assert(!nsp_playback_json_output_ready(implicit_empty,strlen(implicit_empty)));
    assert(nsp_playback_json_output_ready(valid_wasapi,strlen(valid_wasapi)));
    assert(!nsp_playback_json_output_ready(null_wasapi,strlen(null_wasapi)));
    assert(nsp_playback_json_output_ready(valid_aoip,strlen(valid_aoip)));
    assert(!nsp_playback_json_output_ready(unknown_backend,strlen(unknown_backend)));
    assert(!nsp_playback_json_output_ready("{invalid",8));

    /* hook-status.ini handle-read parser tests */
    int ini_code=-1;
    uint64_t ini_checked=0;
    char ini_req[64]={0};
    assert(nsp_parse_hook_status_ini("[NSP]\r\nCode=10\r\nCheckedAt=1700000000\r\nRequestId=42-99\r\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    assert(ini_code==10 && ini_checked==1700000000ULL && !strcmp(ini_req,"42-99"));
    assert(nsp_parse_hook_status_ini("\xEF\xBB\xBF[nsp]\nCode = 0\nCheckedAt = 123\nRequestId = abc\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    assert(ini_code==0 && ini_checked==123ULL && !strcmp(ini_req,"abc"));
    assert(!nsp_parse_hook_status_ini("[OTHER]\nCode=10\nCheckedAt=123\nRequestId=abc\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    assert(!nsp_parse_hook_status_ini("[NSP]\nCode=999\nCheckedAt=123\nRequestId=abc\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    assert(!nsp_parse_hook_status_ini("[NSP]\nCode=10\nCheckedAt=bad\nRequestId=abc\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    assert(!nsp_parse_hook_status_ini("[NSP]\nCode=10\nCheckedAt=123\n",&ini_code,&ini_checked,ini_req,sizeof(ini_req)));
    char ini_fault_cat[64]={0};
    assert(nsp_parse_hook_status_ini_fault_category("[NSP]\r\nCode=20\r\nFaultCategory=hook_activation\r\n",ini_fault_cat,sizeof(ini_fault_cat)));
    assert(!strcmp(ini_fault_cat,"hook_activation"));
    assert(!nsp_parse_hook_status_ini_fault_category("[OTHER]\nFaultCategory=aoip_output\n",ini_fault_cat,sizeof(ini_fault_cat)));
    assert(!nsp_parse_hook_status_ini_fault_category("[NSP]\nCode=20\n",ini_fault_cat,sizeof(ini_fault_cat)));
    assert(nsp_parse_hook_status_ini_fault_category("[NSP]\nFaultCode=LsacFilterUnavailable\nFaultCategory=config_invalid\n",ini_fault_cat,sizeof(ini_fault_cat)));
    assert(!strcmp(ini_fault_cat,"LsacFilterUnavailable"));
    assert(nsp_parse_hook_status_ini_fault_category("[NSP]\nFaultCategory=config_invalid\n[OTHER]\nFaultCode=LsacFilterInvalid\n",ini_fault_cat,sizeof(ini_fault_cat)));
    assert(!strcmp(ini_fault_cat,"config_invalid"));
#ifdef _WIN32
    assert(nsp_fault_text_id(L"LsacFilterInvalid")==TXT_NSP_LSAC_INVALID);
    assert(nsp_fault_text_id(L"LsacFilterUnavailable")==TXT_NSP_LSAC_UNAVAILABLE);
    assert(wcsstr(fsa_text(FSA_ZH,TXT_NSP_LSAC_INVALID),L".nbf"));
    assert(wcsstr(fsa_text(FSA_EN,TXT_NSP_LSAC_UNAVAILABLE),L".nbf"));
#endif
}

static void test_dispatch_boundary(void) {
    /* 1. Unlocked + no session marker => idle shortcut (NSP_STOPPED), 0 HTTP calls, 0 process calls. */
    reset_mocks(NSP_RUNNING,NSP_UNKNOWN);
    assert(nsp_resolve_status(0,0,0,fake_http_status,fake_process_control)==NSP_STOPPED);
    assert(mock_http_calls==0 && mock_process_calls==0);

    /* 2. Locked + no session marker => MUST NOT take shortcut; routes to verified observation path. */
    reset_mocks(NSP_STOPPED,NSP_UNKNOWN);
    assert(nsp_resolve_status(1,0,0,fake_http_status,fake_process_control)==NSP_UNKNOWN);
    assert(mock_http_calls==0 && mock_process_calls==1);

    /* 3. Locked + marked session + verified running => direct IPC without spawning child process. */
    reset_mocks(NSP_RUNNING,NSP_UNKNOWN);
    assert(nsp_resolve_status(1,0,1,fake_http_status,fake_process_control)==NSP_RUNNING);
    assert(mock_http_calls==1 && mock_process_calls==0);

    /* 4. Locked + marked session + backend/hook disagreement (HTTP returns NSP_UNKNOWN) => fallback to verified observation path. */
    reset_mocks(NSP_UNKNOWN,NSP_UNKNOWN);
    assert(nsp_resolve_status(1,0,1,fake_http_status,fake_process_control)==NSP_UNKNOWN);
    assert(mock_http_calls==1 && mock_process_calls==1);

    /* 5. Locked + marked session + HTTP reports stopped => routes through verified observation path before clearing lock. */
    reset_mocks(NSP_STOPPED,NSP_UNKNOWN);
    assert(nsp_resolve_status(1,0,1,fake_http_status,fake_process_control)==NSP_UNKNOWN);
    assert(mock_http_calls==1 && mock_process_calls==1);

    /* 6. Unlocked + marked session + verified stopped => direct IPC returns NSP_STOPPED. */
    reset_mocks(NSP_STOPPED,NSP_UNKNOWN);
    assert(nsp_resolve_status(0,0,1,fake_http_status,fake_process_control)==NSP_STOPPED);
    assert(mock_http_calls==1 && mock_process_calls==0);

    /* 7. Pending control handle => fail-closed NSP_UNKNOWN without shortcut or spawning. */
    reset_mocks(NSP_STOPPED,NSP_STOPPED);
    assert(nsp_resolve_status(0,1,0,fake_http_status,fake_process_control)==NSP_UNKNOWN);
    assert(mock_http_calls==0 && mock_process_calls==0);
}

static void test_path_guard_lexical(void) {
    assert(!nsp_is_safe_drive_path_w(NULL));
    assert(!nsp_is_safe_drive_path_w(L""));
    assert(!nsp_is_safe_drive_path_w(L"python.exe"));
    assert(!nsp_is_safe_drive_path_w(L".\\python.exe"));
    assert(!nsp_is_safe_drive_path_w(L"\\\\attacker\\share\\python.exe"));
    assert(!nsp_is_safe_drive_path_w(L"\\\\?\\C:\\Python312\\python.exe"));
    assert(!nsp_is_safe_drive_path_w(L"C:\\Python312\\..\\evil\\python.exe"));
    assert(!nsp_is_safe_drive_path_w(L"C:\\Python312\\python.exe:stream"));
    assert(!nsp_is_safe_drive_path_w(L"C:\\Python312\\\"python.exe\""));
    assert(nsp_is_safe_drive_path_w(L"C:\\Program Files\\Python312\\python.exe"));
    assert(!nsp_is_safe_drive_path_w(L"merula-scheduler.exe"));
    assert(!nsp_is_safe_drive_path_w(L".\\merula-scheduler.exe"));
    assert(!nsp_is_safe_drive_path_w(L"\\\\attacker\\share\\merula-scheduler.exe"));
    assert(!nsp_is_safe_drive_path_w(L"C:\\Program Files\\Merula\\..\\evil\\merula-scheduler.exe"));
    assert(!nsp_is_safe_drive_path_w(L"C:\\Program Files\\Merula\\merula-scheduler.exe:ads"));
    assert(nsp_is_safe_drive_path_w(L"C:\\Program Files\\Merula\\merula-scheduler.exe"));

    wchar_t out[260];
    assert(!nsp_strip_extended_prefix_w(L"\\\\?\\UNC\\attacker\\share\\python.exe",out,260));
    assert(!nsp_strip_extended_prefix_w(L"\\\\?\\unc\\attacker\\share\\python.exe",out,260));
    assert(nsp_strip_extended_prefix_w(L"\\\\?\\C:\\Program Files\\Python312\\python.exe",out,260));
    assert(wcscmp(out,L"C:\\Program Files\\Python312\\python.exe")==0);
}

typedef struct MockHttpEnv {
    wchar_t path[NSP_HTTP_PATH_CAP];
    int path_ok;
    unsigned short disk_port;
    char disk_token[NSP_HTTP_TOKEN_CAP];
    int disk_ok;
    unsigned short live_port;
    char live_token[NSP_HTTP_TOKEN_CAP];
    int fail_exchange;
    int return_unverified;
    size_t large_pad;
    uint64_t now_sec;
    size_t winsock_inits;
    size_t winsock_cleanups;
    size_t runtime_reads;
    size_t exchanges;
    int last_status;
} MockHttpEnv;

static int mock_resolve_path(void *ctx,wchar_t *out,size_t cap) {
    MockHttpEnv *e=(MockHttpEnv *)ctx;
    if(!e->path_ok)return 0;
    size_t len=wcslen(e->path);
    if(len==0 || len>=cap)return 0;
    memcpy(out,e->path,(len+1)*sizeof(wchar_t));
    return 1;
}
static int mock_read_runtime(void *ctx,const wchar_t *path,unsigned short *port,char *token,size_t token_cap) {
    MockHttpEnv *e=(MockHttpEnv *)ctx;
    assert(path && wcscmp(path,e->path)==0);
    e->runtime_reads++;
    if(!e->disk_ok)return 0;
    size_t len=strlen(e->disk_token);
    if(len==0 || len>=token_cap)return 0;
    *port=e->disk_port;
    memcpy(token,e->disk_token,len+1);
    return 1;
}
static int mock_init_transport(void *ctx) {
    MockHttpEnv *e=(MockHttpEnv *)ctx;
    e->winsock_inits++;
    return 1;
}
static void mock_cleanup_transport(void *ctx) {
    MockHttpEnv *e=(MockHttpEnv *)ctx;
    e->winsock_cleanups++;
}
static int mock_exchange(void *ctx,unsigned short port,const char *token,NSP_HttpCache *cache,size_t *total_out) {
    MockHttpEnv *e=(MockHttpEnv *)ctx;
    e->exchanges++;
    *total_out=0;
    if(e->fail_exchange || port!=e->live_port)return 0;
    if(strcmp(token,e->live_token)!=0){
        const char *forbidden="HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        size_t len=strlen(forbidden);
        if(!nsp_http_cache_grow_buf(cache,len+1u))return 0;
        memcpy(cache->buf,forbidden,len+1u);
        *total_out=len;
        return 1;
    }
    char body_prefix[256];
    int prefix_len=0;
    if(e->return_unverified){
        prefix_len=snprintf(body_prefix,sizeof(body_prefix),
            "{\"checkedAt\":%llu,\"sessionState\":\"running\",\"hookVerified\":false,\"observedCode\":20}",
            (unsigned long long)e->now_sec);
    } else if(e->large_pad>0){
        prefix_len=snprintf(body_prefix,sizeof(body_prefix),
            "{\"checkedAt\":%llu,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0,\"pad\":\"",
            (unsigned long long)e->now_sec);
    } else {
        prefix_len=snprintf(body_prefix,sizeof(body_prefix),
            "{\"checkedAt\":%llu,\"sessionState\":\"running\",\"hookVerified\":true,\"observedCode\":0}",
            (unsigned long long)e->now_sec);
    }
    assert(prefix_len>0 && prefix_len<(int)sizeof(body_prefix));
    const char *suffix=e->large_pad>0?"\"}":"";
    size_t suffix_len=strlen(suffix);
    size_t body_len=(size_t)prefix_len+e->large_pad+suffix_len;
    char header[256];
    int hdr_len=snprintf(header,sizeof(header),
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %zu\r\nConnection: close\r\n\r\n",
        body_len);
    assert(hdr_len>0 && hdr_len<(int)sizeof(header));
    size_t total=(size_t)hdr_len+body_len;
    if(!nsp_http_cache_grow_buf(cache,total+1u))return 0;
    memcpy(cache->buf,header,(size_t)hdr_len);
    memcpy(cache->buf+hdr_len,body_prefix,(size_t)prefix_len);
    if(e->large_pad>0)memset(cache->buf+hdr_len+prefix_len,'x',e->large_pad);
    if(suffix_len>0)memcpy(cache->buf+hdr_len+prefix_len+e->large_pad,suffix,suffix_len);
    cache->buf[total]=0;
    *total_out=total;
    return 1;
}
static uint64_t mock_now_seconds(void *ctx) {
    return ((MockHttpEnv *)ctx)->now_sec;
}
static void mock_on_status_result(void *ctx,int result,const char *body) {
    (void)body;
    ((MockHttpEnv *)ctx)->last_status=result;
}
static const NSP_HttpOps mock_http_ops={
    mock_resolve_path,
    mock_read_runtime,
    mock_init_transport,
    mock_cleanup_transport,
    mock_exchange,
    mock_now_seconds,
    mock_on_status_result
};

static void test_http_cache_lifecycle(void) {
    NSP_HttpCache cache;
    memset(&cache,0,sizeof(cache));
    MockHttpEnv env;
    memset(&env,0,sizeof(env));
    wcscpy(env.path,L"C:\\Users\\test\\AppData\\Local\\Merula\\runtime.json");
    env.path_ok=1;
    env.disk_port=8865;
    strcpy(env.disk_token,"tok-v1");
    env.disk_ok=1;
    env.live_port=8865;
    strcpy(env.live_token,"tok-v1");
    env.now_sec=1000;

    /* 1. 100 consecutive steady-state polls: 1 Winsock init, 1 runtime.json read, 1 heap allocation. */
    char *first_buf=NULL;
    for(int i=0;i<100;i++){
        assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
        if(i==0)first_buf=cache.buf;
        assert(cache.buf==first_buf);
    }
    assert(env.winsock_inits==1);
    assert(env.winsock_cleanups==0);
    assert(env.runtime_reads==1);
    assert(env.exchanges==100);
    assert(cache.buf_allocs==1);
    assert(cache.cap==NSP_HTTP_INITIAL_CAP);
    assert(cache.runtime_cached==1);

    /* 2. Large (>16 KiB) response grows reusable buffer once and reuses it on subsequent polls. */
    env.large_pad=20000u;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(cache.cap==32768u);
    assert(cache.buf_allocs==2);
    char *grown_buf=cache.buf;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(cache.buf==grown_buf);
    assert(cache.buf_allocs==2);
    env.large_pad=0;

    /* 3. Backend port rotation: cached connect fails -> reloads runtime.json once and retries. */
    size_t reads_before=env.runtime_reads;
    size_t exch_before=env.exchanges;
    env.live_port=8866;
    env.disk_port=8866;
    strcpy(env.live_token,"tok-v2");
    strcpy(env.disk_token,"tok-v2");
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.runtime_reads==reads_before+1);
    assert(env.exchanges==exch_before+2);
    assert(cache.port==8866 && strcmp(cache.token,"tok-v2")==0);
    /* Subsequent poll uses newly cached port/token without disk read. */
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.runtime_reads==reads_before+1);

    /* 4. Backend token rotation on same port (HTTP 403): invalidates cache, reloads runtime.json, retries once. */
    reads_before=env.runtime_reads;
    exch_before=env.exchanges;
    strcpy(env.live_token,"tok-v3");
    strcpy(env.disk_token,"tok-v3");
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.runtime_reads==reads_before+1);
    assert(env.exchanges==exch_before+2);
    assert(strcmp(cache.token,"tok-v3")==0);

    /* 5. Valid HTTP 200 with unverified status returns NSP_UNKNOWN without invalidating cache or retrying. */
    reads_before=env.runtime_reads;
    exch_before=env.exchanges;
    env.return_unverified=1;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_UNKNOWN);
    assert(env.runtime_reads==reads_before);
    assert(env.exchanges==exch_before+1);
    assert(cache.runtime_cached==1);
    env.return_unverified=0;

    /* 6. Persistent I/O timeout / backend down: retries once from disk, then clears cache and returns NSP_UNKNOWN. */
    reads_before=env.runtime_reads;
    exch_before=env.exchanges;
    env.fail_exchange=1;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_UNKNOWN);
    assert(env.runtime_reads==reads_before+1);
    assert(env.exchanges==exch_before+2);
    assert(cache.runtime_cached==0);
    env.fail_exchange=0;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(cache.runtime_cached==1);

    /* 7. Changing runtime_path invalidates cached credentials and reloads from the new path. */
    reads_before=env.runtime_reads;
    wcscpy(env.path,L"C:\\ProgramData\\Merula\\Runtime\\runtime.json");
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.runtime_reads==reads_before+1);
    assert(wcscmp(cache.runtime_path,env.path)==0);

    /* 8. Overlong/failed runtime_path clears cached credentials and fails closed. */
    reads_before=env.runtime_reads;
    exch_before=env.exchanges;
    env.path_ok=0;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_UNKNOWN);
    assert(cache.runtime_cached==0);
    assert(env.runtime_reads==reads_before);
    assert(env.exchanges==exch_before);
    env.path_ok=1;
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);

    /* 9. Explicit runtime cache clear (idle/control) forces reload while keeping Winsock and buffer. */
    reads_before=env.runtime_reads;
    size_t allocs_before=cache.buf_allocs;
    nsp_http_cache_clear_runtime(&cache);
    assert(cache.runtime_cached==0);
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.runtime_reads==reads_before+1);
    assert(env.winsock_inits==1);
    assert(cache.buf_allocs==allocs_before);

    /* 10. Cleanup releases buffer and transport handles idempotently, and subsequent poll re-initializes cleanly. */
    nsp_http_cache_cleanup(&cache,&mock_http_ops,&env);
    assert(cache.buf==NULL && cache.cap==0);
    assert(cache.transport_ready==0 && cache.runtime_cached==0);
    assert(env.winsock_cleanups==1);
    nsp_http_cache_cleanup(&cache,&mock_http_ops,&env);
    assert(env.winsock_cleanups==1);
    assert(nsp_http_cache_poll(&cache,&mock_http_ops,&env)==NSP_RUNNING);
    assert(env.winsock_inits==2);
    assert(cache.buf!=NULL && cache.cap==NSP_HTTP_INITIAL_CAP);
    nsp_http_cache_cleanup(&cache,&mock_http_ops,&env);
    assert(env.winsock_cleanups==2);
    assert(cache.buf==NULL && cache.cap==0);

    printf("PASS nsp_http_cache 100-poll benchmark: winsock_inits=1 (was 100), runtime_reads=1 (was 100), heap_allocs=1 (was 100)\n");
}

#ifdef _WIN32
int wmain(void) {
    test_parse_and_mapping();
    test_dispatch_boundary();
    test_path_guard_lexical();
    test_http_cache_lifecycle();
    wchar_t temp_root[MAX_PATH],temp_dir[MAX_PATH],merula_dir[MAX_PATH],runtime_dir[MAX_PATH],session_path[MAX_PATH],missing_exe[MAX_PATH];
    assert(GetTempPathW(MAX_PATH,temp_root)>0);
    swprintf(temp_dir,MAX_PATH,L"%lsmerula-nsp-ctl-%lu",temp_root,GetCurrentProcessId());
    CreateDirectoryW(temp_dir,NULL);
    swprintf(merula_dir,MAX_PATH,L"%ls\\Merula",temp_dir);
    CreateDirectoryW(merula_dir,NULL);
    assert(SetEnvironmentVariableW(L"PROGRAMDATA",temp_dir));
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",temp_dir));
    assert(nsp_runtime_dir(runtime_dir,MAX_PATH));
    CreateDirectoryW(runtime_dir,NULL);

    /* Point ControlExecutable to a nonexistent scheduler so fallback observation fails closed without recursing. */
    swprintf(missing_exe,MAX_PATH,L"%ls\\missing-merula-scheduler.exe",temp_dir);
    swprintf(ini,MAX_PATH,L"%ls\\test.ini",temp_dir);
    assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",ini));
    assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));
    wchar_t resolved_program[MAX_PATH]={0};
    assert(nsp_program(resolved_program));
    assert(!nsp_verified_program(resolved_program));
    assert(!nsp_emergency_dispatch());
    assert(nsp_control_process(L"status")==20);
    assert(!capture_profile_launch(NULL));
    assert(!web_start());

    /* Idle short-circuit: unlocked + no session.json => NSP_STOPPED without spawning, and clears cached runtime. */
    nsp_http_client.cache.runtime_cached=1;
    assert(!nsp_session_marker_exists());
    assert(nsp_idle_without_session(0));
    assert(!nsp_idle_without_session(1));
    assert(nsp_poll_status(0)==NSP_STOPPED);
    assert(nsp_http_client.cache.runtime_cached==0);

    /* Lifecycle control actions (start/stop/shutdown) clear cached runtime credentials. */
    nsp_http_client.cache.runtime_cached=1;
    assert(nsp_control_process(L"start")==20);
    assert(nsp_http_client.cache.runtime_cached==0);
    nsp_http_client.cache.runtime_cached=1;
    assert(nsp_control_process(L"stop")==20);
    assert(nsp_http_client.cache.runtime_cached==0);
    nsp_http_client.cache.runtime_cached=1;
    assert(nsp_control_process(L"shutdown")==20);
    assert(nsp_http_client.cache.runtime_cached==0);

    /* Locked + no session.json => MUST NOT take idle shortcut; falls through to verified observation path and fails closed. */
    assert(nsp_poll_status(1)==NSP_UNKNOWN);
    assert(nsp_control_dispatch(L"status")==NSP_UNKNOWN);

    /* Session marker present without reachable backend => fail-closed NSP_UNKNOWN. */
    swprintf(session_path,MAX_PATH,L"%ls\\session.json",runtime_dir);
    HANDLE sf=CreateFileW(session_path,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
    assert(sf!=INVALID_HANDLE_VALUE);
    DWORD written=0;
    assert(WriteFile(sf,"{\"state\":\"running\"}",19,&written,NULL));
    CloseHandle(sf);
    assert(nsp_session_marker_exists());
    assert(!nsp_idle_without_session(0));
    assert(nsp_poll_status(0)==NSP_UNKNOWN);
    assert(nsp_poll_status(1)==NSP_UNKNOWN);

    /* Overlong runtime root env paths must fail closed in both path builders and clear cached credentials. */
    nsp_http_client.cache.runtime_cached=1;
    wchar_t too_long[MAX_PATH];
    for(size_t i=0;i<MAX_PATH-10;i++)too_long[i]=L'a';
    too_long[MAX_PATH-10]=0;
    assert(SetEnvironmentVariableW(L"PROGRAMDATA",too_long));
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",too_long));
    assert(nsp_session_marker_exists()==1);
    assert(nsp_status_http()==NSP_UNKNOWN);
    assert(nsp_http_client.cache.runtime_cached==0);
    assert(SetEnvironmentVariableW(L"PROGRAMDATA",temp_dir));
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",temp_dir));

    /* Reject unsafe lexical ControlExecutable values (UNC, traversal, relative, ADS, quotes). */
    const wchar_t *unsafe_executables[]={
        L"\\\\attacker\\share\\merula-scheduler.exe",
        L"C:\\Program Files\\Merula\\..\\evil\\merula-scheduler.exe",
        L"merula-scheduler.exe",
        L".\\merula-scheduler.exe",
        L"C:\\Program Files\\Merula\\merula-scheduler.exe:evil",
        L"C:\\Program Files\\\"Merula\"\\merula-scheduler.exe"
    };
    for(size_t i=0;i<sizeof(unsafe_executables)/sizeof(unsafe_executables[0]);i++){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",unsafe_executables[i],ini));
        assert(!nsp_program(resolved_program));
        assert(!nsp_verified_program(resolved_program));
        assert(!web_start());
    }

    /* Reject hard-linked, reparse-pointed, and (when elevated) user-writable ControlExecutable targets. */
    wchar_t dummy_exe[MAX_PATH],hardlink_exe[MAX_PATH],symlink_exe[MAX_PATH];
    swprintf(dummy_exe,MAX_PATH,L"%ls\\dummy-scheduler.exe",temp_dir);
    swprintf(hardlink_exe,MAX_PATH,L"%ls\\hardlink-scheduler.exe",temp_dir);
    swprintf(symlink_exe,MAX_PATH,L"%ls\\symlink-scheduler.exe",temp_dir);
    HANDLE df=CreateFileW(dummy_exe,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
    assert(df!=INVALID_HANDLE_VALUE);
    CloseHandle(df);
    if(nsp_process_is_elevated()){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",dummy_exe,ini));
        assert(nsp_program(resolved_program));
        assert(!nsp_verified_program(resolved_program));
        assert(!web_start());
    }
    if(CreateHardLinkW(hardlink_exe,dummy_exe,NULL)){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",hardlink_exe,ini));
        assert(nsp_program(resolved_program));
        assert(!nsp_verified_program(resolved_program));
        DeleteFileW(hardlink_exe);
    }
    if(CreateSymbolicLinkW(symlink_exe,dummy_exe,0)){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",symlink_exe,ini));
        assert(nsp_program(resolved_program));
        assert(!nsp_verified_program(resolved_program));
        DeleteFileW(symlink_exe);
    }
    DeleteFileW(dummy_exe);

    nsp_status_http_cleanup();
    assert(nsp_http_client.ws2==NULL);
    assert(nsp_http_client.wsa_started==0);
    assert(nsp_http_client.cache.buf==NULL && nsp_http_client.cache.cap==0);
    assert(nsp_http_client.cache.runtime_cached==0);

    DeleteFileW(session_path);
    DeleteFileW(ini);
    if(wcscmp(runtime_dir,merula_dir))RemoveDirectoryW(runtime_dir);
    RemoveDirectoryW(merula_dir);
    RemoveDirectoryW(temp_dir);
    puts("PASS nsp_control idle short-circuit, locked/no-marker routing, backend/hook disagreement, HTTP/JSON completeness, cache lifecycle, and path-length checks");
    return 0;
}
#else
int main(void) {
    test_parse_and_mapping();
    test_dispatch_boundary();
    test_path_guard_lexical();
    test_http_cache_lifecycle();
    puts("PASS nsp_control HTTP/JSON completeness, backend/hook disagreement, cache lifecycle, and locked/no-marker dispatch tests");
    return 0;
}
#endif
