#ifndef FSA_WS2_LOOPBACK_H
#define FSA_WS2_LOOPBACK_H

#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32

#define FSA_WS2_INVALID_SOCKET ((UINT_PTR)(~(UINT_PTR)0))

typedef struct FSA_Ws2SockAddrIn {
    short sin_family;
    unsigned short sin_port;
    unsigned int sin_addr;
    char sin_zero[8];
} FSA_Ws2SockAddrIn;

typedef FSA_Ws2SockAddrIn FSA_SockAddrIn;

typedef struct FSA_Ws2FdSet {
    unsigned int fd_count;
    UINT_PTR fd_array[64];
} FSA_Ws2FdSet;

typedef struct FSA_Ws2TimeVal {
    long tv_sec;
    long tv_usec;
} FSA_Ws2TimeVal;

typedef int (WINAPI *FSA_Ws2FnWSAStartup)(WORD, void *);
typedef int (WINAPI *FSA_Ws2FnWSACleanup)(void);
typedef int (WINAPI *FSA_Ws2FnWSAGetLastError)(void);
typedef UINT_PTR (WINAPI *FSA_Ws2FnSocket)(int, int, int);
typedef int (WINAPI *FSA_Ws2FnIoctlSocket)(UINT_PTR, long, unsigned long *);
typedef int (WINAPI *FSA_Ws2FnConnect)(UINT_PTR, const void *, int);
typedef int (WINAPI *FSA_Ws2FnSelect)(int, FSA_Ws2FdSet *, FSA_Ws2FdSet *, FSA_Ws2FdSet *, const FSA_Ws2TimeVal *);
typedef int (WINAPI *FSA_Ws2FnGetSockOpt)(UINT_PTR, int, int, char *, int *);
typedef int (WINAPI *FSA_Ws2FnSend)(UINT_PTR, const char *, int, int);
typedef int (WINAPI *FSA_Ws2FnRecv)(UINT_PTR, char *, int, int);
typedef int (WINAPI *FSA_Ws2FnCloseSocket)(UINT_PTR);

typedef struct FSA_Ws2Session {
    HMODULE module;
    FSA_Ws2FnWSAStartup pWSAStartup;
    FSA_Ws2FnWSACleanup pWSACleanup;
    FSA_Ws2FnWSAGetLastError pWSAGetLastError;
    FSA_Ws2FnSocket pSocket;
    FSA_Ws2FnIoctlSocket pIoctlSocket;
    FSA_Ws2FnConnect pConnect;
    FSA_Ws2FnSelect pSelect;
    FSA_Ws2FnGetSockOpt pGetSockOpt;
    FSA_Ws2FnSend pSend;
    FSA_Ws2FnRecv pRecv;
    FSA_Ws2FnCloseSocket pCloseSocket;
} FSA_Ws2Session;

typedef enum FSA_Ws2TimeoutMode {
    FSA_WS2_TIMEOUT_PER_OP = 0,
    FSA_WS2_TIMEOUT_DEADLINE = 1
} FSA_Ws2TimeoutMode;

typedef struct FSA_Ws2Timeout {
    FSA_Ws2TimeoutMode mode;
    unsigned per_op_ms;
    ULONGLONG deadline_ms;
} FSA_Ws2Timeout;

static inline FSA_Ws2Timeout fsa_ws2_timeout_per_op(unsigned timeout_ms) {
    FSA_Ws2Timeout t = {FSA_WS2_TIMEOUT_PER_OP, timeout_ms, 0};
    return t;
}

static inline FSA_Ws2Timeout fsa_ws2_timeout_deadline(unsigned timeout_ms) {
    FSA_Ws2Timeout t = {FSA_WS2_TIMEOUT_DEADLINE, 0, GetTickCount64() + (ULONGLONG)timeout_ms};
    return t;
}

static inline int fsa_ws2_compute_timeval(
    const FSA_Ws2Timeout *timeout,
    int allow_zero_remaining,
    FSA_Ws2TimeVal *tv
) {
    unsigned rem_ms = 0u;
    if(!timeout || !tv)return 0;
    if(timeout->mode == FSA_WS2_TIMEOUT_DEADLINE) {
        ULONGLONG now = GetTickCount64();
        if(now >= timeout->deadline_ms) {
            if(!allow_zero_remaining)return 0;
            rem_ms = 0u;
        } else {
            rem_ms = (unsigned)(timeout->deadline_ms - now);
        }
    } else {
        rem_ms = timeout->per_op_ms;
    }
    tv->tv_sec = (long)(rem_ms / 1000u);
    tv->tv_usec = (long)((rem_ms % 1000u) * 1000u);
    return 1;
}

