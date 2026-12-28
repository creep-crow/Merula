// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef FSA_WEB_HOST_H
#define FSA_WEB_HOST_H
#include "web_contract.h"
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

typedef struct FSA_SockAddrIn {
    short sin_family;
    unsigned short sin_port;
    unsigned int sin_addr;
    char sin_zero[8];
} FSA_SockAddrIn;

typedef struct FSA_FdSet {
    unsigned int fd_count;
    UINT_PTR fd_array[64];
} FSA_FdSet;

typedef struct FSA_TimeVal {
    long tv_sec;
    long tv_usec;
} FSA_TimeVal;

static inline int fsa_web_http_status_is_200(const char *buf, size_t len) {
    if(!buf || len < 12u)return 0;
    if(memcmp(buf, "HTTP/1.1 200", 12u) != 0 && memcmp(buf, "HTTP/1.0 200", 12u) != 0)return 0;
    if(len > 12u && buf[12] != ' ' && buf[12] != '\r' && buf[12] != '\n')return 0;
    return 1;
}

static inline size_t fsa_web_format_status_request(unsigned short port, char *buf, size_t cap) {
    static const char prefix[] = "GET /api/web/status HTTP/1.1\r\nHost: 127.0.0.1:";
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
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    if(!ws2)return 0;
    typedef int (WINAPI *FnWSAStartup)(WORD, void *);
    typedef int (WINAPI *FnWSACleanup)(void);
    typedef int (WINAPI *FnWSAGetLastError)(void);
    typedef UINT_PTR (WINAPI *FnSocket)(int, int, int);
    typedef int (WINAPI *FnIoctlSocket)(UINT_PTR, long, unsigned long *);
    typedef int (WINAPI *FnConnect)(UINT_PTR, const void *, int);
    typedef int (WINAPI *FnSelect)(int, FSA_FdSet *, FSA_FdSet *, FSA_FdSet *, const FSA_TimeVal *);
    typedef int (WINAPI *FnGetSockOpt)(UINT_PTR, int, int, char *, int *);
    typedef int (WINAPI *FnSend)(UINT_PTR, const char *, int, int);
    typedef int (WINAPI *FnRecv)(UINT_PTR, char *, int, int);
    typedef int (WINAPI *FnCloseSocket)(UINT_PTR);

    FnWSAStartup pWSAStartup = NULL;
    FnWSACleanup pWSACleanup = NULL;
    FnWSAGetLastError pWSAGetLastError = NULL;
    FnSocket pSocket = NULL;
    FnIoctlSocket pIoctlSocket = NULL;
    FnConnect pConnect = NULL;
    FnSelect pSelect = NULL;
    FnGetSockOpt pGetSockOpt = NULL;
    FnSend pSend = NULL;
    FnRecv pRecv = NULL;
    FnCloseSocket pCloseSocket = NULL;

    FARPROC proc;
    proc = GetProcAddress(ws2, "WSAStartup"); memcpy(&pWSAStartup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "WSACleanup"); memcpy(&pWSACleanup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "WSAGetLastError"); memcpy(&pWSAGetLastError, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "socket"); memcpy(&pSocket, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "ioctlsocket"); memcpy(&pIoctlSocket, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "connect"); memcpy(&pConnect, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "select"); memcpy(&pSelect, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "getsockopt"); memcpy(&pGetSockOpt, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "send"); memcpy(&pSend, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "recv"); memcpy(&pRecv, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "closesocket"); memcpy(&pCloseSocket, &proc, sizeof(proc));

    if(!pWSAStartup || !pWSACleanup || !pWSAGetLastError || !pSocket || !pIoctlSocket ||
       !pConnect || !pSelect || !pGetSockOpt || !pSend || !pRecv || !pCloseSocket) {
        FreeLibrary(ws2);
        return 0;
    }

    unsigned char wsa_data[512];
    if(pWSAStartup(0x0202u, wsa_data) != 0) {
        FreeLibrary(ws2);
        return 0;
    }

    int ready = 0;
    ULONGLONG deadline = GetTickCount64() + (ULONGLONG)timeout_ms;
    UINT_PTR sock = pSocket(2 /* AF_INET */, 1 /* SOCK_STREAM */, 6 /* IPPROTO_TCP */);
    if(sock != (UINT_PTR)(~(UINT_PTR)0)) {
        unsigned long nonblock = 1;
        if(pIoctlSocket(sock, (long)0x8004667Eu /* FIONBIO */, &nonblock) == 0) {
            FSA_SockAddrIn addr;
            memset(&addr, 0, sizeof(addr));
            addr.sin_family = 2; /* AF_INET */
            addr.sin_port = (unsigned short)(((port & 0xFFu) << 8) | ((port >> 8) & 0xFFu));
            addr.sin_addr = 0x0100007Fu; /* 127.0.0.1 in network byte order */
            int connected = 0;
            int rc = pConnect(sock, &addr, (int)sizeof(addr));
            if(rc == 0) {
                connected = 1;
            } else {
                int err = pWSAGetLastError();
                if(err == 10035 /* WSAEWOULDBLOCK */ || err == 10036 /* WSAEINPROGRESS */) {
                    ULONGLONG now = GetTickCount64();
                    unsigned rem = now < deadline ? (unsigned)(deadline - now) : 0u;
                    FSA_FdSet wfds, efds;
                    wfds.fd_count = 1; wfds.fd_array[0] = sock;
                    efds.fd_count = 1; efds.fd_array[0] = sock;
                    FSA_TimeVal tv;
                    tv.tv_sec = (long)(rem / 1000u);
                    tv.tv_usec = (long)((rem % 1000u) * 1000u);
                    if(pSelect(0, NULL, &wfds, &efds, &tv) > 0 && wfds.fd_count > 0) {
                        int so_err = -1;
                        int opt_len = (int)sizeof(so_err);
                        if(pGetSockOpt(sock, 0xFFFF /* SOL_SOCKET */, 0x1007 /* SO_ERROR */, (char *)&so_err, &opt_len) == 0 && so_err == 0) {
                            connected = 1;
                        }
                    }
                }
            }

            if(connected) {
                char req[128];
                size_t req_len = fsa_web_format_status_request(port, req, sizeof(req));
                size_t sent_total = 0;
                int send_ok = req_len > 0u;
                while(send_ok && sent_total < req_len) {
                    int n = pSend(sock, req + sent_total, (int)(req_len - sent_total), 0);
                    if(n > 0) {
                        sent_total += (size_t)n;
                    } else {
                        int err = pWSAGetLastError();
                        if(err != 10035 /* WSAEWOULDBLOCK */) {
                            send_ok = 0;
                            break;
                        }
                        ULONGLONG now = GetTickCount64();
                        if(now >= deadline) {
                            send_ok = 0;
                            break;
                        }
                        unsigned rem = (unsigned)(deadline - now);
                        FSA_FdSet wfds, efds;
                        wfds.fd_count = 1; wfds.fd_array[0] = sock;
                        efds.fd_count = 1; efds.fd_array[0] = sock;
                        FSA_TimeVal tv;
                        tv.tv_sec = (long)(rem / 1000u);
                        tv.tv_usec = (long)((rem % 1000u) * 1000u);
                        if(pSelect(0, NULL, &wfds, &efds, &tv) <= 0 || wfds.fd_count == 0) {
                            send_ok = 0;
                            break;
                        }
                    }
                }

                if(send_ok) {
                    char resp[64];
                    size_t resp_len = 0;
                    while(resp_len < sizeof(resp)) {
                        ULONGLONG now = GetTickCount64();
                        if(now >= deadline)break;
                        unsigned rem = (unsigned)(deadline - now);
                        FSA_FdSet rfds, efds;
                        rfds.fd_count = 1; rfds.fd_array[0] = sock;
                        efds.fd_count = 1; efds.fd_array[0] = sock;
                        FSA_TimeVal tv;
                        tv.tv_sec = (long)(rem / 1000u);
                        tv.tv_usec = (long)((rem % 1000u) * 1000u);
                        int sel = pSelect(0, &rfds, NULL, &efds, &tv);
                        if(sel <= 0 || rfds.fd_count == 0)break;
                        int n = pRecv(sock, resp + resp_len, (int)(sizeof(resp) - resp_len), 0);
                        if(n > 0) {
                            resp_len += (size_t)n;
                            if(resp_len >= 13u || memchr(resp, '\n', resp_len) != NULL)break;
                        } else if(n == 0) {
                            break;
                        } else {
                            int err = pWSAGetLastError();
                            if(err != 10035 /* WSAEWOULDBLOCK */)break;
                        }
                    }
                    ready = fsa_web_http_status_is_200(resp, resp_len);
                }
            }
        }
        pCloseSocket(sock);
    }

    pWSACleanup();
    FreeLibrary(ws2);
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
