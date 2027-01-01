// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include <windows.h>
#undef NDEBUG
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include "web_host.h"

typedef struct {
    ULONGLONG now;
    int probes;
    int ready_at;
    int cancel_at;
    int exit_at;
    unsigned sleeps;
} FakeWait;

static int fake_probe(void *ctx) {
    FakeWait *w = (FakeWait *)ctx;
    w->probes++;
    return w->ready_at > 0 && w->probes >= w->ready_at;
}
static int fake_cancel(void *ctx) {
    FakeWait *w = (FakeWait *)ctx;
    return w->cancel_at > 0 && w->probes >= w->cancel_at;
}
static int fake_exit(void *ctx) {
    FakeWait *w = (FakeWait *)ctx;
    return w->exit_at > 0 && w->probes >= w->exit_at;
}
static void fake_sleep(void *ctx, unsigned ms) {
    FakeWait *w = (FakeWait *)ctx;
    w->now += ms;
    w->sleeps++;
}
static ULONGLONG fake_now(void *ctx) {
    return ((FakeWait *)ctx)->now;
}

typedef int (WINAPI *TestFnWSAStartup)(WORD, void *);
typedef int (WINAPI *TestFnWSACleanup)(void);
typedef UINT_PTR (WINAPI *TestFnSocket)(int, int, int);
typedef int (WINAPI *TestFnBind)(UINT_PTR, const void *, int);
typedef int (WINAPI *TestFnListen)(UINT_PTR, int);
typedef UINT_PTR (WINAPI *TestFnAccept)(UINT_PTR, void *, int *);
typedef int (WINAPI *TestFnGetSockName)(UINT_PTR, void *, int *);
typedef int (WINAPI *TestFnRecv)(UINT_PTR, char *, int, int);
typedef int (WINAPI *TestFnSend)(UINT_PTR, const char *, int, int);
typedef int (WINAPI *TestFnCloseSocket)(UINT_PTR);

typedef struct {
    UINT_PTR listen_sock;
    TestFnAccept pAccept;
    TestFnRecv pRecv;
    TestFnSend pSend;
    TestFnCloseSocket pCloseSocket;
    const char *reply;
    unsigned hold_ms;
    int saw_ready_request;
} FakeHttpServer;

static DWORD WINAPI fake_http_server_thread(LPVOID param) {
    FakeHttpServer *srv = (FakeHttpServer *)param;
    UINT_PTR client = srv->pAccept(srv->listen_sock, NULL, NULL);
    if(client != (UINT_PTR)(~(UINT_PTR)0)) {
        char req[256];
        int n = srv->pRecv(client, req, (int)sizeof(req) - 1, 0);
        if(n > 0) {
            req[n] = '\0';
            if(strncmp(req, "GET /api/web/bootstrap HTTP/1.1\r\n", 33) == 0 &&
               strstr(req, "Host: 127.0.0.1:") != NULL) {
                srv->saw_ready_request = 1;
            }
        }
        if(srv->hold_ms > 0) {
            Sleep(srv->hold_ms);
        }
        if(srv->reply) {
            srv->pSend(client, srv->reply, (int)strlen(srv->reply), 0);
        }
        srv->pCloseSocket(client);
    }
    return 0;
}