static inline int fsa_ws2_session_open(FSA_Ws2Session *session) {
    if(!session)return 0;
    memset(session, 0, sizeof(*session));

    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    if(!ws2)return 0;

    FARPROC proc;
    proc = GetProcAddress(ws2, "WSAStartup"); memcpy(&session->pWSAStartup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "WSACleanup"); memcpy(&session->pWSACleanup, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "WSAGetLastError"); memcpy(&session->pWSAGetLastError, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "socket"); memcpy(&session->pSocket, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "ioctlsocket"); memcpy(&session->pIoctlSocket, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "connect"); memcpy(&session->pConnect, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "select"); memcpy(&session->pSelect, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "getsockopt"); memcpy(&session->pGetSockOpt, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "send"); memcpy(&session->pSend, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "recv"); memcpy(&session->pRecv, &proc, sizeof(proc));
    proc = GetProcAddress(ws2, "closesocket"); memcpy(&session->pCloseSocket, &proc, sizeof(proc));

    if(!session->pWSAStartup || !session->pWSACleanup || !session->pWSAGetLastError ||
       !session->pSocket || !session->pIoctlSocket || !session->pConnect ||
       !session->pSelect || !session->pGetSockOpt || !session->pSend ||
       !session->pRecv || !session->pCloseSocket) {
        FreeLibrary(ws2);
        memset(session, 0, sizeof(*session));
        return 0;
    }

    unsigned char wsa_data[512];
    if(session->pWSAStartup(0x0202u, wsa_data) != 0) {
        FreeLibrary(ws2);
        memset(session, 0, sizeof(*session));
        return 0;
    }

    session->module = ws2;
    return 1;
}

static inline void fsa_ws2_session_close(FSA_Ws2Session *session) {
    if(!session || !session->module)return;
    if(session->pWSACleanup) {
        session->pWSACleanup();
    }
    FreeLibrary(session->module);
    memset(session, 0, sizeof(*session));
}

static inline void fsa_ws2_loopback_close(const FSA_Ws2Session *session, UINT_PTR sock) {
    if(session && session->pCloseSocket && sock != FSA_WS2_INVALID_SOCKET) {
        session->pCloseSocket(sock);
    }
}

static inline UINT_PTR fsa_ws2_loopback_connect(
    const FSA_Ws2Session *session,
    unsigned short port,
    const FSA_Ws2Timeout *timeout
) {
    if(!session || !session->module || !timeout)return FSA_WS2_INVALID_SOCKET;

    UINT_PTR sock = session->pSocket(2 /* AF_INET */, 1 /* SOCK_STREAM */, 6 /* IPPROTO_TCP */);
    if(sock == FSA_WS2_INVALID_SOCKET)return FSA_WS2_INVALID_SOCKET;

    unsigned long nonblock = 1;
    int connected = 0;
    if(session->pIoctlSocket(sock, (long)0x8004667Eu /* FIONBIO */, &nonblock) == 0) {
        FSA_Ws2SockAddrIn addr;
        memset(&addr, 0, sizeof(addr));
        addr.sin_family = 2; /* AF_INET */
        addr.sin_port = (unsigned short)(((port & 0xFFu) << 8) | ((port >> 8) & 0xFFu));
        addr.sin_addr = 0x0100007Fu; /* 127.0.0.1 in network byte order */

        int rc = session->pConnect(sock, &addr, (int)sizeof(addr));
        if(rc == 0) {
            connected = 1;
        } else {
            int err = session->pWSAGetLastError();
            if(err == 10035 /* WSAEWOULDBLOCK */ || err == 10036 /* WSAEINPROGRESS */) {
                FSA_Ws2FdSet wfds, efds;
                wfds.fd_count = 1; wfds.fd_array[0] = sock;
                efds.fd_count = 1; efds.fd_array[0] = sock;
                FSA_Ws2TimeVal tv;
                if(fsa_ws2_compute_timeval(timeout, 1, &tv) &&
                   session->pSelect(0, NULL, &wfds, &efds, &tv) > 0 &&
                   wfds.fd_count > 0) {
                    int so_err = -1;
                    int opt_len = (int)sizeof(so_err);
                    if(session->pGetSockOpt(
                           sock, 0xFFFF /* SOL_SOCKET */, 0x1007 /* SO_ERROR */,
                           (char *)&so_err, &opt_len) == 0 && so_err == 0) {
                        connected = 1;
                    }
                }
            }
        }
    }

    if(!connected) {
        session->pCloseSocket(sock);
        return FSA_WS2_INVALID_SOCKET;
    }
    return sock;
}

