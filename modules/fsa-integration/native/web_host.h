// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef FSA_WEB_HOST_H
#define FSA_WEB_HOST_H
#include "web_contract.h"
#include "ws2_loopback.h"
#include <string.h>

#define FSA_WEB_HOST_PORT 8867u
#define FSA_WEB_READY_TIMEOUT_MS 3000u
#define FSA_WEB_READY_INTERVAL_MS 100u

typedef enum {
    FSA_WEB_ROUTE_HOME = 0,
    FSA_WEB_ROUTE_CONFIG = 1,
    FSA_WEB_ROUTE_CONFIG_SETUP = 2
} FSA_WebRoute;

typedef enum {
    FSA_WEB_WAIT_READY = 0,
    FSA_WEB_WAIT_TIMEOUT = 1,
    FSA_WEB_WAIT_CANCELLED = 2,
    FSA_WEB_WAIT_EXITED = 3
} FSA_WebWaitResult;

static inline const wchar_t *fsa_web_route_url(FSA_WebRoute route) {
    if(route == FSA_WEB_ROUTE_CONFIG_SETUP) return L"http://127.0.0.1:8867/configuration.html?setup=output";
    return route == FSA_WEB_ROUTE_CONFIG
        ? L"http://127.0.0.1:8867/configuration.html"
        : L"http://127.0.0.1:8867/";
}

typedef int (*FSA_WebProbeFn)(void *context);
typedef int (*FSA_WebCheckFn)(void *context);
typedef void (*FSA_WebSleepFn)(void *context, unsigned ms);
typedef ULONGLONG (*FSA_WebNowFn)(void *context);

static inline FSA_WebWaitResult fsa_web_wait_ready(
    FSA_WebProbeFn probe, void *probe_ctx,
    FSA_WebCheckFn is_cancelled, void *cancel_ctx,
    FSA_WebCheckFn is_exited, void *exit_ctx,
    FSA_WebSleepFn sleep_fn, void *sleep_ctx,
    FSA_WebNowFn now_fn, void *now_ctx,
    unsigned timeout_ms, unsigned interval_ms
) {
    if(!probe || !now_fn)return FSA_WEB_WAIT_TIMEOUT;
    if(interval_ms == 0)interval_ms = 1u;
    ULONGLONG start = now_fn(now_ctx);
    for(;;) {
        if(is_cancelled && is_cancelled(cancel_ctx))return FSA_WEB_WAIT_CANCELLED;
        if(probe(probe_ctx))return FSA_WEB_WAIT_READY;
        if(is_exited && is_exited(exit_ctx))return FSA_WEB_WAIT_EXITED;
        ULONGLONG elapsed = now_fn(now_ctx) - start;
        if(elapsed >= (ULONGLONG)timeout_ms)return FSA_WEB_WAIT_TIMEOUT;
        unsigned remaining = (unsigned)((ULONGLONG)timeout_ms - elapsed);
        unsigned step = remaining < interval_ms ? remaining : interval_ms;
        if(sleep_fn)sleep_fn(sleep_ctx, step);
    }
}

static inline int fsa_web_http_status_is_200(const char *buf, size_t len) {
    if(!buf || len < 12u)return 0;
    if(memcmp(buf, "HTTP/1.1 200", 12u) != 0 && memcmp(buf, "HTTP/1.0 200", 12u) != 0)return 0;
    if(len > 12u && buf[12] != ' ' && buf[12] != '\r' && buf[12] != '\n')return 0;
    return 1;
}

static inline size_t fsa_web_format_ready_request(unsigned short port, char *buf, size_t cap) {
    /* Readiness must not depend on backend IPC.  /api/web/status can block on
       the elevated audio backend for seconds while the HTTP host is healthy.
       Bootstrap is intentionally local and bounded for this handshake. */
    static const char prefix[] = "GET /api/web/bootstrap HTTP/1.1\r\nHost: 127.0.0.1:";
    static const char suffix[] = "\r\nConnection: close\r\n\r\n";
    char digits[6];
    size_t digit_count = 0;
    unsigned int p = (unsigned int)port;
    do {
        digits[digit_count++] = (char)('0' + (p % 10u));
        p /= 10u;
    } while(p > 0u && digit_count < sizeof(digits));
    size_t prefix_len = sizeof(prefix) - 1u;
    size_t suffix_len = sizeof(suffix) - 1u;
    size_t total = prefix_len + digit_count + suffix_len;
    if(!buf || total >= cap)return 0;
    memcpy(buf, prefix, prefix_len);
    for(size_t i = 0; i < digit_count; ++i) {
        buf[prefix_len + i] = digits[digit_count - 1u - i];
    }
    memcpy(buf + prefix_len + digit_count, suffix, suffix_len);
    buf[total] = '\0';
    return total;
}

static inline int fsa_web_probe_port(unsigned short port, unsigned timeout_ms) {
    FSA_Ws2Session ws2;
    if(!fsa_ws2_session_open(&ws2))return 0;

    int ready = 0;
    FSA_Ws2Timeout timeout = fsa_ws2_timeout_deadline(timeout_ms);
    UINT_PTR sock = fsa_ws2_loopback_connect(&ws2, port, &timeout);
    if(sock != FSA_WS2_INVALID_SOCKET) {
        char req[128];
        size_t req_len = fsa_web_format_ready_request(port, req, sizeof(req));
        if(req_len > 0u && fsa_ws2_send_all(&ws2, sock, req, req_len, &timeout)) {
            char resp[64];
            size_t resp_len = fsa_ws2_recv_until(&ws2, sock, &timeout, resp, sizeof(resp), 13u, '\n');
            ready = fsa_web_http_status_is_200(resp, resp_len);
        }
        fsa_ws2_loopback_close(&ws2, sock);
    }

    fsa_ws2_session_close(&ws2);
    return ready;
}

static inline BOOL fsa_web_spawn(const wchar_t *exe,wchar_t *command,PROCESS_INFORMATION *child,DWORD *stage) {
    *stage=1;
    STARTUPINFOW startup={.cb=sizeof(startup)};
    startup.lpDesktop=L"winsta0\\default";
    HANDLE own=NULL;TOKEN_ELEVATION elevation={0};DWORD length=0;
    if(!OpenProcessToken(GetCurrentProcess(),TOKEN_QUERY,&own))return FALSE;
    *stage=2;BOOL queried=GetTokenInformation(own,TokenElevation,&elevation,sizeof(elevation),&length);CloseHandle(own);
    if(!queried)return FALSE;
    if(!elevation.TokenIsElevated){*stage=3;return CreateProcessW(exe,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,child);}
    /* The HTTP service must not inherit FSA's administrator token. */
    DWORD pid=0;GetWindowThreadProcessId(GetShellWindow(),&pid);
    *stage=4;HANDLE shell=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,FALSE,pid),token=NULL,primary=NULL;
    BOOL result=FALSE;
    if(shell){
        *stage=5;
        if(OpenProcessToken(shell,TOKEN_QUERY|TOKEN_DUPLICATE,&token)){
            *stage=6;
            if(DuplicateTokenEx(token,MAXIMUM_ALLOWED,NULL,SecurityImpersonation,TokenPrimary,&primary)){
                *stage=7;result=CreateProcessWithTokenW(primary,0,exe,command,CREATE_NO_WINDOW,NULL,NULL,&startup,child);
            }
        }
    }
    DWORD error=GetLastError();
    if(primary)CloseHandle(primary);if(token)CloseHandle(token);if(shell)CloseHandle(shell);
    SetLastError(error);
    return result;
}
#endif