static void run_probe_socket_case(const char *reply, unsigned hold_ms, unsigned probe_timeout_ms, int expected_ready, int expect_ready_req) {
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    assert(ws2 != NULL);
    TestFnWSAStartup pWSAStartup = NULL;
    TestFnWSACleanup pWSACleanup = NULL;
    TestFnSocket pSocket = NULL;
    TestFnBind pBind = NULL;
    TestFnListen pListen = NULL;
    TestFnAccept pAccept = NULL;
    TestFnGetSockName pGetSockName = NULL;
    TestFnRecv pRecv = NULL;
    TestFnSend pSend = NULL;
    TestFnCloseSocket pCloseSocket = NULL;

    FARPROC proc;
    proc = GetProcAddress(ws2, "WSAStartup"); memcpy(&pWSAStartup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "WSACleanup"); memcpy(&pWSACleanup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "socket"); memcpy(&pSocket, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "bind"); memcpy(&pBind, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "listen"); memcpy(&pListen, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "accept"); memcpy(&pAccept, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "getsockname"); memcpy(&pGetSockName, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "recv"); memcpy(&pRecv, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "send"); memcpy(&pSend, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "closesocket"); memcpy(&pCloseSocket, &proc, sizeof(proc));
    assert(pWSAStartup && pWSACleanup && pSocket && pBind && pListen && pAccept && pGetSockName && pRecv && pSend && pCloseSocket);

    unsigned char wsa_data[512];
    assert(pWSAStartup(0x0202u, wsa_data) == 0);

    UINT_PTR listen_sock = pSocket(2 /* AF_INET */, 1 /* SOCK_STREAM */, 6 /* IPPROTO_TCP */);
    assert(listen_sock != (UINT_PTR)(~(UINT_PTR)0));

    FSA_SockAddrIn addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = 2; /* AF_INET */
    addr.sin_port = 0;   /* ephemeral port */
    addr.sin_addr = 0x0100007Fu; /* 127.0.0.1 */
    assert(pBind(listen_sock, &addr, (int)sizeof(addr)) == 0);
    assert(pListen(listen_sock, 1) == 0);

    int addr_len = (int)sizeof(addr);
    assert(pGetSockName(listen_sock, &addr, &addr_len) == 0);
    unsigned short port = (unsigned short)(((addr.sin_port & 0xFFu) << 8) | ((addr.sin_port >> 8) & 0xFFu));
    assert(port > 0u);

    FakeHttpServer srv = {
        .listen_sock = listen_sock,
        .pAccept = pAccept,
        .pRecv = pRecv,
        .pSend = pSend,
        .pCloseSocket = pCloseSocket,
        .reply = reply,
        .hold_ms = hold_ms,
        .saw_ready_request = 0
    };
    HANDLE thread = CreateThread(NULL, 0, fake_http_server_thread, &srv, 0, NULL);
    assert(thread != NULL);

    int got = fsa_web_probe_port(port, probe_timeout_ms);
    assert(got == expected_ready);

    WaitForSingleObject(thread, 2000);
    CloseHandle(thread);
    if(expect_ready_req) {
        assert(srv.saw_ready_request == 1);
    }

    pCloseSocket(listen_sock);
    pWSACleanup();
    FreeLibrary(ws2);
}