static inline int fsa_ws2_send_all(
    const FSA_Ws2Session *session,
    UINT_PTR sock,
    const char *data,
    size_t len,
    const FSA_Ws2Timeout *timeout
) {
    if(!session || !session->module || sock == FSA_WS2_INVALID_SOCKET || (!data && len > 0u) || !timeout) {
        return 0;
    }

    size_t sent = 0;
    while(sent < len) {
        if(timeout->mode == FSA_WS2_TIMEOUT_PER_OP) {
            FSA_Ws2FdSet wfds, efds;
            wfds.fd_count = 1; wfds.fd_array[0] = sock;
            efds.fd_count = 1; efds.fd_array[0] = sock;
            FSA_Ws2TimeVal tv;
            if(!fsa_ws2_compute_timeval(timeout, 0, &tv))return 0;
            if(session->pSelect(0, NULL, &wfds, &efds, &tv) <= 0 || wfds.fd_count == 0)return 0;
        }

        size_t chunk = len - sent;
        if(chunk > (size_t)0x7fffffffu)chunk = (size_t)0x7fffffffu;
        int n = session->pSend(sock, data + sent, (int)chunk, 0);
        if(n > 0) {
            sent += (size_t)n;
            continue;
        }
        if(n == 0)return 0;
        if(session->pWSAGetLastError() != 10035 /* WSAEWOULDBLOCK */)return 0;

        if(timeout->mode == FSA_WS2_TIMEOUT_DEADLINE) {
            FSA_Ws2FdSet wfds, efds;
            wfds.fd_count = 1; wfds.fd_array[0] = sock;
            efds.fd_count = 1; efds.fd_array[0] = sock;
            FSA_Ws2TimeVal tv;
            if(!fsa_ws2_compute_timeval(timeout, 0, &tv))return 0;
            if(session->pSelect(0, NULL, &wfds, &efds, &tv) <= 0 || wfds.fd_count == 0)return 0;
        }
    }
    return 1;
}

static inline int fsa_ws2_recv_all_dynamic(
    const FSA_Ws2Session *session,
    UINT_PTR sock,
    const FSA_Ws2Timeout *timeout,
    size_t initial_cap,
    size_t max_cap,
    char **out_buf,
    size_t *out_len
) {
    if(out_buf)*out_buf = NULL;
    if(out_len)*out_len = 0;
    if(!session || !session->module || sock == FSA_WS2_INVALID_SOCKET || !timeout ||
       !out_buf || !out_len || initial_cap < 2u || max_cap < initial_cap) {
        return 0;
    }

    size_t cap = initial_cap;
    char *buf = (char *)malloc(cap);
    if(!buf)return 0;

    size_t total = 0;
    int eof_seen = 0;
    for(;;) {
        if(total >= cap - 1u) {
            if(cap >= max_cap) {
                eof_seen = 0;
                break;
            }
            size_t next_cap = cap * 2u;
            if(next_cap < cap || next_cap > max_cap)next_cap = max_cap;
            char *grown = (char *)realloc(buf, next_cap);
            if(!grown) {
                eof_seen = 0;
                break;
            }
            buf = grown;
            cap = next_cap;
        }

        FSA_Ws2FdSet rfds, efds;
        rfds.fd_count = 1; rfds.fd_array[0] = sock;
        efds.fd_count = 1; efds.fd_array[0] = sock;
        FSA_Ws2TimeVal tv;
        if(!fsa_ws2_compute_timeval(timeout, 0, &tv)) {
            eof_seen = 0;
            break;
        }
        int ready = session->pSelect(0, &rfds, NULL, &efds, &tv);
        if(ready <= 0 || rfds.fd_count == 0) {
            eof_seen = 0;
            break;
        }

        size_t avail = cap - 1u - total;
        if(avail > (size_t)0x7fffffffu)avail = (size_t)0x7fffffffu;
        int n = session->pRecv(sock, buf + total, (int)avail, 0);
        if(n < 0) {
            if(session->pWSAGetLastError() == 10035 /* WSAEWOULDBLOCK */)continue;
            eof_seen = 0;
            break;
        }
        if(n == 0) {
            eof_seen = 1;
            break;
        }
        total += (size_t)n;
    }

    if(eof_seen && total > 0u) {
        buf[total] = '\0';
        *out_buf = buf;
        *out_len = total;
        return 1;
    }

    free(buf);
    return 0;
}

static inline size_t fsa_ws2_recv_until(
    const FSA_Ws2Session *session,
    UINT_PTR sock,
    const FSA_Ws2Timeout *timeout,
    char *buf,
    size_t cap,
    size_t min_bytes,
    int stop_char
) {
    if(!session || !session->module || sock == FSA_WS2_INVALID_SOCKET || !timeout || !buf || cap == 0u) {
        return 0;
    }

    size_t total = 0;
    while(total < cap) {
        FSA_Ws2TimeVal tv;
        if(!fsa_ws2_compute_timeval(timeout, 0, &tv))break;

        FSA_Ws2FdSet rfds, efds;
        rfds.fd_count = 1; rfds.fd_array[0] = sock;
        efds.fd_count = 1; efds.fd_array[0] = sock;
        int sel = session->pSelect(0, &rfds, NULL, &efds, &tv);
        if(sel <= 0 || rfds.fd_count == 0)break;

        size_t avail = cap - total;
        if(avail > (size_t)0x7fffffffu)avail = (size_t)0x7fffffffu;
        int n = session->pRecv(sock, buf + total, (int)avail, 0);
        if(n > 0) {
            total += (size_t)n;
            if((min_bytes > 0u && total >= min_bytes) ||
               (stop_char >= 0 && memchr(buf, stop_char, total) != NULL)) {
                break;
            }
        } else if(n == 0) {
            break;
        } else {
            if(session->pWSAGetLastError() != 10035 /* WSAEWOULDBLOCK */)break;
        }
    }
    return total;
}

#endif /* _WIN32 */
#endif /* FSA_WS2_LOOPBACK_H */
