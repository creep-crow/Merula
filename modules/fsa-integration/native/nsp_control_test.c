// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include <assert.h>
#include <stdio.h>
#ifdef _WIN32
#include "final_spatial_audio.c"
#else
#include "nsp_state.h"
#include "nsp_control.h"
#endif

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
    const char *ok_resp="HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"checkedAt\":1000,\"sessionState\":\"running\"}";
    assert(nsp_http_status_ok_body(ok_resp,strlen(ok_resp),&body));
    assert(!strcmp(body,"{\"checkedAt\":1000,\"sessionState\":\"running\"}"));
    const char *err_resp="HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\n{}";
    assert(!nsp_http_status_ok_body(err_resp,strlen(err_resp),&body));

    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"running\"}",1000)==NSP_RUNNING);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"running\"}",1005)==NSP_RUNNING);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"idle\"}",1002)==NSP_STOPPED);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"stopped\"}",1002)==NSP_STOPPED);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"starting\"}",1002)==NSP_BUSY);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"stopping\"}",1002)==NSP_BUSY);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"faulted\"}",1002)==NSP_UNKNOWN);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"recovery-required\"}",1002)==NSP_UNKNOWN);
    /* Stale (> 5s) or future-skewed responses must fail closed to NSP_UNKNOWN. */
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"running\"}",1006)==NSP_UNKNOWN);
    assert(nsp_map_status_response("{\"checkedAt\":1000,\"sessionState\":\"running\"}",999)==NSP_UNKNOWN);
    assert(nsp_map_status_response("{\"sessionState\":\"running\"}",1000)==NSP_UNKNOWN);
    /* Nested keys inside session/config must not override top-level fields. */
    assert(nsp_map_status_response("{\"session\":{\"sessionState\":\"running\",\"checkedAt\":1000},\"checkedAt\":1000,\"sessionState\":\"stopped\"}",1000)==NSP_STOPPED);
    assert(nsp_blocks_rules(NSP_RUNNING));
    assert(nsp_blocks_rules(NSP_BUSY));
    assert(nsp_blocks_rules(NSP_UNKNOWN));
    assert(!nsp_blocks_rules(NSP_STOPPED));
    assert(nsp_verified(NSP_RUNNING,1,0));
    assert(!nsp_verified(NSP_UNKNOWN,1,0));
    assert(!nsp_verified(NSP_RUNNING,0,0));
    assert(!nsp_verified(NSP_RUNNING,1,1));
}

#ifdef _WIN32
int wmain(void) {
    test_parse_and_mapping();
    wchar_t temp_root[MAX_PATH],temp_dir[MAX_PATH],merula_dir[MAX_PATH],session_path[MAX_PATH],program[MAX_PATH];
    assert(GetTempPathW(MAX_PATH,temp_root)>0);
    swprintf(temp_dir,MAX_PATH,L"%lsmerula-nsp-ctl-%lu",temp_root,GetCurrentProcessId());
    CreateDirectoryW(temp_dir,NULL);
    swprintf(merula_dir,MAX_PATH,L"%ls\\Merula",temp_dir);
    CreateDirectoryW(merula_dir,NULL);
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",temp_dir));

    assert(GetModuleFileNameW(NULL,program,MAX_PATH)>0);
    swprintf(ini,MAX_PATH,L"%ls\\test.ini",temp_dir);
    assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",ini));
    assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",program,ini));

    /* Idle short-circuit: no session.json and unlocked => NSP_STOPPED without spawning. */
    assert(!nsp_session_marker_exists());
    assert(nsp_idle_without_session(0));
    assert(!nsp_idle_without_session(1));
    assert(nsp_control_dispatch(L"status")==NSP_STOPPED);

    /* Session marker present without reachable backend => fail-closed NSP_UNKNOWN. */
    swprintf(session_path,MAX_PATH,L"%ls\\session.json",merula_dir);
    HANDLE sf=CreateFileW(session_path,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
    assert(sf!=INVALID_HANDLE_VALUE);
    DWORD written=0;
    assert(WriteFile(sf,"{\"state\":\"running\"}",19,&written,NULL));
    CloseHandle(sf);
    assert(nsp_session_marker_exists());
    assert(!nsp_idle_without_session(0));
    assert(nsp_control_dispatch(L"status")==NSP_UNKNOWN);

    DeleteFileW(session_path);
    DeleteFileW(ini);
    RemoveDirectoryW(merula_dir);
    RemoveDirectoryW(temp_dir);
    puts("PASS nsp_control idle short-circuit, runtime.json parsing, staleness fail-closed, and unreachable backend fallback");
    return 0;
}
#else
int main(void) {
    test_parse_and_mapping();
    puts("PASS nsp_control pure runtime.json parsing, HTTP status check, and staleness fail-closed tests");
    return 0;
}
#endif