int main(void) {
    assert(!wcscmp(fsa_web_route_url(FSA_WEB_ROUTE_HOME), L"http://127.0.0.1:8867/"));
    assert(!wcscmp(fsa_web_route_url(FSA_WEB_ROUTE_CONFIG), L"http://127.0.0.1:8867/configuration.html"));
    assert(!wcscmp(fsa_web_route_url(FSA_WEB_ROUTE_CONFIG_SETUP), L"http://127.0.0.1:8867/configuration.html?setup=output"));

    FakeWait immediate = {.now = 1000, .ready_at = 1};
    assert(fsa_web_wait_ready(fake_probe, &immediate, fake_cancel, &immediate, fake_exit, &immediate, fake_sleep, &immediate, fake_now, &immediate, FSA_WEB_READY_TIMEOUT_MS, FSA_WEB_READY_INTERVAL_MS) == FSA_WEB_WAIT_READY);
    assert(immediate.probes == 1 && immediate.sleeps == 0);

    FakeWait delayed = {.now = 1000, .ready_at = 4};
    assert(fsa_web_wait_ready(fake_probe, &delayed, fake_cancel, &delayed, fake_exit, &delayed, fake_sleep, &delayed, fake_now, &delayed, FSA_WEB_READY_TIMEOUT_MS, FSA_WEB_READY_INTERVAL_MS) == FSA_WEB_WAIT_READY);
    assert(delayed.probes == 4 && delayed.sleeps == 3 && delayed.now == 1300);

    FakeWait timed_out = {.now = 1000};
    assert(fsa_web_wait_ready(fake_probe, &timed_out, fake_cancel, &timed_out, fake_exit, &timed_out, fake_sleep, &timed_out, fake_now, &timed_out, FSA_WEB_READY_TIMEOUT_MS, FSA_WEB_READY_INTERVAL_MS) == FSA_WEB_WAIT_TIMEOUT);
    assert(timed_out.now - 1000 == FSA_WEB_READY_TIMEOUT_MS && timed_out.sleeps == 30);

    FakeWait cancelled = {.now = 1000, .cancel_at = 2};
    assert(fsa_web_wait_ready(fake_probe, &cancelled, fake_cancel, &cancelled, fake_exit, &cancelled, fake_sleep, &cancelled, fake_now, &cancelled, FSA_WEB_READY_TIMEOUT_MS, FSA_WEB_READY_INTERVAL_MS) == FSA_WEB_WAIT_CANCELLED);
    assert(cancelled.probes == 2 && cancelled.sleeps == 2);

    FakeWait exited = {.now = 1000, .exit_at = 2};
    assert(fsa_web_wait_ready(fake_probe, &exited, fake_cancel, &exited, fake_exit, &exited, fake_sleep, &exited, fake_now, &exited, FSA_WEB_READY_TIMEOUT_MS, FSA_WEB_READY_INTERVAL_MS) == FSA_WEB_WAIT_EXITED);
    assert(exited.probes == 2 && exited.sleeps == 1);

    assert(fsa_web_http_status_is_200("HTTP/1.1 200 OK\r\n", 17u) == 1);
    assert(fsa_web_http_status_is_200("HTTP/1.0 200 OK\r\n", 17u) == 1);
    assert(fsa_web_http_status_is_200("HTTP/1.1 200\r\n", 14u) == 1);
    assert(fsa_web_http_status_is_200("HTTP/1.1 503 Service Unavailable\r\n", 34u) == 0);
    assert(fsa_web_http_status_is_200("HTTP/1.1 404 Not Found\r\n", 24u) == 0);
    assert(fsa_web_http_status_is_200("HTTP/1.1 2000\r\n", 15u) == 0);
    assert(fsa_web_http_status_is_200("", 0u) == 0);

    char req_buf[128];
    size_t req_len = fsa_web_format_ready_request(8867u, req_buf, sizeof(req_buf));
    assert(req_len == strlen("GET /api/web/bootstrap HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nConnection: close\r\n\r\n"));
    assert(strcmp(req_buf, "GET /api/web/bootstrap HTTP/1.1\r\nHost: 127.0.0.1:8867\r\nConnection: close\r\n\r\n") == 0);

    /* Open TCP socket that sends nothing within timeout must return 0. */
    run_probe_socket_case(NULL, 250u, 80u, 0, 1);
    /* Open TCP socket returning non-200 HTTP status must return 0. */
    run_probe_socket_case("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n", 0u, 500u, 0, 1);
    /* Open TCP socket replying HTTP/1.1 200 to /api/web/bootstrap must return 1. */
    run_probe_socket_case("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}", 0u, 500u, 1, 1);
    /* Open TCP socket replying HTTP/1.0 200 must also return 1. */
    run_probe_socket_case("HTTP/1.0 200 OK\r\n\r\n{}", 0u, 500u, 1, 1);

    assert(offsetof(FSA_WebSnapshot,observedMs)==40);
    assert(offsetof(FSA_WebSnapshot,endpoint)==48);
    assert(sizeof(FSA_WebSnapshot)==2352);
    puts("PASS web route URLs, bounded readiness handshake, HTTP 200 readiness probe, pointer-free management snapshot ABI");
    return 0;
}
