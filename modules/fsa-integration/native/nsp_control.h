// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
/* Worker-only bridge. Files are observations, never proof that Hook is off. */
#include <string.h>
#include <stdint.h>
static const char *nsp_json_skip_ws(const char *p) {
    while(*p==' ' || *p=='\t' || *p=='\r' || *p=='\n')p++;
    return p;
}
static const char *nsp_json_skip_string(const char *p) {
    if(*p!='"')return NULL;
    p++;
    while(*p){
        if(*p=='\\'){if(!p[1])return NULL;p+=2;continue;}
        if(*p=='"')return p+1;
        p++;
    }
    return NULL;
}
static const char *nsp_json_find_value(const char *json,const char *key) {
    if(!json || !key || !key[0])return NULL;
    size_t key_len=strlen(key);
    const char *p=nsp_json_skip_ws(json);
    if(*p!='{')return NULL;
    p++;
    int depth=1;
    while(*p && depth>0){
        p=nsp_json_skip_ws(p);
        if(!*p)return NULL;
        if(*p=='{'){depth++;p++;continue;}
        if(*p=='}'){depth--;p++;continue;}
        if(*p=='['){depth++;p++;continue;}
        if(*p==']'){depth--;p++;continue;}
        if(*p=='"'){
            const char *start=p+1;
            const char *end=nsp_json_skip_string(p);
            if(!end)return NULL;
            size_t len=(size_t)((end-1)-start);
            p=nsp_json_skip_ws(end);
            if(depth==1 && *p==':'){
                p=nsp_json_skip_ws(p+1);
                if(len==key_len && !memcmp(start,key,key_len))return p;
            }
            continue;
        }
        p++;
    }
    return NULL;
}
static int nsp_json_find_string(const char *json,const char *key,char *out,size_t out_cap) {
    if(!out || out_cap<2)return 0;
    const char *p=nsp_json_find_value(json,key);
    if(!p || *p!='"')return 0;
    p++;
    size_t n=0;
    while(*p && *p!='"'){
        unsigned char ch=(unsigned char)*p;
        if(ch<0x20 || ch=='\\' || n+1>=out_cap)return 0;
        out[n++]=(char)ch;
        p++;
    }
    if(*p!='"')return 0;
    out[n]=0;
    return 1;
}
static int nsp_json_find_u64(const char *json,const char *key,uint64_t *out) {
    if(!out)return 0;
    const char *p=nsp_json_find_value(json,key);
    if(!p || *p<'0' || *p>'9')return 0;
    uint64_t value=0;
    while(*p>='0' && *p<='9'){
        uint64_t digit=(uint64_t)(*p-'0');
        if(value>(UINT64_MAX-digit)/10ULL)return 0;
        value=value*10ULL+digit;
        p++;
    }
    if(*p=='.' || *p=='e' || *p=='E')return 0;
    *out=value;
    return 1;
}
static int nsp_parse_runtime_json(const char *json,unsigned short *port,char *token,size_t token_cap) {
    uint64_t raw_port=0;
    if(!port || !nsp_json_find_u64(json,"port",&raw_port) || raw_port==0 || raw_port>65535ULL)return 0;
    if(!nsp_json_find_string(json,"token",token,token_cap) || !token[0])return 0;
    for(const char *p=token;*p;p++){
        unsigned char ch=(unsigned char)*p;
        if(ch<=0x20 || ch>=0x7f)return 0;
    }
    *port=(unsigned short)raw_port;
    return 1;
}
static int nsp_http_status_ok_body(const char *response,size_t len,const char **body_out) {
    if(!response || !body_out || len<16)return 0;
    if(memcmp(response,"HTTP/1.1 200",12) && memcmp(response,"HTTP/1.0 200",12))return 0;
    if(response[12]!=' ' && response[12]!='\r')return 0;
    const char *sep=strstr(response,"\r\n\r\n");
    if(!sep)return 0;
    *body_out=sep+4;
    return 1;
}
static int nsp_map_status_response(const char *body,uint64_t now_seconds) {
    uint64_t checked=0;
    if(!nsp_json_find_u64(body,"checkedAt",&checked))return NSP_UNKNOWN;
    if(now_seconds<checked || now_seconds-checked>5ULL)return NSP_UNKNOWN;
    char state[48];
    if(!nsp_json_find_string(body,"sessionState",state,sizeof(state)))return NSP_UNKNOWN;
    if(!strcmp(state,"running"))return NSP_RUNNING;
    if(!strcmp(state,"idle") || !strcmp(state,"stopped"))return NSP_STOPPED;
    if(!strcmp(state,"starting") || !strcmp(state,"stopping"))return NSP_BUSY;
    return NSP_UNKNOWN;
}
#ifdef _WIN32
#include "nsp_playback.h"
static LONG nsp_requested;
static LONG nsp_ui_locked;
static LONG nsp_next_mode=-1;
static HANDLE nsp_emergency_process;
static HANDLE nsp_pending_control;
static void nsp_queue_request(LONG request) {
    LONG previous=InterlockedCompareExchange(&nsp_requested,0,0);
    while(previous<request){
        LONG observed=InterlockedCompareExchange(&nsp_requested,request,previous);
        if(observed==previous)return;
        previous=observed;
    }
}
/* Only the native scheduler is supported. Reject retired/unknown selections;
   a missing executable must never silently launch a legacy host. */
