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
    char endpoint[512];
    for(size_t i=0;i<sizeof(modes)/sizeof(*modes);i++){
        for(int shared=0;shared<=1;shared++){
            const int missing=!strcmp(modes[i],"unknown") || !strcmp(modes[i],"unavailable");
            const int risk=!missing && strcmp(modes[i],"off") && shared;
            int n=snprintf(endpoint,sizeof(endpoint),
                "{\"config\":{\"spatialFormat\":\"WindowsSonic\"},\"session\":{\"playback\":{\"renderer\":\"binaural\","
                "\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"%s\"}},"
                "\"spatialAudio\":{\"format\":\"%s\",\"doubleSpatialization\":%s}}}",
                shared?"shared":"exclusive",modes[i],risk?"true":"false");
            assert(n>0 && (size_t)n<sizeof(endpoint));
            assert(nsp_spatial_observation(endpoint)==(missing?NSP_SPATIAL_MISSING:risk?NSP_SPATIAL_WARNING:NSP_SPATIAL_CLEAR));
        }
    }
    assert(nsp_spatial_observation(run_ok)==NSP_SPATIAL_MISSING);
    assert(nsp_spatial_observation("{\"session\":{\"playback\":{\"renderer\":\"binaural\",\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"exclusive\"}},\"spatialAudio\":{\"format\":\"WindowsSonic\",\"doubleSpatialization\":true}}}")==NSP_SPATIAL_MISSING);
    assert(nsp_spatial_observation("{\"session\":{\"playback\":{\"renderer\":\"roar\",\"outputBackend\":\"wasapi\",\"wasapi\":{\"mode\":\"shared\"}},\"spatialAudio\":{\"format\":\"WindowsSonic\",\"doubleSpatialization\":true}}}")==NSP_SPATIAL_MISSING);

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

    /* JSON string escape decoding (paths, quotes, slashes, control escapes, \uXXXX ASCII/UTF-8/surrogates). */
    char decoded[256]={0};
    assert(nsp_json_find_string("{\"path\":\"C:\\\\Program Files\\\\Merula\\\\playback.json\"}","path",decoded,sizeof(decoded)));
    assert(!strcmp(decoded,"C:\\Program Files\\Merula\\playback.json"));
    assert(nsp_json_find_string("{\"s\":\"a\\\"b\\/c\\bd\\fe\\nf\\rg\\th\"}","s",decoded,sizeof(decoded)));
    assert(!strcmp(decoded,"a\"b/c\bd\fe\nf\rg\th"));
    assert(nsp_json_find_string("{\"u\":\"\\u0041\\u00e9\\u4e2d\\uD83D\\uDE00\"}","u",decoded,sizeof(decoded)));
    assert(!strcmp(decoded,"A\xC3\xA9\xE4\xB8\xAD\xF0\x9F\x98\x80"));
    assert(!nsp_json_find_string("{\"bad\":\"\\u0000\"}","bad",decoded,sizeof(decoded)));
    assert(!nsp_json_find_string("{\"bad\":\"\\uD83D\"}","bad",decoded,sizeof(decoded)));
    assert(!nsp_json_find_string("{\"bad\":\"\\uDC00\"}","bad",decoded,sizeof(decoded)));
    assert(!nsp_json_find_string("{\"bad\":\"\\x41\"}","bad",decoded,sizeof(decoded)));
    assert(!nsp_json_find_string("{\"bad\":\"\\u123\"}","bad",decoded,sizeof(decoded)));
    assert(!nsp_json_find_string("{\"bad\":\"trailing\\","bad",decoded,sizeof(decoded)));

    /* Escaped JSON member names must decode consistently across string/u64/bool/nested readers. */
    assert(nsp_json_find_string("{\"\\u0064river\":\"asio:EscapedKey\"}","driver",decoded,sizeof(decoded)));
    assert(!strcmp(decoded,"asio:EscapedKey"));
    uint64_t esc_u64=0;
    assert(nsp_json_find_u64("{\"p\\u006frt\":8865}","port",&esc_u64) && esc_u64==8865ULL);
    int esc_bool=0;
    assert(nsp_json_find_bool("{\"hook\\u0056erified\":true}","hookVerified",&esc_bool) && esc_bool==1);
    assert(nsp_extract_fault_category("{\"\\u0066ault\":{\"cat\\u0065gory\":\"config_invalid\"}}",fault_cat,sizeof(fault_cat)));
    assert(!strcmp(fault_cat,"config_invalid"));

    /* Pre-start playback.json output readiness guard checks against shared fixture matrix. */
    char fixture_path[1024]={0};
    FILE *fp=NULL;
    const char *slash=strrchr(__FILE__,'/');
    const char *bslash=strrchr(__FILE__,'\\');
    const char *sep=slash && bslash ? (slash>bslash ? slash : bslash) : (slash ? slash : bslash);
    if(sep){
        size_t dir_len=(size_t)(sep-__FILE__);
        if(dir_len+64<sizeof(fixture_path)){
            memcpy(fixture_path,__FILE__,dir_len);
            snprintf(fixture_path+dir_len,sizeof(fixture_path)-dir_len,"/../../zig-scheduler/output_readiness_fixtures.json");
            fp=fopen(fixture_path,"rb");
        }
    }
    if(!fp)fp=fopen("modules/zig-scheduler/output_readiness_fixtures.json","rb");
    if(!fp)fp=fopen("../../zig-scheduler/output_readiness_fixtures.json","rb");
    assert(fp!=NULL);
    assert(fseek(fp,0,SEEK_END)==0);
    long fixture_size=ftell(fp);
    assert(fixture_size>0 && fixture_size<1024*1024);
    assert(fseek(fp,0,SEEK_SET)==0);
    char *fixture_buf=(char *)malloc((size_t)fixture_size+1u);
    assert(fixture_buf!=NULL);
    assert(fread(fixture_buf,1,(size_t)fixture_size,fp)==(size_t)fixture_size);
    fixture_buf[fixture_size]=0;
    fclose(fp);
    const char *cur=nsp_json_skip_ws(fixture_buf);
    assert(*cur=='[');
    cur++;
    int fixture_count=0;
    while(*cur){
        cur=nsp_json_skip_ws(cur);
        if(*cur==']')break;
        if(*cur==','){cur++;continue;}
        assert(*cur=='{');
        const char *obj_start=cur;
        int depth=0;
        while(*cur){
            if(*cur=='"'){
                cur=nsp_json_skip_string(cur);
                assert(cur!=NULL);
                continue;
            }
            if(*cur=='{')depth++;
            else if(*cur=='}'){
                depth--;
                cur++;
                if(depth==0)break;
                continue;
            }
            cur++;
        }
        assert(depth==0);
        size_t obj_len=(size_t)(cur-obj_start);
        char *obj_copy=(char *)malloc(obj_len+1u);
        assert(obj_copy!=NULL);
        memcpy(obj_copy,obj_start,obj_len);
        obj_copy[obj_len]=0;
        char case_name[128]={0};
        size_t raw_cap=obj_len+16u;
        char *case_raw=(char *)malloc(raw_cap);
        assert(case_raw!=NULL);
        int expected_ready=0;
        assert(nsp_json_find_string(obj_copy,"name",case_name,sizeof(case_name)));
        assert(nsp_json_find_bool(obj_copy,"ready",&expected_ready));
        assert(nsp_json_find_string(obj_copy,"raw",case_raw,raw_cap));
        int actual_ready=nsp_playback_json_output_ready(case_raw,strlen(case_raw));
        if(actual_ready!=(expected_ready?1:0)){
            fprintf(stderr,"output readiness mismatch for %s: expected=%d actual=%d\n",case_name,expected_ready,actual_ready);
            assert(0);
        }
        free(case_raw);
        free(obj_copy);
        fixture_count++;
    }
    assert(fixture_count>=49);
    free(fixture_buf);

    /* Large-object duplicate-key validation (verifies hash-table resizing and non-quadratic scan). */
    {
        size_t big_obj_cap=131072u;
        char *big_obj=(char *)malloc(big_obj_cap);
        assert(big_obj!=NULL);
        size_t pos=(size_t)snprintf(big_obj,big_obj_cap,"{\"outputBackend\":\"asio\",\"driver\":\"asio:large\"");
        for(unsigned k=0;k<4096u;k++){
            int w=snprintf(big_obj+pos,big_obj_cap-pos,",\"k%u\":%u",k,k);
            assert(w>0 && pos+(size_t)w<big_obj_cap);
            pos+=(size_t)w;
        }
        assert(pos+2u<big_obj_cap);
        big_obj[pos]='}';
        big_obj[pos+1u]=0;
        assert(nsp_playback_json_output_ready(big_obj,pos+1u));
        int dup_w=snprintf(big_obj+pos,big_obj_cap-pos,",\"k0\":999}");
        assert(dup_w>0 && pos+(size_t)dup_w<big_obj_cap);
        assert(!nsp_playback_json_output_ready(big_obj,pos+(size_t)dup_w));
        free(big_obj);
    }

    /* C/Zig parser alignment: reject duplicate keys (including escaped/nested) and lone surrogates, and handle single UTF-8 BOM. */
    const char *dup_cases[]={
        "{\"driver\":\"asio:test\",\"driver\":\"\"}",
        "{\"driver\":\"\",\"driver\":\"asio:test\"}",
        "{\"driver\":\"asio:test\",\"\\u0064river\":\"asio:other\"}",
        "{\"outputBackend\":\"asio\",\"outputBackend\":\"wasapi\",\"driver\":\"asio:test\"}",
        "{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"a\",\"endpointId\":\"\"}}",
        "{\"outputBackend\":\"aoip\",\"aoip\":{\"interfaceIp\":\"192.168.1.10\",\"mac\":\"aa\",\"mac\":\"bb\"}}",
        "{\"driver\":\"asio:test\",\"extra\":1,\"extra\":2}",
        "{\"driver\":\"asio:test\",\"bad\":\"\\uD800\"}",
        "\xEF\xBB\xBF{\"outputBackend\":\"asio\",\"driver\":\"\"}",
        "\xEF\xBB\xBF\xEF\xBB\xBF{\"outputBackend\":\"asio\",\"driver\":\"asio:test\"}",
        "\xEF\xBB\xBF{\"driver\":\"asio:test\",\"driver\":\"\"}"
    };
    for(size_t i=0;i<sizeof(dup_cases)/sizeof(dup_cases[0]);i++){
        assert(!nsp_playback_json_output_ready(dup_cases[i],strlen(dup_cases[i])));
    }
    const char *bom_asio="\xEF\xBB\xBF{\"outputBackend\":\"asio\",\"driver\":\"asio:test\"}";
    const char *bom_wasapi="\xEF\xBB\xBF{\"outputBackend\":\"wasapi\",\"wasapi\":{\"endpointId\":\"{1}\"}}";
    assert(nsp_playback_json_output_ready(bom_asio,strlen(bom_asio)));
    assert(nsp_playback_json_output_ready(bom_wasapi,strlen(bom_wasapi)));
    /* Inactive backend drafts with \u0000 must not block a valid selected backend, while duplicate NUL keys are still rejected. */
    const char *inactive_nul="{\"driver\":\"asio:example\",\"wasapi\":{\"endpointId\":\"\\u0000\"}}";
    const char *distinct_nul_keys="{\"a\\u0000b\":1,\"a\\u0000c\":2,\"driver\":\"asio:example\"}";
    const char *dup_nul_keys="{\"a\\u0000b\":1,\"a\\u0000b\":2,\"driver\":\"asio:example\"}";
    assert(nsp_playback_json_output_ready(inactive_nul,strlen(inactive_nul)));
    assert(nsp_playback_json_output_ready(distinct_nul_keys,strlen(distinct_nul_keys)));
    assert(!nsp_playback_json_output_ready(dup_nul_keys,strlen(dup_nul_keys)));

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
    /* Verify Capture layout launch failure mapping and localized balloon formatting in EN and ZH. */
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_PROGRAM_MISSING)==TXT_CAPTURE_LAUNCH_PROGRAM_MISSING);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_PYTHON_INVALID)==TXT_CAPTURE_LAUNCH_PYTHON_INVALID);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_PYTHON_INVALID)!=TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_ELEVATED_PYTHON_MISSING)==TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_PYTHON_UNTRUSTED)==TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_CREATE_FAILED)==TXT_CAPTURE_LAUNCH_FAILED);
    assert(capture_launch_error_text(FSA_CAPTURE_LAUNCH_INVALID_FILE)==TXT_CAPTURE_LAUNCH_FAILED);
    wchar_t balloon_title[64]={0},balloon_body[256]={0};
    fsa_format_balloon_notice(FSA_EN,TXT_CAPTURE_LAUNCH_PYTHON_INVALID,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE,balloon_title,64,balloon_body,256);
    assert(!wcscmp(balloon_title,fsa_text(FSA_EN,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE)));
    assert(wcsstr(balloon_body,L"[NSP] Python")!=NULL && wcsstr(balloon_body,L"Elevated")==NULL);
    fsa_format_balloon_notice(FSA_EN,TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE,balloon_title,64,balloon_body,256);
    assert(!wcscmp(balloon_title,fsa_text(FSA_EN,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE)));
    assert(wcsstr(balloon_body,L"[NSP] Python")!=NULL);
    fsa_format_balloon_notice(FSA_ZH,TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE,balloon_title,64,balloon_body,256);
    assert(!wcscmp(balloon_title,fsa_text(FSA_ZH,TXT_CAPTURE_LAUNCH_NOTIFY_TITLE)));
    assert(wcsstr(balloon_body,L"[NSP] Python")!=NULL);
    fsa_format_balloon_notice(FSA_EN,TXT_NSP_FAULT_HOOK,0,balloon_title,64,balloon_body,256);
    assert(!wcscmp(balloon_title,fsa_text(FSA_EN,TXT_NSP_FAULT_NOTIFY_TITLE)));
    assert(wcsstr(balloon_body,fsa_text(FSA_EN,TXT_NSP_FAULT_NOTIFY_HINT))!=NULL);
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