static int nsp_program(wchar_t *program) {
    wchar_t script[MAX_PATH],scheduler[32];
    GetPrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",scheduler,32,ini);
    if(_wcsicmp(scheduler,L"Zig"))return 0;
    GetPrivateProfileStringW(L"NSP",L"ControlExecutable",L"",program,MAX_PATH,ini);
    if(program[0])return !wcschr(program,L'"');
    wcscpy(script,ini);
    wchar_t *slash=wcsrchr(script,L'\\');if(!slash)slash=wcsrchr(script,L'/');
    if(!slash)return 0;*slash=0;
    wchar_t relative[2*MAX_PATH];
    swprintf(relative,2*MAX_PATH,L"%ls\\..\\nsp-product\\merula-scheduler.exe",script);
    DWORD length=GetFullPathNameW(relative,MAX_PATH,program,NULL);
    return length>0 && length<MAX_PATH && !wcschr(program,L'"');
}
/* Emergency dispatch bypasses the potentially blocked arbitration worker. The
   short-lived adapter verifies the target instance before calling native stop. */
static int nsp_emergency_dispatch(void) {
    if(nsp_emergency_process){
        if(WaitForSingleObject(nsp_emergency_process,0)==WAIT_TIMEOUT)return 1;
        CloseHandle(nsp_emergency_process);nsp_emergency_process=NULL;
    }
    wchar_t program[MAX_PATH],command[2048];
    if(!nsp_program(program))return 0;
    swprintf(command,2048,L"\"%ls\" emergency-stop",program);
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(!CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child))return 0;
    CloseHandle(child.hThread);nsp_emergency_process=child.hProcess;return 1;
}
static int nsp_configured(void) {
    wchar_t program[MAX_PATH];
    return nsp_program(program) && GetFileAttributesW(program)!=INVALID_FILE_ATTRIBUTES;
}
/* Network service follows FSA lifetime; this does not select a format or Hook. */
static void nsp_standby_dispatch(void) {
    wchar_t program[MAX_PATH],command[4096];
    if(!nsp_program(program))return;
    swprintf(command,4096,L"\"%ls\" standby-start --owner-pid %lu",program,GetCurrentProcessId());
    if(!nsp_append_playback(command,4096,ini))return;
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child)){
        CloseHandle(child.hThread);CloseHandle(child.hProcess);
    }
}
static int nsp_session_marker_exists(void) {
    wchar_t local[MAX_PATH],session_path[MAX_PATH];
    if(!GetEnvironmentVariableW(L"LOCALAPPDATA",local,MAX_PATH))return 1;
    swprintf(session_path,MAX_PATH,L"%ls\\Merula\\session.json",local);
    DWORD attrs=GetFileAttributesW(session_path);
    if(attrs==INVALID_FILE_ATTRIBUTES){
        DWORD err=GetLastError();
        if(err==ERROR_FILE_NOT_FOUND || err==ERROR_PATH_NOT_FOUND)return 0;
        return 1;
    }
    return 1;
}
static int nsp_idle_without_session(int locked) {
    if(locked || nsp_pending_control)return 0;
    return !nsp_session_marker_exists();
}
typedef struct NSP_SockAddrIn {
    short sin_family;
    unsigned short sin_port;
    unsigned int sin_addr;
    char sin_zero[8];
} NSP_SockAddrIn;
typedef struct NSP_FdSet {
    unsigned int fd_count;
    UINT_PTR fd_array[64];
} NSP_FdSet;
typedef struct NSP_TimeVal {
    long tv_sec;
    long tv_usec;
} NSP_TimeVal;
static int nsp_status_http(void) {
    wchar_t local[MAX_PATH],runtime_path[MAX_PATH];
    if(!GetEnvironmentVariableW(L"LOCALAPPDATA",local,MAX_PATH))return NSP_UNKNOWN;
    swprintf(runtime_path,MAX_PATH,L"%ls\\Merula\\runtime.json",local);
    HANDLE file=CreateFileW(runtime_path,GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(file==INVALID_HANDLE_VALUE)return NSP_UNKNOWN;
    char runtime_buf[4096];
    DWORD bytes_read=0;
    BOOL read_ok=ReadFile(file,runtime_buf,sizeof(runtime_buf)-1,&bytes_read,NULL);
    CloseHandle(file);
    if(!read_ok || bytes_read==0 || bytes_read>=sizeof(runtime_buf)-1)return NSP_UNKNOWN;
    runtime_buf[bytes_read]=0;
    unsigned short port=0;
    char token[256];
    if(!nsp_parse_runtime_json(runtime_buf,&port,token,sizeof(token)))return NSP_UNKNOWN;

    HMODULE ws2=LoadLibraryW(L"ws2_32.dll");
    if(!ws2)return NSP_UNKNOWN;
    typedef int (WINAPI *FnWSAStartup)(WORD,void *);
    typedef int (WINAPI *FnWSACleanup)(void);
    typedef int (WINAPI *FnWSAGetLastError)(void);
    typedef UINT_PTR (WINAPI *FnSocket)(int,int,int);
    typedef int (WINAPI *FnIoctlSocket)(UINT_PTR,long,unsigned long *);
    typedef int (WINAPI *FnConnect)(UINT_PTR,const void *,int);
    typedef int (WINAPI *FnSelect)(int,NSP_FdSet *,NSP_FdSet *,NSP_FdSet *,const NSP_TimeVal *);
    typedef int (WINAPI *FnGetSockOpt)(UINT_PTR,int,int,char *,int *);
    typedef int (WINAPI *FnSend)(UINT_PTR,const char *,int,int);
    typedef int (WINAPI *FnRecv)(UINT_PTR,char *,int,int);
    typedef int (WINAPI *FnCloseSocket)(UINT_PTR);
    FnWSAStartup pWSAStartup=NULL;
    FnWSACleanup pWSACleanup=NULL;
    FnWSAGetLastError pWSAGetLastError=NULL;
    FnSocket pSocket=NULL;
    FnIoctlSocket pIoctlSocket=NULL;
    FnConnect pConnect=NULL;
    FnSelect pSelect=NULL;
    FnGetSockOpt pGetSockOpt=NULL;
    FnSend pSend=NULL;
    FnRecv pRecv=NULL;
    FnCloseSocket pCloseSocket=NULL;
    FARPROC proc;
    proc=GetProcAddress(ws2,"WSAStartup");memcpy(&pWSAStartup,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"WSACleanup");memcpy(&pWSACleanup,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"WSAGetLastError");memcpy(&pWSAGetLastError,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"socket");memcpy(&pSocket,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"ioctlsocket");memcpy(&pIoctlSocket,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"connect");memcpy(&pConnect,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"select");memcpy(&pSelect,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"getsockopt");memcpy(&pGetSockOpt,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"send");memcpy(&pSend,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"recv");memcpy(&pRecv,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"closesocket");memcpy(&pCloseSocket,&proc,sizeof(proc));
    if(!pWSAStartup || !pWSACleanup || !pWSAGetLastError || !pSocket || !pIoctlSocket ||
       !pConnect || !pSelect || !pGetSockOpt || !pSend || !pRecv || !pCloseSocket){
        FreeLibrary(ws2);
        return NSP_UNKNOWN;
    }
    unsigned char wsa_data[512];
    if(pWSAStartup(0x0202u,wsa_data)!=0){
        FreeLibrary(ws2);
        return NSP_UNKNOWN;
    }
    int result=NSP_UNKNOWN;
    UINT_PTR sock=pSocket(2,1,6);
    if(sock!=(UINT_PTR)(~(UINT_PTR)0)){
        unsigned long nonblock=1;
        int connected=0;
        if(pIoctlSocket(sock,(long)0x8004667Eu,&nonblock)==0){
            NSP_SockAddrIn addr;
            memset(&addr,0,sizeof(addr));
            addr.sin_family=2;
            addr.sin_port=(unsigned short)(((port&0xFFu)<<8)|((port>>8)&0xFFu));
            addr.sin_addr=0x0100007Fu;
            int rc=pConnect(sock,&addr,(int)sizeof(addr));
            if(rc==0){
                connected=1;
            } else {
                int err=pWSAGetLastError();
                if(err==10035 || err==10036){
                    NSP_FdSet wfds,efds;
                    wfds.fd_count=1;wfds.fd_array[0]=sock;
                    efds.fd_count=1;efds.fd_array[0]=sock;
                    NSP_TimeVal tv={2,0};
                    if(pSelect(0,NULL,&wfds,&efds,&tv)>0 && wfds.fd_count>0){
                        int so_err=-1,opt_len=(int)sizeof(so_err);
                        if(pGetSockOpt(sock,0xFFFF,0x1007,(char*)&so_err,&opt_len)==0 && so_err==0)connected=1;
                    }
                }
            }
        }
        if(connected){
            char request[512];
            int req_len=snprintf(
                request,sizeof(request),
                "POST /api/backend/status HTTP/1.1\r\n"
                "Host: 127.0.0.1:%u\r\n"
                "Authorization: Bearer %s\r\n"
                "Content-Type: application/json\r\n"
                "Content-Length: 2\r\n"
                "Connection: close\r\n\r\n{}",
                (unsigned)port,token);
            int sent=0;
            int send_ok=req_len>0 && req_len<(int)sizeof(request);
            while(send_ok && sent<req_len){
                NSP_FdSet wfds;wfds.fd_count=1;wfds.fd_array[0]=sock;
                NSP_TimeVal tv={2,0};
                if(pSelect(0,NULL,&wfds,NULL,&tv)<=0){send_ok=0;break;}
                int n=pSend(sock,request+sent,req_len-sent,0);
                if(n<=0){send_ok=0;break;}
                sent+=n;
            }
            if(send_ok){
                char response[16384];
                size_t total=0;
                for(;;){
                    NSP_FdSet rfds;rfds.fd_count=1;rfds.fd_array[0]=sock;
                    NSP_TimeVal tv={2,0};
                    int ready=pSelect(0,&rfds,NULL,NULL,&tv);
                    if(ready<=0){total=0;break;}
                    int n=pRecv(sock,response+total,(int)(sizeof(response)-1-total),0);
                    if(n<0){total=0;break;}
                    if(n==0)break;
                    total+=(size_t)n;
                    if(total>=sizeof(response)-1)break;
                }
                if(total>0){
                    response[total]=0;
                    const char *body=NULL;
                    if(nsp_http_status_ok_body(response,total,&body)){
                        FILETIME ft;GetSystemTimeAsFileTime(&ft);
                        ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
                        uint64_t seconds=now.QuadPart/10000000ULL-11644473600ULL;
                        result=nsp_map_status_response(body,seconds);
                    }
                }
            }
        }
        pCloseSocket(sock);
    }
    pWSACleanup();
    FreeLibrary(ws2);
    return result;
}
static int nsp_control_process(const wchar_t *action) {
    /* A timed-out adapter may still be unwinding native teardown. Keep its
       handle and refuse duplicate children instead of accumulating processes. */
    if(nsp_pending_control){
        if(WaitForSingleObject(nsp_pending_control,0)==WAIT_TIMEOUT)return NSP_UNKNOWN;
        CloseHandle(nsp_pending_control);nsp_pending_control=NULL;
    }
    wchar_t program[MAX_PATH],command[4096],local[MAX_PATH],marker[MAX_PATH],request_id[80],reply_id[80];
    if(!nsp_program(program))return 20;
    if(!GetEnvironmentVariableW(L"LOCALAPPDATA",local,MAX_PATH))return 20;
    swprintf(marker,MAX_PATH,L"%ls\\Merula\\hook-status.ini",local);
    swprintf(request_id,80,L"%lu-%llu",GetCurrentProcessId(),GetTickCount64());
    swprintf(command,4096,L"\"%ls\" %ls --owner-pid %lu --endpoint \"%ls\" --request-id %ls",program,action,GetCurrentProcessId(),profiles[0].endpoint,request_id);
    if(!wcscmp(action,L"start")){
        wchar_t format[80];GetPrivateProfileStringW(L"NSP",L"FrontendFormat",L"WindowsSonic",format,80,ini);
        if(wcschr(format,L'"') || wcschr(format,L' '))return NSP_UNKNOWN;
        size_t used=wcslen(command);swprintf(command+used,4096-used,L" --spatial-format %ls",format);
        if(!nsp_append_playback(command,4096,ini))return NSP_UNKNOWN;
    }
    wchar_t telemetry_python[MAX_PATH];
    GetPrivateProfileStringW(L"NSP",L"Python",L"",telemetry_python,MAX_PATH,ini);
    if(telemetry_python[0] && !wcschr(telemetry_python,L'"')){
        size_t used=wcslen(command);
        swprintf(command+used,4096-used,L" --python \"%ls\"",telemetry_python);
    }
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(!CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child))return 20;
    DWORD wait=WaitForSingleObject(child.hProcess,45000),code=20;
    if(wait==WAIT_OBJECT_0)GetExitCodeProcess(child.hProcess,&code);
    CloseHandle(child.hThread);
    if(wait!=WAIT_OBJECT_0){nsp_pending_control=child.hProcess;return 20;}
    CloseHandle(child.hProcess);
    int disk=(int)GetPrivateProfileIntW(L"NSP",L"Code",20,marker);
    GetPrivateProfileStringW(L"NSP",L"RequestId",L"",reply_id,80,marker);
    if(wcscmp(request_id,reply_id))return 20;
    ULONGLONG checked=(ULONGLONG)GetPrivateProfileIntW(L"NSP",L"CheckedAt",0,marker);
    FILETIME ft;GetSystemTimeAsFileTime(&ft);ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
    ULONGLONG seconds=now.QuadPart/10000000ULL-11644473600ULL;
    if(seconds<checked || seconds-checked>5 || disk!=(int)code)return 20;
    if(wcscmp(action,L"status")){wchar_t message[128];swprintf(message,128,L"Sonic Merula %ls result=%lu",action,code);log_line(message,code==20?E_FAIL:S_OK);}
    return (int)code;
}
static int nsp_control_dispatch(const wchar_t *action) {
    if(!wcscmp(action,L"status")){
        if(nsp_pending_control){
            if(WaitForSingleObject(nsp_pending_control,0)==WAIT_TIMEOUT)return NSP_UNKNOWN;
            CloseHandle(nsp_pending_control);nsp_pending_control=NULL;
        }
        wchar_t program[MAX_PATH];
        if(!nsp_program(program))return NSP_UNKNOWN;
        if(!nsp_session_marker_exists())return NSP_STOPPED;
        return nsp_status_http();
    }
    return nsp_control_process(action);
}
#ifdef FSA_CONTROL_TEST
static int (*nsp_control)(const wchar_t *)=nsp_control_dispatch;
#else
#define nsp_control nsp_control_dispatch
#endif
static int nsp_shutdown(void) {
    wchar_t program[MAX_PATH];
    if(!nsp_program(program))return NSP_UNKNOWN;
    return nsp_control(L"shutdown");
}
#endif