#ifdef _WIN32
int wmain(void) {
    test_parse_and_mapping();
    test_dispatch_boundary();
    test_path_guard_lexical();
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
    /* Early nsp_control_process failure must replace any stale fault category instead of leaving it intact. */
    nsp_record_fault_category_ascii("stale_category");
    assert(nsp_control_process(L"status")==20);
    wchar_t recorded_cat[64]={0};
    nsp_get_fault_category(recorded_cat,64);
    assert(!wcscmp(recorded_cat,L"installation_incomplete"));
    assert(nsp_fault_text_id(recorded_cat)==TXT_NSP_FAULT_INSTALL);
    HRESULT launch_hr=S_OK;
    assert(capture_profile_launch(NULL,&launch_hr)==FSA_CAPTURE_LAUNCH_PROGRAM_MISSING);
    assert(launch_hr==HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    assert(!web_start());

    /* Missing scheduler must clear only an undispatched new start (no lock, no session.json). */
    int test_locked=0,test_fault=0,test_notified=0;
    nsp_clear_fault_category();
    nsp_queue_request(1);
    InterlockedExchange(&nsp_starting,1);
    InterlockedExchange(&nsp_ui_locked,1);
    InterlockedExchange(&nsp_next_mode,MODE_STEREO);
    InterlockedExchange(&nsp_fault_state,0);
    assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==1);
    assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
    assert(InterlockedCompareExchange(&nsp_starting,0,0)==0);
    assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
    assert(InterlockedCompareExchange(&nsp_next_mode,0,0)==-1);
    assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
    assert(test_locked==0 && test_fault==0 && test_notified==1);
    nsp_get_fault_category(recorded_cat,64);
    assert(!wcscmp(recorded_cat,L"installation_incomplete"));
    assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==0);
    InterlockedExchange(&nsp_fault_state,0);

    /* Idle stop/emergency-stop command with no session.json or prior lock must not promote its temporary UI lock. */
    for(LONG stop_req=2;stop_req<=3;stop_req++){
        test_locked=0;test_fault=0;test_notified=0;
        InterlockedExchange(&nsp_ui_locked,0);
        InterlockedExchange(&nsp_ui_command_lock,0);
        nsp_latch_ui_command_lock();
        InterlockedExchange(&nsp_requested,stop_req);
        assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==1);
        assert(test_locked==0);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==stop_req);
        InterlockedExchange(&exit_requested,1);
        InterlockedExchange(&nsp_requested,0);
        assert(exit_ready()==1 && exit_ready()==1 && exit_ready()==1);
        InterlockedExchange(&exit_requested,0);
    }
    InterlockedExchange(&nsp_fault_state,0);

    /* Idle short-circuit: unlocked + no session.json => NSP_STOPPED without spawning. */
    assert(!nsp_session_marker_exists());
    assert(nsp_idle_without_session(0));
    assert(!nsp_idle_without_session(1));
    assert(nsp_poll_status(0)==NSP_STOPPED);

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

    /* After NSP_BUSY with session.json present and scheduler unavailable, preserve locks/starting and keep exit_ready()==0. */
    test_locked=1;test_fault=0;test_notified=0;
    InterlockedExchange(&nsp_ui_locked,1);
    InterlockedExchange(&nsp_starting,1);
    InterlockedExchange(&nsp_requested,0);
    InterlockedExchange(&exit_requested,1);
    assert(exit_ready()==0);
    assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==0);
    assert(test_locked==1);
    assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
    assert(InterlockedCompareExchange(&nsp_starting,0,0)==1);
    assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
    assert(exit_ready()==0);
    /* Even if nsp_ui_locked were 0, exit_ready() must stay 0 while session.json exists. */
    InterlockedExchange(&nsp_ui_locked,0);
    assert(exit_ready()==0);
    InterlockedExchange(&exit_requested,0);

    /* Unobserved session.json marker: tray restarted with nsp_locked=0 and scheduler unavailable.
       Pending stop (2/3) must promote nsp_locked=1 before returning so worker() does not overwrite
       nsp_ui_locked with 0 and request_manual_mode(MODE_STEREO) cannot switch immediately. */
    available_modes=(1u<<MODE_STEREO)|(1u<<MODE_NSP);
    for(LONG stop_req=2;stop_req<=3;stop_req++){
        test_locked=0;test_fault=0;test_notified=0;
        nsp_clear_fault_category();
        InterlockedExchange(&nsp_ui_locked,0);
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,-1);
        InterlockedExchange(&nsp_fault_state,0);
        InterlockedExchange(&nsp_requested,stop_req);
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==1);
        assert(test_locked==1);
        InterlockedExchange(&nsp_ui_locked,test_locked);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==stop_req);
        request_manual_mode(MODE_STEREO);
        AcquireSRWLockShared(&state_lock);
        assert(manual==-1);
        ReleaseSRWLockShared(&state_lock);
        assert(InterlockedCompareExchange(&nsp_next_mode,0,0)==MODE_STEREO);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==stop_req);
        nsp_get_fault_category(recorded_cat,64);
        assert(!wcscmp(recorded_cat,L"installation_incomplete"));
    }

    /* Worker init failure with session.json present and pending stop (2/3) must retain and report stop. */
    for(LONG stop_req=2;stop_req<=3;stop_req++){
        test_locked=0;test_fault=0;test_notified=0;
        nsp_clear_fault_category();
        InterlockedExchange(&nsp_ui_locked,1);
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,-1);
        InterlockedExchange(&nsp_fault_state,0);
        InterlockedExchange(&nsp_requested,stop_req);
        nsp_handle_worker_init_failure(&test_locked,&test_fault,&test_notified);
        assert(test_locked==1 && test_fault==1 && test_notified==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==stop_req);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
        nsp_get_fault_category(recorded_cat,64);
        assert(!wcscmp(recorded_cat,L"installation_incomplete"));
    }

    /* Pending stop (2) and emergency stop (3) must be retained and explicitly reported when scheduler is unavailable. */
    for(LONG stop_req=2;stop_req<=3;stop_req++){
        test_locked=1;test_fault=0;test_notified=0;
        nsp_clear_fault_category();
        InterlockedExchange(&nsp_ui_locked,1);
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,MODE_STEREO);
        InterlockedExchange(&nsp_fault_state,0);
        InterlockedExchange(&nsp_requested,stop_req);
        assert(nsp_handle_unconfigured_request(&test_locked,&test_fault,&test_notified)==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==stop_req);
        assert(test_locked==1 && test_fault==1 && test_notified==1);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_next_mode,0,0)==MODE_STEREO);
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
        nsp_get_fault_category(recorded_cat,64);
        assert(!wcscmp(recorded_cat,L"installation_incomplete"));
    }
    InterlockedExchange(&nsp_requested,0);
    InterlockedExchange(&nsp_ui_locked,0);
    InterlockedExchange(&nsp_starting,0);
    InterlockedExchange(&nsp_next_mode,-1);
    InterlockedExchange(&nsp_fault_state,0);

    /* Overlong runtime root env paths must fail closed in both path builders. */
    wchar_t too_long[MAX_PATH];
    for(size_t i=0;i<MAX_PATH-10;i++)too_long[i]=L'a';
    too_long[MAX_PATH-10]=0;
    assert(SetEnvironmentVariableW(L"PROGRAMDATA",too_long));
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",too_long));
    assert(nsp_session_marker_exists()==1);
    assert(nsp_status_http()==NSP_UNKNOWN);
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
    } else {
        /* Normal user: invalid/missing [NSP] Python must report a configuration error, not an elevation requirement. */
        wchar_t missing_python[MAX_PATH];
        swprintf(missing_python,MAX_PATH,L"%ls\\missing-python.exe",temp_dir);
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",dummy_exe,ini));
        assert(WritePrivateProfileStringW(L"NSP",L"Python",missing_python,ini));
        launch_hr=S_OK;
        assert(capture_profile_launch(NULL,&launch_hr)==FSA_CAPTURE_LAUNCH_PYTHON_INVALID);
        assert(launch_hr==HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
        assert(WritePrivateProfileStringW(L"NSP",L"Python",NULL,ini));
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

    DeleteFileW(session_path);
    DeleteFileW(ini);
    if(wcscmp(runtime_dir,merula_dir))RemoveDirectoryW(runtime_dir);
    RemoveDirectoryW(merula_dir);
    RemoveDirectoryW(temp_dir);
    puts("PASS nsp_control idle short-circuit, locked/no-marker routing, backend/hook disagreement, HTTP/JSON completeness, and path-length checks");
    return 0;
}
#else
int main(void) {
    test_parse_and_mapping();
    test_dispatch_boundary();
    test_path_guard_lexical();
    puts("PASS nsp_control HTTP/JSON completeness, backend/hook disagreement, and locked/no-marker dispatch tests");
    return 0;
}
#endif
