// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#define SPATIAL_POLICY_NO_MAIN
#include "spatial_policy.c"
#include "resolver.h"
#include "nsp_state.h"
#include "resource.h"
#include "stock_icon.h"
#include "fluent_menu.h"
#include <shellapi.h>
#include <shobjidl.h>
#include <commdlg.h>
#include <tlhelp32.h>
#include <process.h>
#include "tray_spinner.h"

#define WM_TRAY (WM_APP+1)
#define WM_STATUS (WM_APP+2)
#define MAX_RULES 64
#define WM_NOTICE (WM_APP+3)
#define WM_NSP_COMMAND (WM_APP+4)
#define WM_MODE_COMMAND (WM_APP+5)
#define WM_EXIT_READY (WM_APP+6)
#define WM_MENU_COMMAND (WM_APP+7)
#define WM_WEB_COMMAND (WM_APP+9)
#define WM_WEB_READY (WM_APP+10)
#define WM_FAULT_NOTICE (WM_APP+11)
#define WM_SPATIAL_NOTICE (WM_APP+12)
static int spatial_balloon;
static LONG exit_requested,exit_verified;
static const wchar_t *names[]={L"Stereo",L"5.1",L"7.1",L"Dolby Atmos",L"DTS:X",L"Windows Sonic",L"Merula",L"Dolby Atmos Headphones",L"Dolby Atmos Speakers",L"DTS Headphone:X",L"DTS:X Ultra"};
static const GUID encoders[3]={{0xa289735d,0xfa3e,0x4e35,{0x9d,0x7d,0xb6,0xf8,0x96,0xac,0xb2,0xe7}},{0x10201b4a,0x3322,0x4967,{0xbf,0x40,0x2c,0xaa,0x9b,0xaf,0xca,0x44}},{0xb53d940c,0xb846,0x4831,{0x9f,0x76,0xd1,0x02,0xb9,0xb7,0x25,0xa0}}};
static HWND window;
static HICON mode_icons[MODE_COUNT];
static HICON tray_icon_idle,tray_icon_running,tray_icon_fault;
static HICON app_icon,app_icon_small;
static HICON starting_icons[FSA_SPIN_FRAMES];
static HICON success_icons[FSA_SPIN_FRAMES];
static int success_source=-1,success_spinning,spin_kind;
static ULONGLONG success_started;
#define FSA_SUCCESS_INTERVAL_MS 30
static LONG nsp_starting,nsp_fault_state;
static ULONGLONG spin_started;
static int spin_timer;
#define TIMER_NSP_SPIN 2
static void release_icons(void) {
    free_spinner(starting_icons);
    free_spinner(success_icons);success_source=-1;
    for(int i=0;i<MODE_COUNT;i++) { if(mode_icons[i]) DestroyIcon(mode_icons[i]); mode_icons[i]=NULL; }
    if(tray_icon_idle) DestroyIcon(tray_icon_idle);
    if(tray_icon_running) DestroyIcon(tray_icon_running);
    if(tray_icon_fault) DestroyIcon(tray_icon_fault);
    tray_icon_idle=tray_icon_running=tray_icon_fault=NULL;
    if(app_icon) DestroyIcon(app_icon);
    if(app_icon_small) DestroyIcon(app_icon_small);
    app_icon=app_icon_small=NULL;
}
static int load_mode_icons(HINSTANCE instance) {
    int smx=GetSystemMetrics(SM_CXSMICON),smy=GetSystemMetrics(SM_CYSMICON);
    HICON idle=merula_load_icon(instance,IDI_MERULA_APP,smx,smy);
    HICON running=merula_load_icon(instance,IDI_MERULA_RUNNING,smx,smy);
    HICON fault=merula_load_icon(instance,IDI_MERULA_FAULT,smx,smy);
    if(!idle || !running || !fault) {
        if(idle) DestroyIcon(idle);
        if(running) DestroyIcon(running);
        if(fault) DestroyIcon(fault);
        return 0;
    }
    HICON replacement[MODE_COUNT]={0};
    for(int i=0;i<MODE_COUNT;i++) {
        int res=(i==MODE_NSP)?IDI_MERULA_RUNNING:IDI_MERULA_APP;
        replacement[i]=merula_load_icon(instance,res,smx,smy);
        if(!replacement[i]) {
            for(int j=0;j<i;j++) DestroyIcon(replacement[j]);
            DestroyIcon(idle);DestroyIcon(running);DestroyIcon(fault);
            return 0;
        }
    }
    for(int i=0;i<MODE_COUNT;i++) { if(mode_icons[i]) DestroyIcon(mode_icons[i]); mode_icons[i]=replacement[i]; }
    if(tray_icon_idle) DestroyIcon(tray_icon_idle);
    if(tray_icon_running) DestroyIcon(tray_icon_running);
    if(tray_icon_fault) DestroyIcon(tray_icon_fault);
    tray_icon_idle=idle;tray_icon_running=running;tray_icon_fault=fault;
    free_spinner(starting_icons);
    free_spinner(success_icons);success_source=-1;
    make_spinner(tray_icon_idle,smx,smy,starting_icons);
    return 1;
}
static HANDLE wake,stop,thread;
static SRWLOCK state_lock=SRWLOCK_INIT;
static int automatic=0,manual=-1,current=-1;
static FSA_Language language;
#define UI(id) fsa_text(language,id)
static wchar_t status[128],root[MAX_PATH],ini[MAX_PATH],logpath[MAX_PATH];
static LONG reload_requested=1;
static LONG control_generation=0;
static LONG worker_read_ok=0;
static LONG foreground_needed=0;
static int enabled_rules=0,has_running=0,has_foreground=0;
static AL_Snapshot profiles[3],spatial_profiles[3];
static SpatialSettings spatial_settings[3];
static unsigned spatial_captured;
static LONG available_modes=0,capture_requested=0;
static LONG pipeline_requested=0;
static LONG edid_requested=0,edid_menu_state=0,edid_busy=0;
static HANDLE edid_process;
static wchar_t edid_request_endpoint[1024];
static wchar_t edid_state_endpoint[1024];
static LONG route_lock_index=-1,route_lock_requested,route_lock_busy,route_lock_hook_mask;
static wchar_t route_lock_endpoint[512];
static LONG nsp_success_requested;
static wchar_t profile_path[MAX_PATH];
static int quiet_start,web_command_requested;
static Rule rules[MAX_RULES];
static wchar_t exes[MAX_RULES][MAX_PATH];
static int rule_count,fallback=MODE_STEREO;
static unsigned debounce_ms=500;
static void log_line(const wchar_t *message,HRESULT hr);
#include "nsp_control.h"
static int nsp_playback_output_ready(const wchar_t *configuration) {
    wchar_t path[1024];
    int found=0;
    if(!nsp_resolve_playback_path(configuration,path,1024,&found) || !found)return 0;
    HANDLE file=CreateFileW(path,GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(file==INVALID_HANDLE_VALUE)return 0;
    LARGE_INTEGER size;
    if(!GetFileSizeEx(file,&size) || size.QuadPart<=0 || size.QuadPart>262144){
        CloseHandle(file);
        return 0;
    }
    size_t cap=(size_t)size.QuadPart;
    char *buf=(char *)malloc(cap+1u);
    if(!buf){CloseHandle(file);return 0;}
    DWORD bytes_read=0;
    BOOL ok=ReadFile(file,buf,(DWORD)cap,&bytes_read,NULL);
    CloseHandle(file);
    int ready=0;
    if(ok && bytes_read==(DWORD)cap){
        buf[bytes_read]=0;
        ready=nsp_playback_json_output_ready(buf,(size_t)bytes_read);
    }
    free(buf);
    return ready;
}
#include "capture_profile.h"
#include "pipeline_init.h"
#include "edid_menu.h"
#include "web_host.h"
#include "films_tv.h"
static LONG capture_profile_state,capture_profile_busy;
static HANDLE capture_profile_process;
static FSA_CaptureStatus capture_profile_last_status;
static LONG profile_reset_requested,profile_degraded;
static int capture_profile_data_path(const wchar_t *name,wchar_t out[MAX_PATH]) {
    wchar_t base[MAX_PATH]={0};
    out[0]=0;
    if(!name || !name[0])return 0;
    for(const wchar_t *p=name;*p;++p) {
        if(*p==L'\\' || *p==L'/' || *p==L':')return 0;
    }
    if(wcscmp(name,L".")==0 || wcsstr(name,L"..")!=NULL)return 0;
    if(nsp_process_is_elevated()) {
        DWORD env_len=GetEnvironmentVariableW(L"PROGRAMDATA",base,MAX_PATH);
        if(env_len==0 || env_len>=MAX_PATH)return 0;
        int written=swprintf(out,MAX_PATH,L"%ls\\Merula\\Profile\\%ls",base,name);
        return written>0 && written<MAX_PATH;
    }
    DWORD env_len=GetEnvironmentVariableW(L"LOCALAPPDATA",base,MAX_PATH);
    if(env_len==0 || env_len>=MAX_PATH)return 0;
    int written=swprintf(out,MAX_PATH,L"%ls\\Merula\\%ls",base,name);
    return written>0 && written<MAX_PATH;
}
static void format_capture_failure_message(FSA_Language lang,const FSA_CaptureStatus *st,wchar_t *out,size_t capacity) {
    if(!out || capacity==0)return;
    FSA_Text reason_id=(st && st->valid)?fsa_cp_reason_text_id(st->reason):TXT_CAPTURE_LAYOUT_FAILED;
    const wchar_t *headline=fsa_text(lang,reason_id);
    int used=swprintf(out,capacity,L"%ls",headline);
    if(used<0 || (size_t)used>=capacity){out[capacity-1]=0;return;}
    size_t pos=(size_t)used;
    if(st && st->valid && st->has_elapsed_ms && pos+48<capacity) {
        if(st->elapsed_ms>=1000) {
            unsigned long long secs=st->elapsed_ms/1000;
            unsigned long long tenths=(st->elapsed_ms%1000)/100;
            used=swprintf(out+pos,capacity-pos,lang==FSA_ZH?L"\n\n%ls\uff1a%llu.%llu \u79d2":L"\n\n%ls: %llu.%llu s",
                          fsa_text(lang,TXT_CAPTURE_LAYOUT_ELAPSED),secs,tenths);
        } else {
            used=swprintf(out+pos,capacity-pos,lang==FSA_ZH?L"\n\n%ls\uff1a%llu \u6beb\u79d2":L"\n\n%ls: %llu ms",
                          fsa_text(lang,TXT_CAPTURE_LAYOUT_ELAPSED),(unsigned long long)st->elapsed_ms);
        }
        if(used>0 && pos+(size_t)used<capacity)pos+=(size_t)used;
    }
    if(st && st->valid && st->detail[0] && pos+32<capacity) {
        wchar_t snippet[384];
        size_t len=wcslen(st->detail);
        if(len>=sizeof(snippet)/sizeof(snippet[0])) {
            wcsncpy(snippet,st->detail,sizeof(snippet)/sizeof(snippet[0])-4);
            wcscpy(snippet+sizeof(snippet)/sizeof(snippet[0])-4,L"...");
        } else {
            wcscpy(snippet,st->detail);
        }
        used=swprintf(out+pos,capacity-pos,lang==FSA_ZH?L"\n\n%ls\uff1a\n%ls":L"\n\n%ls:\n%ls",
                      fsa_text(lang,TXT_CAPTURE_LAYOUT_DETAIL),snippet);
        if(used<0 || pos+(size_t)used>=capacity)out[capacity-1]=0;
    }
}
#define CAPTURE_PROFILE_TABLES 12
/* Candidate tables for the menu. The product build puts the table beside the
 * scheduler (`<product>/profiles`) or under `build/nsp-product/profiles`; walk a
 * few ancestors of both the scheduler and this executable so packaging changes
 * do not need a new code path. */
static int capture_profile_tables(wchar_t tables[CAPTURE_PROFILE_TABLES][MAX_PATH]) {
    wchar_t seeds[2][MAX_PATH];
    int seed_count=0,count=0;
    wchar_t program[MAX_PATH];
    if(nsp_program(program) && program[0] && wcslen(program)<MAX_PATH)wcscpy(seeds[seed_count++],program);
    if(GetModuleFileNameW(NULL,seeds[seed_count],MAX_PATH))seed_count++;
    for(int seed=0;seed<seed_count && count<CAPTURE_PROFILE_TABLES;seed++) {
        wchar_t base[MAX_PATH];
        wcscpy(base,seeds[seed]);
        wchar_t *slash=wcsrchr(base,L'\\');
        if(!slash)continue;
        *slash=0;
        for(int level=0;level<3 && base[0] && count<CAPTURE_PROFILE_TABLES;level++) {
            swprintf(tables[count++],MAX_PATH,L"%ls\\profiles\\capture-profiles.json",base);
            if(count<CAPTURE_PROFILE_TABLES)
                swprintf(tables[count++],MAX_PATH,L"%ls\\nsp-product\\profiles\\capture-profiles.json",base);
            slash=wcsrchr(base,L'\\');
            if(!slash)break;
            *slash=0;
        }
    }
    return count;
}
/* Reads files only; no helper process and no startup dependency. */
static void capture_profile_refresh_state(void) {
    wchar_t windows[MAX_PATH]={0},image[MAX_PATH]={0},local[MAX_PATH]={0},cache[MAX_PATH]={0};
    wchar_t tables[CAPTURE_PROFILE_TABLES][MAX_PATH];
    const wchar_t *list[CAPTURE_PROFILE_TABLES];
    int count=capture_profile_tables(tables);
    for(int i=0;i<count;i++)list[i]=tables[i];
    if(GetWindowsDirectoryW(windows,MAX_PATH))swprintf(image,MAX_PATH,L"%ls\\System32\\audiodg.exe",windows);
    if(GetEnvironmentVariableW(L"LOCALAPPDATA",local,MAX_PATH))swprintf(cache,MAX_PATH,L"%ls\\Merula\\capture-profile.json",local);
    FSA_CaptureProfile profile;
    fsa_cp_compute(&profile,image,cache,list,count);
    LONG state=(LONG)(profile.state&(FSA_CP_READABLE|FSA_CP_AVAILABLE|FSA_CP_READY));
    LONG previous=InterlockedExchange(&capture_profile_state,state);
    if(previous!=state) {
        wchar_t line[256];
        swprintf(line,256,L"Capture layout state=%lu layout=%ls disk=%ls",(unsigned long)state,
                 profile.layout[0]?profile.layout:L"-",profile.disk[0]?profile.disk:L"-");
        log_line(line,S_OK);
    }
}
static int capture_profile_pick(wchar_t *path,size_t capacity) {
    OPENFILENAMEW file={0};
    wchar_t selection[MAX_PATH]={0};
    wchar_t filter[256]={0};
    fsa_format_capture_filter(language,filter,sizeof(filter)/sizeof(*filter));
    file.lStructSize=sizeof(file);
    file.hwndOwner=window;
    file.lpstrFilter=filter;
    file.lpstrFile=selection;
    file.nMaxFile=MAX_PATH;
    file.Flags=OFN_FILEMUSTEXIST|OFN_PATHMUSTEXIST|OFN_NOCHANGEDIR|OFN_EXPLORER;
    if(!GetOpenFileNameW(&file))return 0;
    if(wcslen(selection)>=capacity)return 0;
    wcscpy(path,selection);
    return 1;
}
typedef enum {
    FSA_CAPTURE_LAUNCH_OK = 0,
    FSA_CAPTURE_LAUNCH_BUSY,
    FSA_CAPTURE_LAUNCH_PROGRAM_MISSING,
    FSA_CAPTURE_LAUNCH_INVALID_FILE,
    FSA_CAPTURE_LAUNCH_PYTHON_INVALID,
    FSA_CAPTURE_LAUNCH_PYTHON_UNTRUSTED,
    FSA_CAPTURE_LAUNCH_ELEVATED_PYTHON_MISSING,
    FSA_CAPTURE_LAUNCH_CREATE_FAILED
} FSA_CaptureLaunchResult;
static FSA_Text capture_launch_error_text(FSA_CaptureLaunchResult result) {
    switch(result) {
        case FSA_CAPTURE_LAUNCH_BUSY:
            return TXT_CAPTURE_LAYOUT_BUSY;
        case FSA_CAPTURE_LAUNCH_PROGRAM_MISSING:
            return TXT_CAPTURE_LAUNCH_PROGRAM_MISSING;
        case FSA_CAPTURE_LAUNCH_PYTHON_INVALID:
            return TXT_CAPTURE_LAUNCH_PYTHON_INVALID;
        case FSA_CAPTURE_LAUNCH_PYTHON_UNTRUSTED:
        case FSA_CAPTURE_LAUNCH_ELEVATED_PYTHON_MISSING:
            return TXT_CAPTURE_LAUNCH_ELEVATED_PYTHON;
        case FSA_CAPTURE_LAUNCH_INVALID_FILE:
        case FSA_CAPTURE_LAUNCH_CREATE_FAILED:
        default:
            return TXT_CAPTURE_LAUNCH_FAILED;
    }
}
static void fsa_format_balloon_notice(FSA_Language lang,FSA_Text body_id,FSA_Text title_id,
                                      wchar_t *title_out,size_t title_cap,
                                      wchar_t *body_out,size_t body_cap) {
    if(title_out && title_cap) {
        FSA_Text resolved_title=title_id?title_id:TXT_NSP_FAULT_NOTIFY_TITLE;
        wcsncpy(title_out,fsa_text(lang,resolved_title),title_cap-1);
        title_out[title_cap-1]=0;
    }
    if(body_out && body_cap) {
        if(title_id || body_id==TXT_NSP_FAULT_INSTALL) {
            swprintf(body_out,body_cap,L"%ls",fsa_text(lang,body_id));
        } else {
            swprintf(body_out,body_cap,L"%ls. %ls",fsa_text(lang,body_id),fsa_text(lang,TXT_NSP_FAULT_NOTIFY_HINT));
        }
    }
}
static void capture_profile_report_launch_failure(FSA_CaptureLaunchResult result,HRESULT hr) {
    FSA_Text text_id=capture_launch_error_text(result);
    log_line(fsa_text(FSA_EN,text_id),FAILED(hr)?hr:E_FAIL);
    if(window)PostMessageW(window,WM_FAULT_NOTICE,(WPARAM)text_id,(LPARAM)TXT_CAPTURE_LAUNCH_NOTIFY_TITLE);
}
/* Explicit user action only: the scheduler owns the selector, status file and
 * offline modes, so FSA never rebuilds that logic. */
static FSA_CaptureLaunchResult capture_profile_launch(const wchar_t *file,HRESULT *error_out) {
    if(error_out)*error_out=S_OK;
    if(InterlockedCompareExchange(&capture_profile_busy,0,0)){
        if(error_out)*error_out=HRESULT_FROM_WIN32(ERROR_BUSY);
        return FSA_CAPTURE_LAUNCH_BUSY;
    }
    wchar_t candidate[MAX_PATH],program[MAX_PATH],python[MAX_PATH],verified_python[MAX_PATH],command[4096];
    if(!nsp_program(candidate) || !candidate[0]){
        if(error_out)*error_out=HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND);
        return FSA_CAPTURE_LAUNCH_PROGRAM_MISSING;
    }
    NSP_TrustResult prog_trust=nsp_verify_trusted_file_status_w(candidate,program,MAX_PATH);
    if(prog_trust!=NSP_TRUST_OK || !program[0]){
        DWORD err=GetLastError();
        if(error_out)*error_out=(prog_trust==NSP_TRUST_UNTRUSTED_ACL)?E_ACCESSDENIED:(err?HRESULT_FROM_WIN32(err):HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
        return FSA_CAPTURE_LAUNCH_PROGRAM_MISSING;
    }
    GetPrivateProfileStringW(L"NSP",L"Python",L"",python,MAX_PATH,ini);
    if(file && file[0]) {
        if(wcslen(file)>=MAX_PATH || wcschr(file,L'"')){
            if(error_out)*error_out=E_INVALIDARG;
            return FSA_CAPTURE_LAUNCH_INVALID_FILE;
        }
        swprintf(command,4096,L"\"%ls\" profile-import --file \"%ls\"",program,file);
    } else swprintf(command,4096,L"\"%ls\" profile-resolve",program);
    if(python[0]) {
        NSP_TrustResult py_trust=nsp_verify_trusted_file_status_w(python,verified_python,MAX_PATH);
        if(py_trust==NSP_TRUST_UNTRUSTED_ACL){
            if(error_out)*error_out=E_ACCESSDENIED;
            return FSA_CAPTURE_LAUNCH_PYTHON_UNTRUSTED;
        }
        if(py_trust!=NSP_TRUST_OK){
            DWORD err=GetLastError();
            if(error_out)*error_out=err?HRESULT_FROM_WIN32(err):E_INVALIDARG;
            return FSA_CAPTURE_LAUNCH_PYTHON_INVALID;
        }
        size_t used=wcslen(command);
        if(used+wcslen(verified_python)+12>=4096){
            if(error_out)*error_out=E_INVALIDARG;
            return FSA_CAPTURE_LAUNCH_PYTHON_INVALID;
        }
        swprintf(command+used,4096-used,L" --python \"%ls\"",verified_python);
    } else if(nsp_process_is_elevated()) {
        if(error_out)*error_out=E_ACCESSDENIED;
        return FSA_CAPTURE_LAUNCH_ELEVATED_PYTHON_MISSING;
    }
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(!CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child)){
        DWORD err=GetLastError();
        if(error_out)*error_out=err?HRESULT_FROM_WIN32(err):E_FAIL;
        return FSA_CAPTURE_LAUNCH_CREATE_FAILED;
    }
    CloseHandle(child.hThread);
    InterlockedExchange(&capture_profile_busy,1);
    capture_profile_process=child.hProcess;
    log_line(file&&file[0]?L"Capture layout import started":L"Capture layout resolution started",S_OK);
    return FSA_CAPTURE_LAUNCH_OK;
}
static HANDLE web_process,web_mapping,web_open_thread;
static FSA_WebSnapshot *web_snapshot;
static LONG web_nsp_code=20,web_opening,web_pending_route;
static void web_publish(void) {
    if(!web_snapshot)return;
    InterlockedIncrement(&web_snapshot->sequence);
    AcquireSRWLockShared(&state_lock);
    web_snapshot->mode=current;
    wcsncpy(web_snapshot->status,status,127);web_snapshot->status[127]=0;
    ReleaseSRWLockShared(&state_lock);
    web_snapshot->available=InterlockedCompareExchange(&available_modes,0,0);
    web_snapshot->locked=InterlockedCompareExchange(&nsp_ui_locked,0,0);
    web_snapshot->starting=InterlockedCompareExchange(&nsp_starting,0,0);
    web_snapshot->nspCode=web_nsp_code;
    wcsncpy(web_snapshot->endpoint,profiles[0].endpoint,1023);web_snapshot->endpoint[1023]=0;
    web_snapshot->observedMs=GetTickCount64();
    MemoryBarrier();InterlockedIncrement(&web_snapshot->sequence);
}
static int web_start(void) {
    if(web_process){if(WaitForSingleObject(web_process,0)==WAIT_TIMEOUT)return 1;CloseHandle(web_process);web_process=NULL;}
    wchar_t exe[MAX_PATH],command[2048];
    if(!nsp_verified_program(exe)){
        log_line(L"Web API Host launch rejected: untrusted or missing ControlExecutable",E_ACCESSDENIED);
        return 0;
    }
    swprintf(command,2048,L"\"%ls\" web-host --fsa-config \"%ls\" --owner-pid %lu --ui-language %ls",exe,ini,GetCurrentProcessId(),language==FSA_ZH?L"zh":L"en");
    PROCESS_INFORMATION child={0};DWORD stage=0;
    if(fsa_web_spawn(exe,command,&child,&stage)){CloseHandle(child.hThread);web_process=child.hProcess;return 1;}
    DWORD error=GetLastError();wchar_t detail[160];swprintf(detail,160,L"Web API Host launch failed stage=%lu (audio management remains available)",stage);log_line(detail,HRESULT_FROM_WIN32(error));
    return 0;
}
static int web_ready_probe(void *context) {
    (void)context;
    return fsa_web_probe_port(FSA_WEB_HOST_PORT,FSA_WEB_READY_INTERVAL_MS);
}
static int web_ready_cancelled(void *context) {
    (void)context;
    return InterlockedCompareExchange(&exit_requested,0,0)!=0 || (stop && WaitForSingleObject(stop,0)==WAIT_OBJECT_0);
}
static int web_ready_exited(void *context) {
    HANDLE child=(HANDLE)context;
    return child && WaitForSingleObject(child,0)==WAIT_OBJECT_0;
}
static void web_ready_sleep(void *context,unsigned ms) {
    HANDLE child=(HANDLE)context;
    HANDLE waits[2];DWORD count=0;
    if(stop)waits[count++]=stop;
    if(child)waits[count++]=child;
    if(count)WaitForMultipleObjects(count,waits,FALSE,ms);
    else Sleep(ms);
}
static ULONGLONG web_ready_now(void *context) {
    (void)context;
    return GetTickCount64();
}
static unsigned __stdcall web_ready_worker(void *context) {
    HANDLE child=(HANDLE)context;
    FSA_WebWaitResult result=fsa_web_wait_ready(
        web_ready_probe,NULL,
        web_ready_cancelled,NULL,
        web_ready_exited,child,
        web_ready_sleep,child,
        web_ready_now,NULL,
        FSA_WEB_READY_TIMEOUT_MS,FSA_WEB_READY_INTERVAL_MS);
    if(child)CloseHandle(child);
    InterlockedExchange(&web_opening,0);
    if(result==FSA_WEB_WAIT_CANCELLED || InterlockedCompareExchange(&exit_requested,0,0))return 0;
    if(result==FSA_WEB_WAIT_READY) {
        FSA_WebRoute target=(FSA_WebRoute)InterlockedCompareExchange(&web_pending_route,0,0);
        PostMessageW(window,WM_WEB_READY,(WPARAM)target,0);
    } else if(result==FSA_WEB_WAIT_EXITED) {
        log_line(L"Web API Host exited before binding 127.0.0.1:8867 (audio management remains available)",E_FAIL);
        PostMessageW(window,WM_NOTICE,8,0);
    } else {
        log_line(L"Web API Host readiness check timed out on 127.0.0.1:8867 (audio management remains available)",HRESULT_FROM_WIN32(ERROR_TIMEOUT));
        PostMessageW(window,WM_NOTICE,9,0);
    }
    return 0;
}
static void web_open(FSA_WebRoute route) {
    if(InterlockedCompareExchange(&exit_requested,0,0))return;
    if(!web_start()) {
        PostMessageW(window,WM_NOTICE,8,0);
        return;
    }
    InterlockedExchange(&web_pending_route,(LONG)route);
    if(InterlockedCompareExchange(&web_opening,1,0)!=0)return;
    if(web_open_thread){WaitForSingleObject(web_open_thread,INFINITE);CloseHandle(web_open_thread);web_open_thread=NULL;}
    HANDLE child_copy=NULL;
    if(web_process)DuplicateHandle(GetCurrentProcess(),web_process,GetCurrentProcess(),&child_copy,SYNCHRONIZE,FALSE,0);
    web_open_thread=(HANDLE)_beginthreadex(NULL,0,web_ready_worker,child_copy,0,NULL);
    if(!web_open_thread) {
        if(child_copy)CloseHandle(child_copy);
        InterlockedExchange(&web_opening,0);
        log_line(L"Web API Host readiness thread creation failed (audio management remains available)",E_FAIL);
        PostMessageW(window,WM_NOTICE,8,0);
    }
}

static void log_line(const wchar_t *message,HRESULT hr) {
    WIN32_FILE_ATTRIBUTE_DATA attr;
    if(GetFileAttributesExW(logpath,GetFileExInfoStandard,&attr) && attr.nFileSizeLow>1024*1024) {
        wchar_t old[MAX_PATH]; swprintf(old,MAX_PATH,L"%ls.old",logpath);
        MoveFileExW(logpath,old,MOVEFILE_REPLACE_EXISTING);
    }
    FILE *f=_wfopen(logpath,L"a"); if(!f) return;
    SYSTEMTIME t; GetLocalTime(&t);
    fprintf(f,"%04u-%02u-%02u %02u:%02u:%02u %ls hr=0x%08lx\n",t.wYear,t.wMonth,t.wDay,t.wHour,t.wMinute,t.wSecond,message,(unsigned long)hr);
    fclose(f);
}
static FSA_Text nsp_fault_text_id(const wchar_t *category) {
    if(!category || !category[0])return TXT_NSP_UNKNOWN_FAULT;
    if(!wcscmp(category,L"hook_activation"))return TXT_NSP_FAULT_HOOK;
    if(!wcscmp(category,L"aoip_output"))return TXT_NSP_FAULT_AOIP;
    if(!wcscmp(category,L"device_unavailable"))return TXT_NSP_FAULT_DEVICE;
    if(!wcscmp(category,L"config_invalid"))return TXT_NSP_FAULT_CONFIG;
    if(!wcscmp(category,L"LsacFilterInvalid"))return TXT_NSP_LSAC_INVALID;
    if(!wcscmp(category,L"LsacFilterUnavailable"))return TXT_NSP_LSAC_UNAVAILABLE;
    if(!wcscmp(category,L"installation_incomplete"))return TXT_NSP_FAULT_INSTALL;
    if(!wcscmp(category,L"stop_timeout"))return TXT_NSP_FAULT_STOP_TIMEOUT;
    if(!wcscmp(category,L"unclean_exit"))return TXT_NSP_FAULT_UNCLEAN_EXIT;
    if(!wcscmp(category,L"recovery_required"))return TXT_NSP_FAULT_RECOVERY_REQ;
    if(!wcscmp(category,L"launch_failed"))return TXT_NSP_FAULT_LAUNCH;
    if(!wcscmp(category,L"process_lock"))return TXT_NSP_FAULT_PROCESS_LOCK;
    return TXT_NSP_UNKNOWN_FAULT;
}
static void publish(int mode,const wchar_t *text) {
    AcquireSRWLockExclusive(&state_lock);
    int changed=current!=mode || wcscmp(status,text);
    current=mode; wcsncpy(status,text,127); status[127]=0;
    ReleaseSRWLockExclusive(&state_lock);
    if(changed) PostMessageW(window,WM_STATUS,0,0);
}
static void request_exit(void) {
    if(InterlockedExchange(&exit_requested,1))return;
    InterlockedExchange(&nsp_next_mode,-1);
    InterlockedExchange(&nsp_requested,0);
    if(InterlockedExchange(&nsp_ui_command_lock,0))
        InterlockedExchange(&nsp_ui_locked,0);
    InterlockedExchange(&capture_requested,0);
    InterlockedExchange(&profile_reset_requested,0);
    AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
    InterlockedIncrement(&control_generation);
    publish(-1,UI(TXT_EXIT_STOPPING_NSP));
    SetEvent(wake);
}
static int exit_ready(void) {
    if(!InterlockedCompareExchange(&exit_requested,0,0))return 0;
    if(InterlockedCompareExchange(&edid_busy,0,0)){publish(-1,UI(TXT_EXIT_WAITING_EDID));return 0;}
    int code=nsp_configured()?nsp_shutdown():(InterlockedCompareExchange(&nsp_ui_locked,0,0) || nsp_session_marker_exists() || nsp_has_pending_control())?NSP_UNKNOWN:NSP_STOPPED;
    if(code==NSP_STOPPED)return 1;
    publish(-1,UI(TXT_EXIT_AWAITING_STOP));
    return 0;
}
static void retry_start_after_stop(LONG request,int code,int prior_locked) {
    /* Backend teardown can finish before the UI worker's next observation.
       Retry only after observing a real stop of a prior locked session. */
    if(request==1 && prior_locked && code==NSP_STOPPED && !InterlockedCompareExchange(&exit_requested,0,0)){
        nsp_queue_request(1);SetEvent(wake);
    }
}
static int nsp_start_cancelled(void){
    return InterlockedCompareExchange(&exit_requested,0,0) || InterlockedCompareExchange(&nsp_requested,0,0)>=2;
}
static void nsp_service_degraded_stop(int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io,int *nsp_stop_awaiting_io);
/* Also keeps the exit path available after endpoint/COM initialization fails. */
static unsigned exit_only_worker_state(int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io,int *nsp_stop_awaiting_io) {
    HANDLE events[]={stop,wake};
    while(WaitForSingleObject(stop,0)!=WAIT_OBJECT_0){
        if(exit_ready()){
            InterlockedExchange(&exit_verified,1);PostMessageW(window,WM_EXIT_READY,0,0);return 0;
        }
        if(!InterlockedCompareExchange(&exit_requested,0,0))
            nsp_service_degraded_stop(nsp_locked_io,nsp_fault_io,nsp_fault_notified_io,nsp_stop_awaiting_io);
        WaitForMultipleObjects(2,events,FALSE,2000);
    }
    return 0;
}
#ifdef FSA_CONTROL_TEST
static unsigned exit_only_worker(void) {
    int nsp_locked=0,nsp_fault=0,nsp_fault_notified=0,nsp_stop_awaiting=0;
    return exit_only_worker_state(&nsp_locked,&nsp_fault,&nsp_fault_notified,&nsp_stop_awaiting);
}
#endif
static int profile_id(const wchar_t *value) {
    for(int i=0;i<MODE_COUNT;i++) if(!_wcsicmp(value,names[i])) return i;
    if(InterlockedCompareExchange(&route_lock_index,0,0)>=0) {
        for(int i=0;i<7;i++) {
            if(!_wcsicmp(value,fsa_locked_nsp_key(i)) ||
               !_wcsicmp(value,fsa_locked_nsp_label(FSA_EN,i)) ||
               !_wcsicmp(value,fsa_locked_nsp_label(FSA_ZH,i))) return MODE_NSP;
        }
    }
    if(!_wcsicmp(value,L"Atmos")) return MODE_ATMOS;
    if(!_wcsicmp(value,L"DTS-X")) return MODE_DTS;
    return -1;
}
#include "profile_store.h"
static void load_rules(void) {
    wchar_t sections[8192],value[MAX_PATH]; rule_count=0;
    enabled_rules=has_running=has_foreground=0;
    GetPrivateProfileStringW(L"Manager",L"Fallback",L"Stereo",value,MAX_PATH,ini);
    fallback=profile_id(value); if(fallback<0 || (fallback==MODE_NSP && InterlockedCompareExchange(&route_lock_index,0,0)<0)) fallback=MODE_STEREO;
    debounce_ms=GetPrivateProfileIntW(L"Manager",L"DebounceMs",500,ini);
    if(debounce_ms<100) debounce_ms=100; if(debounce_ms>5000) debounce_ms=5000;
    GetPrivateProfileSectionNamesW(sections,8192,ini);
    for(wchar_t *s=sections;*s && rule_count<MAX_RULES;s+=wcslen(s)+1) {
        if(wcsncmp(s,L"Rule:",5)) continue;
        Rule r={0};
        r.enabled=GetPrivateProfileIntW(s,L"Enabled",1,ini);
        GetPrivateProfileStringW(s,L"Scope",L"",value,MAX_PATH,ini);
        if(!_wcsicmp(value,L"Foreground")) r.scope=SCOPE_FOREGROUND;
        else if(!_wcsicmp(value,L"Running")) r.scope=SCOPE_RUNNING;
        else { log_line(L"Rule rejected: unsupported Scope",E_INVALIDARG); continue; }
        GetPrivateProfileStringW(s,L"Profile",L"",value,MAX_PATH,ini);
        r.profile=profile_id(value);
        if(r.profile<0 || (r.profile==MODE_NSP && InterlockedCompareExchange(&route_lock_index,0,0)<0)) { log_line(L"Rule rejected: unknown Profile",E_INVALIDARG); continue; }
        r.priority=(int)GetPrivateProfileIntW(s,L"Priority",0,ini);
        GetPrivateProfileStringW(s,L"Exe",L"",exes[rule_count],MAX_PATH,ini);
        if(!exes[rule_count][0]) continue;
        if(r.enabled) {
            enabled_rules++;
            if(r.scope==SCOPE_RUNNING) has_running=1;
            if(r.scope==SCOPE_FOREGROUND) has_foreground=1;
        }
        rules[rule_count++]=r;
    }
    log_line(L"Rules loaded",S_OK);
}
static int observe_rules(int *candidate) {
    unsigned char matches[MAX_RULES]={0}; DWORD foreground=0;
    if(!enabled_rules) { *candidate=fallback; return 1; }
    GetWindowThreadProcessId(GetForegroundWindow(),&foreground);
    /* Foreground-only configurations need one process name, not the process list.
       Fall back to the original snapshot path if limited access is unavailable. */
    if(!has_running && foreground) {
        HANDLE process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,FALSE,foreground);
        if(process) {
            wchar_t path[32768]; DWORD size=32768;
            BOOL ok=QueryFullProcessImageNameW(process,0,path,&size); CloseHandle(process);
            if(ok) {
                wchar_t *base=wcsrchr(path,L'\\'); base=base?base+1:path;
                for(int i=0;i<rule_count;i++) if(rules[i].enabled && !_wcsicmp(base,exes[i])) matches[i]=1;
                *candidate=resolve(rules,matches,rule_count,fallback); return 1;
            }
        }
    }
    HANDLE h=CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS,0);
    if(h==INVALID_HANDLE_VALUE) return 0;
    PROCESSENTRY32W p={0}; p.dwSize=sizeof(p);
    if(!Process32FirstW(h,&p)) { CloseHandle(h); return 0; }
    do {
        for(int i=0;i<rule_count;i++) if(rules[i].enabled && !_wcsicmp(p.szExeFile,exes[i]) &&
            (rules[i].scope==SCOPE_RUNNING || (rules[i].scope==SCOPE_FOREGROUND && p.th32ProcessID==foreground))) matches[i]=1;
    } while(Process32NextW(h,&p));
    CloseHandle(h); *candidate=resolve(rules,matches,rule_count,fallback); return 1;
}
static HRESULT read_spatial(SpatialPolicy *p,SpatialSettings *out) {
    if(!p) {memset(out,0,sizeof(*out));return S_OK;}
    WAVEFORMATEX *f=NULL; SpatialSettings *s=NULL; BYTE *d=NULL; UINT32 n=0;
    HRESULT hr=p->v->get(p,profiles[0].endpoint,FALSE,&f,&s,&n,&d);
    if(SUCCEEDED(hr)) { if(s) *out=*s; else hr=E_UNEXPECTED; }
    CoTaskMemFree(f); CoTaskMemFree(s); CoTaskMemFree(d); return hr;
}
static HRESULT spatial_select(SpatialPolicy *p,int mode) {
    if(mode>MODE_SONIC)return E_INVALIDARG;
    if(!p)return mode<MODE_ATMOS?S_OK:E_NOINTERFACE;
    if(mode>=MODE_ATMOS && (spatial_captured&(1u<<(mode-MODE_ATMOS))))
        return p->v->set(p,profiles[0].endpoint,&spatial_settings[mode-MODE_ATMOS],NULL);
    WAVEFORMATEX *f=NULL; SpatialSettings *s=NULL; BYTE *d=NULL; UINT32 n=0;
    HRESULT hr=p->v->get(p,profiles[0].endpoint,FALSE,&f,&s,&n,&d);
    if(FAILED(hr) || !s) { if(SUCCEEDED(hr)) hr=E_UNEXPECTED; goto done; }
    if(mode<MODE_ATMOS) {
        s->words[0]=0; memset(&s->words[3],0,16); s->words[17]=0;
    } else {
        BYTE *selected=NULL;
        if(n>128 || (n && !d)) { hr=E_UNEXPECTED; goto done; }
        for(UINT32 i=0;i<n;i++) if(d[i*0x342+0x310] && !memcmp(d+i*0x342+0x300,&encoders[mode-MODE_ATMOS],16)) selected=d+i*0x342;
        if(!selected) { hr=HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED); goto done; }
        s->words[0]=1; memcpy(&s->words[1],selected+0x314,4); s->words[2]=1;
        memcpy(&s->words[3],selected+0x300,16); memcpy(&s->words[7],selected+0x300,16);
        s->words[15]=1; uint32_t flag; memcpy(&flag,selected+0x318,4); s->words[17]=flag!=0;
    }
    hr=p->v->set(p,profiles[0].endpoint,s,NULL);
done:
    CoTaskMemFree(f); CoTaskMemFree(s); CoTaskMemFree(d); return hr;
}
static int classify(const AL_Snapshot *a,const SpatialSettings *s) {
    if(s->words[0]) {
        for(int i=0;i<7;i++){GUID g;if(SUCCEEDED(CLSIDFromString(pipeline_guids[i],&g)) && !memcmp(&s->words[3],&g,16))return pipeline_modes[i];}
        return -1;
    }
    if(!al_valid(a))return -1;
    const WAVEFORMATEX *f=(const WAVEFORMATEX*)a->device;
    uint32_t mask=f->wFormatTag==WAVE_FORMAT_EXTENSIBLE?((const WAVEFORMATEXTENSIBLE*)f)->dwChannelMask:a->physical;
    if(f->nChannels==2 && mask==3)return MODE_STEREO;
    if(f->nChannels==6 && (mask==0x3f || mask==0x60f))return MODE_51;
    if(f->nChannels==8 && mask==0x63f)return MODE_71;
    return -1;
}
static HRESULT read_actual(SpatialPolicy *p,AL_Snapshot *a,SpatialSettings *s,int *mode) {
    *mode=-1;HRESULT hr=al_capture(profiles[0].endpoint,a);
    if(SUCCEEDED(hr))hr=read_spatial(p,s);
    if(SUCCEEDED(hr))*mode=classify(a,s);
    return hr;
}
#include "nsp_route_lock.h"
static int matches_profile(int mode,const AL_Snapshot *actual,const SpatialSettings *settings) {
    if(mode<0 || classify(actual,settings)!=mode)return 0;
    if(mode>=MODE_DOLBY_HP)return 1;
    if(mode<3)return al_equal(actual,&profiles[mode]);
    const AL_Snapshot *target=(spatial_captured&(1u<<(mode-3)))?&spatial_profiles[mode-3]:&profiles[2];
    return actual->fullrange_present==target->fullrange_present && actual->fullrange==target->fullrange &&
        (!(spatial_captured&(1u<<(mode-3))) || (actual->physical_present==target->physical_present && actual->physical==target->physical));
}
static int actual_equal(const AL_Snapshot *a,const SpatialSettings *s,const AL_Snapshot *b,const SpatialSettings *t) {
    /* al_capture clears unused bytes; only stable selection fields are compared. */
    return !memcmp(a,b,sizeof(*a)) && s->words[0]==t->words[0] && !memcmp(&s->words[3],&t->words[3],16);
}
static void check_capabilities(SpatialPolicy *p) {
    unsigned spatial=pipeline_query_capabilities(p,profiles[0].endpoint);
    AcquireSRWLockExclusive(&state_lock);wcscpy(edid_state_endpoint,profiles[0].endpoint);ReleaseSRWLockExclusive(&state_lock);
    LONG edid_state=(LONG)fsa_edid_state(spatial,fsa_edid_endpoint_eligible(profiles[0].endpoint),InterlockedCompareExchange(&edid_busy,0,0));
    LONG edid_before=InterlockedExchange(&edid_menu_state,edid_state);
    if(edid_before!=edid_state)PostMessageW(window,WM_STATUS,0,0);
    unsigned flags=pcm_profile_capabilities()|spatial;
    /* Availability of Merula follows its configured frontend, not Sonic alone. */
    int front=pipeline_index();int front_available=front>=0 && (spatial&(1u<<pipeline_modes[front]));
    /* An explicitly requested initializer keeps the start action selectable.
       prepare still requires a live tag before any support-precheck bypass. */
    if(nsp_configured() && (front_available || pipeline_live(profiles[0].endpoint,front) || pipeline_initialization_requested(front)))flags|=1u<<MODE_NSP;
    if(InterlockedCompareExchange(&route_lock_index,0,0)>=0 && !route_lock_bound())flags&=~(1u<<MODE_NSP);
    LONG before=InterlockedExchange(&available_modes,(LONG)flags);
    if((unsigned)before!=flags){wchar_t message[80];swprintf(message,80,L"Available mode mask: 0x%02x",flags);log_line(message,S_OK);PostMessageW(window,WM_STATUS,0,0);}
}
static HRESULT capture_intent(SpatialPolicy *p) {
    AL_Snapshot actual;SpatialSettings settings;int mode;
    HRESULT hr=read_actual(p,&actual,&settings,&mode);
    if(FAILED(hr))return hr;
    if(mode<0 || mode>MODE_SONIC)return HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED);
    if(mode<3) {
        AL_Snapshot previous=profiles[mode];profiles[mode]=actual;
        if(!save_profiles()){profiles[mode]=previous;return E_FAIL;}
    } else {
        int i=mode-3;AL_Snapshot previous=spatial_profiles[i];SpatialSettings old=spatial_settings[i];unsigned flags=spatial_captured;
        spatial_profiles[i]=actual;spatial_settings[i]=settings;spatial_captured|=1u<<i;
        if(!save_profiles()){spatial_profiles[i]=previous;spatial_settings[i]=old;spatial_captured=flags;return E_FAIL;}
    }
    check_capabilities(p);publish(mode,UI(TXT_CAPTURED));return S_OK;
}
static HRESULT switch_mode(SpatialPolicy *p,int mode) {
    if(mode<0 || mode>=MODE_COUNT || mode==MODE_NSP || !(InterlockedCompareExchange(&available_modes,0,0)&(1<<mode)))return HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED);
    AL_Snapshot before; SpatialSettings original; HRESULT rollback=S_FALSE;
    HRESULT hr=al_capture(profiles[0].endpoint,&before);
    if(SUCCEEDED(hr)) hr=read_spatial(p,&original);
    if(FAILED(hr)) return hr;
    if(mode>=MODE_DOLBY_HP){
        hr=pipeline_command_index(L"prepare",pipeline_format_for_mode(mode));
    } else if(mode<MODE_ATMOS) {
        if(original.words[0]) hr=spatial_select(p,mode);
        if(SUCCEEDED(hr)) hr=al_apply(&profiles[mode],&rollback);
    } else {
        /* Set the captured full-range property only: never replay an encoded format. */
        Policy *old=NULL; hr=policy_open(&old);
        if(SUCCEEDED(hr)) {
            const AL_Snapshot *target=(spatial_captured&(1u<<(mode-3)))?&spatial_profiles[mode-3]:&profiles[2];
            if(spatial_captured&(1u<<(mode-3)))hr=write_mask(old,profiles[0].endpoint,&PKEY_AudioEndpoint_PhysicalSpeakers,target->physical_present,target->physical);
            if(SUCCEEDED(hr))hr=write_mask(old,profiles[0].endpoint,&PKEY_AudioEndpoint_FullRangeSpeakers,target->fullrange_present,target->fullrange);
            old->v->release(old);
        }
        if(SUCCEEDED(hr)) hr=spatial_select(p,mode);
    }
    if(SUCCEEDED(hr)) {
        hr=E_FAIL;
        for(int i=0;i<15;i++) {
            AL_Snapshot state;SpatialSettings selection;int actual=-1;
            HRESULT read=read_actual(p,&state,&selection,&actual);
            if(SUCCEEDED(read) && matches_profile(mode,&state,&selection)){hr=S_OK;break;}
            Sleep(100);
        }
    }
    if(FAILED(hr)) {
        /* Restore selection through the service; only PCM snapshots use al_apply. */
        rollback=p?p->v->set(p,profiles[0].endpoint,&original,NULL):S_OK;
        if(SUCCEEDED(rollback) && !original.words[0] && al_valid(&before)) rollback=al_apply(&before,NULL);
        if(SUCCEEDED(rollback) && original.words[0]) {
            Policy *old=NULL; rollback=policy_open(&old);
            if(SUCCEEDED(rollback)) {
                rollback=write_mask(old,profiles[0].endpoint,&PKEY_AudioEndpoint_PhysicalSpeakers,before.physical_present,before.physical);
                if(SUCCEEDED(rollback))rollback=write_mask(old,profiles[0].endpoint,&PKEY_AudioEndpoint_FullRangeSpeakers,before.fullrange_present,before.fullrange);
                old->v->release(old);
            }
        }
        log_line(L"Switch rollback attempt",rollback);
    }
    if(SUCCEEDED(hr)){
        int front=pipeline_format_for_mode(mode);
        if(front>=0)WritePrivateProfileStringW(L"NSP",L"FrontendFormat",pipeline_names[front],ini);
    }
    return hr;
}
static int nsp_handle_unconfigured_request(int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io) {
    LONG pending=InterlockedCompareExchange(&nsp_requested,0,0);
    int locked=nsp_locked_io && *nsp_locked_io;
    int ui_locked=InterlockedCompareExchange(&nsp_ui_locked,0,0)!=0;
    int cmd_ui_lock=InterlockedCompareExchange(&nsp_ui_command_lock,0,0)!=0;
    int prior_ui_lock=ui_locked && !cmd_ui_lock;
    int has_session=locked || nsp_session_marker_exists() || nsp_has_pending_control();
    if(pending>=2){
        /* Promote a live session marker, in-flight control, or prior lock before returning so
           worker() keeps nsp_ui_locked=1 until shutdown is confirmed. Do not promote a
           command's own temporary UI lock when idle. */
        if(has_session || prior_ui_lock){
            if(nsp_locked_io)*nsp_locked_io=1;
            nsp_set_ui_lock_persistent(1);
        } else if(cmd_ui_lock) {
            nsp_set_ui_lock_persistent(0);
        }
        /* Retain pending stop (2) / emergency stop (3) and keep existing
           session state intact while explicitly reporting the missing scheduler. */
        nsp_record_fault_category_ascii("installation_incomplete");
        if(nsp_fault_io)*nsp_fault_io=1;
        InterlockedExchange(&nsp_fault_state,1);
        web_nsp_code=NSP_UNKNOWN;
        publish(-1,UI(TXT_NSP_FAULT_INSTALL));
        if(!nsp_fault_notified_io || !*nsp_fault_notified_io){
            if(nsp_fault_notified_io)*nsp_fault_notified_io=1;
            log_line(pending==3?L"Merula emergency stop failed: scheduler executable missing or unconfigured"
                               :L"Merula stop failed: scheduler executable missing or unconfigured",
                     HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
            if(window)PostMessageW(window,WM_FAULT_NOTICE,(WPARAM)TXT_NSP_FAULT_INSTALL,0);
            if(window)PostMessageW(window,WM_STATUS,0,0);
        }
        return 1;
    }
    if(has_session){
        /* Keep existing session locks and starting state until shutdown is confirmed. */
        if(nsp_locked_io)*nsp_locked_io=1;
        nsp_set_ui_lock_persistent(1);
        return 0;
    }
    if(pending==1 && InterlockedCompareExchange(&nsp_requested,0,1)==1){
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,-1);
        nsp_record_fault_category_ascii("installation_incomplete");
        if(nsp_locked_io)*nsp_locked_io=0;
        if(nsp_fault_io)*nsp_fault_io=0;
        nsp_set_ui_lock_persistent(0);
        InterlockedExchange(&nsp_fault_state,1);
        web_nsp_code=NSP_UNKNOWN;
        log_line(L"Merula start failed: scheduler executable missing or unconfigured",HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
        publish(-1,UI(TXT_NSP_FAULT_INSTALL));
        if(!nsp_fault_notified_io || !*nsp_fault_notified_io){
            if(nsp_fault_notified_io)*nsp_fault_notified_io=1;
            if(window)PostMessageW(window,WM_FAULT_NOTICE,(WPARAM)TXT_NSP_FAULT_INSTALL,0);
        }
        if(window)PostMessageW(window,WM_STATUS,0,0);
        return 1;
    }
    return 0;
}
static void nsp_handle_worker_init_failure(int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io) {
    LONG pending=InterlockedCompareExchange(&nsp_requested,0,0);
    int locked=nsp_locked_io && *nsp_locked_io;
    int ui_locked=InterlockedCompareExchange(&nsp_ui_locked,0,0)!=0;
    int cmd_ui_lock=InterlockedCompareExchange(&nsp_ui_command_lock,0,0)!=0;
    int prior_ui_lock=ui_locked && !cmd_ui_lock;
    int has_session=locked || nsp_session_marker_exists() || nsp_has_pending_control();
    if(pending<2 && !has_session && pending==1 && InterlockedCompareExchange(&nsp_requested,0,1)==1){
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,-1);
        if(nsp_locked_io)*nsp_locked_io=0;
        nsp_set_ui_lock_persistent(0);
        if(window)PostMessageW(window,WM_STATUS,0,0);
        return;
    }
    pending=InterlockedCompareExchange(&nsp_requested,0,0);
    if(pending>=2){
        if(has_session || prior_ui_lock){
            if(nsp_locked_io)*nsp_locked_io=1;
            nsp_set_ui_lock_persistent(1);
        } else if(cmd_ui_lock) {
            nsp_set_ui_lock_persistent(0);
        }
        if(!nsp_configured()){
            nsp_handle_unconfigured_request(nsp_locked_io,nsp_fault_io,nsp_fault_notified_io);
        } else {
            if(nsp_fault_io)*nsp_fault_io=1;
            InterlockedExchange(&nsp_fault_state,1);
            if(!nsp_fault_notified_io || !*nsp_fault_notified_io){
                if(nsp_fault_notified_io)*nsp_fault_notified_io=1;
                log_line(pending==3?L"Merula emergency stop retained after worker initialization failure"
                                   :L"Merula stop retained after worker initialization failure",E_FAIL);
                if(window)PostMessageW(window,WM_STATUS,0,0);
            }
        }
        return;
    }
    if(has_session){
        if(nsp_locked_io)*nsp_locked_io=1;
        nsp_set_ui_lock_persistent(1);
    }
}
static void nsp_apply_degraded_result(int code,int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io,int *nsp_stop_awaiting_io) {
    web_nsp_code=code;
    if(!nsp_blocks_rules(code)){
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_fault_state,0);
        InterlockedExchange(&nsp_next_mode,-1);
        if(nsp_locked_io)*nsp_locked_io=0;
        if(nsp_fault_io)*nsp_fault_io=0;
        if(nsp_fault_notified_io)*nsp_fault_notified_io=0;
        if(nsp_stop_awaiting_io)*nsp_stop_awaiting_io=0;
        nsp_set_ui_lock_persistent(0);
        if(window)PostMessageW(window,WM_STATUS,0,0);
    } else {
        if(nsp_locked_io)*nsp_locked_io=1;
        if(nsp_stop_awaiting_io)*nsp_stop_awaiting_io=1;
        nsp_set_ui_lock_persistent(1);
        if(nsp_fault_io)*nsp_fault_io=(code!=NSP_BUSY)?1:0;
        if(code==NSP_BUSY && nsp_fault_notified_io)*nsp_fault_notified_io=0;
        InterlockedExchange(&nsp_fault_state,(code!=NSP_BUSY)?1:0);
        if(code==NSP_BUSY)publish(-1,UI(TXT_NSP_STARTING_STOPPING));
        if(window)PostMessageW(window,WM_STATUS,0,0);
    }
}
static void nsp_service_degraded_stop(int *nsp_locked_io,int *nsp_fault_io,int *nsp_fault_notified_io,int *nsp_stop_awaiting_io) {
    LONG pending=InterlockedCompareExchange(&nsp_requested,0,0);
    int locked=nsp_locked_io && *nsp_locked_io;
    int awaiting=nsp_stop_awaiting_io && *nsp_stop_awaiting_io;
    if(!nsp_configured()){
        if(pending>=2 || locked || awaiting || nsp_session_marker_exists() || nsp_has_pending_control())
            nsp_handle_unconfigured_request(nsp_locked_io,nsp_fault_io,nsp_fault_notified_io);
        else if(pending==1)
            nsp_handle_worker_init_failure(nsp_locked_io,nsp_fault_io,nsp_fault_notified_io);
        return;
    }
    /* Never consume a queued stop/emergency-stop or launch another child while a
       previous control process handle is still draining. */
    if(nsp_has_pending_control()){
        if(nsp_locked_io)*nsp_locked_io=1;
        if(nsp_stop_awaiting_io)*nsp_stop_awaiting_io=1;
        nsp_set_ui_lock_persistent(1);
        web_nsp_code=NSP_UNKNOWN;
        return;
    }
    if(pending>=2){
        LONG req=InterlockedExchange(&nsp_requested,0);
        if(req>=2){
            int code=nsp_control(req==3?L"emergency-stop":L"stop");
            nsp_apply_degraded_result(code,nsp_locked_io,nsp_fault_io,nsp_fault_notified_io,nsp_stop_awaiting_io);
        }
        return;
    }
    if(awaiting){
        int code=nsp_control(L"status");
        nsp_apply_degraded_result(code,nsp_locked_io,nsp_fault_io,nsp_fault_notified_io,nsp_stop_awaiting_io);
        return;
    }
    if(pending==1)
        nsp_handle_worker_init_failure(nsp_locked_io,nsp_fault_io,nsp_fault_notified_io);
}
#ifdef FSA_CONTROL_TEST
static HRESULT (*fsa_test_coinit)(void *,DWORD);
static int (*fsa_test_init_profiles)(int *);
#endif
static unsigned __stdcall worker(void *unused) {
    (void)unused;
    int nsp_locked=0,nsp_fault=0,nsp_announced=0,nsp_fault_notified=0,nsp_stop_awaiting=0;
#ifdef FSA_CONTROL_TEST
    HRESULT hr=fsa_test_coinit?fsa_test_coinit(NULL,COINIT_MULTITHREADED):CoInitializeEx(NULL,COINIT_MULTITHREADED);
#else
    HRESULT hr=CoInitializeEx(NULL,COINIT_MULTITHREADED);
#endif
    if(FAILED(hr)) {
        publish(-1,UI(TXT_COM_FAILED));
        nsp_handle_worker_init_failure(&nsp_locked,&nsp_fault,&nsp_fault_notified);
        return exit_only_worker_state(&nsp_locked,&nsp_fault,&nsp_fault_notified,&nsp_stop_awaiting);
    }
    SpatialPolicy *p=NULL;
    hr=CoCreateInstance(&spatial_policy_class,NULL,CLSCTX_ALL,&spatial_policy_iid,(void**)&p);
    if(FAILED(hr))log_line(L"Spatial interface unavailable; PCM only",hr);
    int first=0;
#ifdef FSA_CONTROL_TEST
    int profiles_ready=fsa_test_init_profiles?fsa_test_init_profiles(&first):initialize_profiles(&first);
#else
    int profiles_ready=initialize_profiles(&first);
#endif
    if(!profiles_ready) {
        InterlockedExchange(&available_modes,0);
        InterlockedExchange(&profile_degraded,1);
        publish(-1,UI(TXT_INIT_FAILED));
        nsp_handle_worker_init_failure(&nsp_locked,&nsp_fault,&nsp_fault_notified);
        if(!quiet_start)PostMessageW(window,WM_NOTICE,10,0);
    } else {
        InterlockedExchange(&profile_degraded,0);
        route_lock_load();check_capabilities(p);
    }
    capture_profile_refresh_state();
    if(profiles_ready && !quiet_start && !web_command_requested && !nsp_playback_exists(ini))
        PostMessageW(window,WM_WEB_COMMAND,FSA_WEB_ROUTE_CONFIG,0);
    AL_Snapshot baseline={0};SpatialSettings baseline_spatial={0};int have_baseline=0;
    ULONGLONG capability_due=GetTickCount64()+30000;
    Debounce d={-1,0}; int cached=-1,verified=-1; ULONGLONG audit=0,retry=0; int failed_target=-1;
    LONG generation=-1;
    ULONGLONG nsp_due=0,route_due=0;
    int previous_spatial=NSP_SPATIAL_MISSING;
    ULONGLONG pipeline_due=0;int pipeline_first=1;
    HANDLE events[]={stop,wake};
    while(WaitForSingleObject(stop,0)!=WAIT_OBJECT_0) {
        films_tv_tick();
        web_publish();
        if(edid_process){
            DWORD result=1;
            if(WaitForSingleObject(edid_process,0)==WAIT_TIMEOUT){WaitForMultipleObjects(2,events,FALSE,250);continue;}
            GetExitCodeProcess(edid_process,&result);CloseHandle(edid_process);edid_process=NULL;
            if(p)p->v->release(p);p=NULL;
            CoCreateInstance(&spatial_policy_class,NULL,CLSCTX_ALL,&spatial_policy_iid,(void**)&p);
            InterlockedExchange(&edid_busy,0);check_capabilities(p);audit=0;capability_due=0;
            int verified=result==0 && (InterlockedCompareExchange(&edid_menu_state,0,0)&FSA_EDID_SUPPORTED);
            log_line(L"Manual EDID initialization and verification",verified?S_OK:E_FAIL);
            if(!InterlockedCompareExchange(&exit_requested,0,0))PostMessageW(window,WM_NOTICE,verified?4:5,0);
            PostMessageW(window,WM_STATUS,0,0);
        }
        if(capture_profile_process) {
            DWORD result=1;
            if(WaitForSingleObject(capture_profile_process,0)!=WAIT_TIMEOUT) {
                GetExitCodeProcess(capture_profile_process,&result);
                CloseHandle(capture_profile_process);capture_profile_process=NULL;
                FSA_CaptureStatus parsed={0};
                wchar_t status_path[MAX_PATH];
                if(capture_profile_data_path(L"capture-profile-status.json",status_path))
                    fsa_cp_read_status(status_path,&parsed);
                AcquireSRWLockExclusive(&state_lock);
                capture_profile_last_status=parsed;
                ReleaseSRWLockExclusive(&state_lock);
                InterlockedExchange(&capture_profile_busy,0);
                capture_profile_refresh_state();
                if(result!=0 && parsed.valid && parsed.reason[0]) {
                    wchar_t msg[160];
                    swprintf(msg,160,L"Capture layout update failed: reason=%ls elapsedMs=%llu",
                             parsed.reason,(unsigned long long)parsed.elapsed_ms);
                    log_line(msg,E_FAIL);
                } else {
                    log_line(L"Capture layout update",result==0?S_OK:E_FAIL);
                }
                if(!InterlockedCompareExchange(&exit_requested,0,0))PostMessageW(window,WM_NOTICE,result==0?6:7,0);
                PostMessageW(window,WM_STATUS,0,0);
            }
        }
        if(InterlockedCompareExchange(&exit_requested,0,0)){
            if(InterlockedExchange(&edid_requested,0)){InterlockedExchange(&edid_busy,0);InterlockedAnd(&edid_menu_state,~(LONG)FSA_EDID_BUSY);}
            InterlockedExchange(&profile_reset_requested,0);
            if(exit_ready()){
                if(capture_profile_process){CloseHandle(capture_profile_process);capture_profile_process=NULL;}
                if(p)p->v->release(p);CoUninitialize();
                InterlockedExchange(&exit_verified,1);PostMessageW(window,WM_EXIT_READY,0,0);return 0;
            }
            WaitForMultipleObjects(2,events,FALSE,2000);continue;
        }
        if(InterlockedExchange(&reload_requested,0)) { load_rules(); d.pending=-1; }
        if(InterlockedExchange(&profile_reset_requested,0)) {
            if(!nsp_locked && !InterlockedCompareExchange(&edid_busy,0,0)) {
                AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
                have_baseline=0;cached=-1;verified=-1;d.pending=-1;failed_target=-1;audit=0;
                if(reset_audio_profiles()) {
                    profiles_ready=1;
                    InterlockedExchange(&profile_degraded,0);
                    route_lock_load();check_capabilities(p);
                    capability_due=GetTickCount64()+30000;
                    pipeline_first=1;pipeline_due=0;
                    publish(-1,UI(TXT_PROFILE_RESET_OK));
                    PostMessageW(window,WM_STATUS,0,0);
                } else {
                    profiles_ready=0;
                    InterlockedExchange(&profile_degraded,1);
                    InterlockedExchange(&available_modes,0);
                    publish(-1,UI(TXT_INIT_FAILED));
                    if(!InterlockedCompareExchange(&exit_requested,0,0))PostMessageW(window,WM_NOTICE,11,0);
                    PostMessageW(window,WM_STATUS,0,0);
                }
            }
        }
        if(InterlockedCompareExchange(&profile_degraded,0,0)) {
            nsp_service_degraded_stop(&nsp_locked,&nsp_fault,&nsp_fault_notified,&nsp_stop_awaiting);
            WaitForMultipleObjects(2,events,FALSE,capture_profile_process?250:1000);
            continue;
        }
        /* Sync FSA snapshots before any idle-session hook/query/menu work.
           An active Merula session keeps its original endpoint until it stops. */
        if(!nsp_locked){
            int endpoint_changed=default_pcm_endpoint_changed();
            if(endpoint_changed || !profiles_ready){
                AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
                have_baseline=0;cached=-1;verified=-1;d.pending=-1;failed_target=-1;audit=0;
                InterlockedExchange(&available_modes,0);
                InterlockedExchange(&edid_menu_state,InterlockedCompareExchange(&edid_busy,0,0)?FSA_EDID_BUSY:0);
                int new_endpoint=0;
                profiles_ready=endpoint_changed>=0 && initialize_profiles(&new_endpoint);
                if(!profiles_ready){
                    publish(-1,UI(TXT_INIT_FAILED));WaitForMultipleObjects(2,events,FALSE,1000);continue;
                }
                log_line(L"Merula active endpoint snapshots synchronized",S_OK);
                check_capabilities(p);capability_due=GetTickCount64()+30000;
                pipeline_first=1;pipeline_due=0;
                InterlockedExchange(&pipeline_requested,3);
            }
        }
        if(InterlockedExchange(&edid_requested,0)){
            wchar_t requested[1024],output[MAX_PATH];
            AcquireSRWLockShared(&state_lock);wcscpy(requested,edid_request_endpoint);ReleaseSRWLockShared(&state_lock);
            check_capabilities(p);
            unsigned state=(unsigned)InterlockedCompareExchange(&edid_menu_state,0,0);
            if(state&FSA_EDID_SUPPORTED){InterlockedExchange(&edid_busy,0);check_capabilities(p);continue;}
            HRESULT started=E_INVALIDARG;
            if(!nsp_locked && !wcscmp(requested,profiles[0].endpoint) && (state&FSA_EDID_ELIGIBLE) && !(state&FSA_EDID_SUPPORTED) && default_pcm_endpoint_changed()==0){
                swprintf(output,MAX_PATH,L"%ls\\edid-operations\\%lu-%llu",root,GetCurrentProcessId(),GetTickCount64());
                log_line(output,S_OK);started=pipeline_edid_begin(requested,output,&edid_process);
            }
            if(SUCCEEDED(started)){publish(-1,UI(TXT_EDID_WRITING));continue;}
            InterlockedExchange(&edid_busy,0);check_capabilities(p);
            log_line(L"Manual EDID request rejected before write",started);PostMessageW(window,WM_NOTICE,5,0);
        }
        LONG lock_action=InterlockedExchange(&route_lock_requested,0);
        if(lock_action){
            HRESULT changed=route_lock_change(p,lock_action);log_line(L"Merula Lock snapshot",changed);
            InterlockedExchange(&route_lock_busy,0);check_capabilities(p);InterlockedIncrement(&control_generation);InterlockedExchange(&reload_requested,1);
            if(FAILED(changed)){int shown;AcquireSRWLockShared(&state_lock);shown=current;ReleaseSRWLockShared(&state_lock);publish(shown,UI(TXT_NSP_LOCK_SELECT_FIRST));}
            PostMessageW(window,WM_STATUS,0,0);
        }
        LONG pipeline_action=InterlockedExchange(&pipeline_requested,0);
        if(pipeline_action==2 || pipeline_action==3){log_line(L"Pipeline enumeration recovery",pipeline_command(L"recover"));pipeline_due=GetTickCount64()+8000;}
        if(pipeline_action==1 || pipeline_action==3 || GetTickCount64()>=pipeline_due){
            int persist=GetPrivateProfileIntW(L"NSP",L"PersistEnumerationHook",0,ini)!=0;
            int hp=GetPrivateProfileIntW(L"NSP",L"HookHeadphones",0,ini)!=0,sp=GetPrivateProfileIntW(L"NSP",L"HookSpeakers",0,ini)!=0;
            /* FSA keeps the independent resident online. Never use config alone
               as proof of a live hook or as a reason to bypass endpoint identity. */
            if((persist || pipeline_action==3 || pipeline_first) && ((hp && !pipeline_live(profiles[0].endpoint,1)) || (sp && !pipeline_live(profiles[0].endpoint,2))))
                log_line(L"Pipeline enumeration ensure",pipeline_command(L"ensure"));
            pipeline_first=0;check_capabilities(p);
            pipeline_due=GetTickCount64()+8000;
        }
        if(pipeline_action)check_capabilities(p);
        LONG latest=InterlockedCompareExchange(&control_generation,0,0);
        if(latest!=generation) { generation=latest; d.pending=-1; audit=0; }
        if(InterlockedExchange(&capture_requested,0)) {
            hr=capture_intent(p);log_line(L"Intent capture",hr);PostMessageW(window,WM_NOTICE,SUCCEEDED(hr)?2:3,0);audit=0;
        }
        if(nsp_configured() && (GetTickCount64()>=nsp_due || InterlockedCompareExchange(&nsp_requested,0,0))) {
            int was_locked=nsp_locked;
            LONG request=0;
            int code;
            int spatial=NSP_SPATIAL_MISSING;
            if(nsp_has_pending_control()){
                code=NSP_UNKNOWN;
            } else {
                request=InterlockedExchange(&nsp_requested,0);
                if(request==1 && !nsp_locked) {
                if(!nsp_playback_output_ready(ini)){
                    log_line(L"Merula start blocked: output device not configured; opening Configuration",S_OK);
                    InterlockedExchange(&nsp_starting,0);
                    nsp_set_ui_lock_persistent(0);
                    InterlockedExchange(&nsp_fault_state,0);
                    if(!quiet_start)PostMessageW(window,WM_WEB_COMMAND,FSA_WEB_ROUTE_CONFIG_SETUP,0);
                    PostMessageW(window,WM_STATUS,0,0);
                    code=NSP_STOPPED;
                } else {
                    AcquireSRWLockExclusive(&state_lock);if(InterlockedCompareExchange(&route_lock_index,0,0)<0)automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
                    nsp_locked=1;nsp_fault=0;
                    nsp_announced=0;
                    nsp_clear_fault_category();
                    HRESULT selected=E_ACCESSDENIED;
                    void *audio_host=NULL;
                    if(!nsp_start_cancelled() && (InterlockedCompareExchange(&route_lock_index,0,0)<0 || route_lock_bound())){
                        selected=al_open_audio_host(profiles[0].endpoint,&audio_host);
                        log_line(L"Merula audio host initialization",selected);
                        if(SUCCEEDED(selected))selected=E_ACCESSDENIED;
                        else nsp_record_fault_category_ascii("device_unavailable");
                    }
                    int preflight_code=NSP_UNKNOWN;
                    if(audio_host){
                        preflight_code=nsp_control(L"preflight");
                        if(preflight_code==NSP_PREFLIGHT && !nsp_start_cancelled()){
                            int locked_front=InterlockedCompareExchange(&route_lock_index,0,0);
                            unsigned required=(unsigned)InterlockedCompareExchange(&route_lock_hook_mask,0,0);
                            int ready=locked_front<0 || route_lock_reassert(locked_front,required);
                            if(ready && locked_front>=0 && required && pipeline_live(profiles[0].endpoint,locked_front) && !pipeline_live_flags(profiles[0].endpoint,locked_front,2))ready=SUCCEEDED(pipeline_command(L"recover"));
                            /* Old installations retain Sonic behavior until configured. */
                            wchar_t init[MAX_PATH];GetPrivateProfileStringW(L"NSP",L"PipelineInitScript",L"",init,MAX_PATH,ini);
                            selected=!ready?E_FAIL:init[0]?pipeline_command(L"prepare"):pipeline_index()==0?switch_mode(p,MODE_SONIC):E_INVALIDARG;
                        }
                    }
                    int cancelled=nsp_start_cancelled();
                    if(!cancelled && audio_host && preflight_code==NSP_STOPPED){
                        al_close_audio_host(audio_host);
                        log_line(L"Merula start blocked: output device not configured; opening Configuration",S_OK);
                        nsp_locked=0;
                        InterlockedExchange(&nsp_starting,0);
                        nsp_set_ui_lock_persistent(0);
                        InterlockedExchange(&nsp_fault_state,0);
                        if(!quiet_start)PostMessageW(window,WM_WEB_COMMAND,FSA_WEB_ROUTE_CONFIG_SETUP,0);
                        PostMessageW(window,WM_STATUS,0,0);
                        code=NSP_STOPPED;
                    } else {
                        code=cancelled?NSP_BUSY:SUCCEEDED(selected)?nsp_control(L"start"):NSP_UNKNOWN;
                        al_close_audio_host(audio_host);
                        if(FAILED(selected) && !cancelled)nsp_fault=1;
                    }
                }
                } else if(!request) {
                    code=nsp_poll_status(nsp_locked);
                } else code=nsp_control(request==3?L"emergency-stop":request==2?L"stop":L"status");
            }
            web_nsp_code=code;
            retry_start_after_stop(request,code,was_locked);
            nsp_due=GetTickCount64()+2000;
            if(!nsp_blocks_rules(code)){
                if(nsp_locked && !GetPrivateProfileIntW(L"NSP",L"PersistEnumerationHook",0,ini) &&
                   (GetPrivateProfileIntW(L"NSP",L"HookHeadphones",0,ini) || GetPrivateProfileIntW(L"NSP",L"HookSpeakers",0,ini)))
                    log_line(L"Nonpersistent pipeline enumeration recovery",pipeline_command(L"recover"));
                InterlockedExchange(&nsp_starting,0);
                InterlockedExchange(&nsp_fault_state,0);
                nsp_locked=0;nsp_fault=0;nsp_announced=0;nsp_fault_notified=0;have_baseline=0;audit=0;
                LONG target=InterlockedExchange(&nsp_next_mode,-1);
                if(target>=MODE_STEREO && target<MODE_COUNT && target!=MODE_NSP && (available_modes&(1u<<target))){
                    AcquireSRWLockExclusive(&state_lock);if(InterlockedCompareExchange(&route_lock_index,0,0)<0 || !automatic){manual=target;automatic=0;}ReleaseSRWLockExclusive(&state_lock);
                    InterlockedIncrement(&control_generation);
                    log_line(L"Merula stopped and verified; applying requested audio mode",S_OK);
                }
            }
            else {
                nsp_locked=1;
                AcquireSRWLockExclusive(&state_lock);if(InterlockedCompareExchange(&route_lock_index,0,0)<0 || nsp_fault)automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
                AL_Snapshot check,default_endpoint;SpatialSettings selection;int observed=-1;
                HRESULT read=read_actual(p,&check,&selection,&observed);
                if(SUCCEEDED(read)) {
                    HRESULT endpoint_read=al_capture(NULL,&default_endpoint);
                    if(FAILED(endpoint_read) || wcscmp(default_endpoint.endpoint,profiles[0].endpoint))read=E_FAIL;
                }
                if(nsp_verified(code,SUCCEEDED(read) && pipeline_selected(&selection),nsp_fault)){
                    if(!request)spatial=nsp_spatial_output;
                    InterlockedExchange(&nsp_starting,0);InterlockedExchange(&nsp_fault_state,0);nsp_fault_notified=0;
                    publish(MODE_NSP,UI(spatial==NSP_SPATIAL_WARNING?TXT_NSP_SPATIAL_WARNING:TXT_NSP_FRONTEND_VERIFIED));
                    if(!nsp_announced){InterlockedExchange(&nsp_success_requested,1);nsp_announced=1;PostMessageW(window,WM_STATUS,0,0);}
                }
                else {
                    if(code!=NSP_BUSY || nsp_fault)InterlockedExchange(&nsp_starting,0);
                    InterlockedExchange(&nsp_fault_state,(code!=NSP_BUSY || nsp_fault)?1:0);
                    if(code==11){
                        publish(-1,UI(TXT_NSP_STARTING_STOPPING));
                    } else {
                        wchar_t fault_cat[64];
                        nsp_get_fault_category(fault_cat,64);
                        FSA_Text fault_txt=nsp_fault_text_id(fault_cat);
                        publish(-1,UI(fault_txt));
                        if(!nsp_fault_notified){
                            nsp_fault_notified=1;
                            PostMessageW(window,WM_FAULT_NOTICE,(WPARAM)fault_txt,0);
                        }
                    }
                    if(code==0 && (FAILED(read) || !pipeline_selected(&selection)) && !nsp_fault){nsp_fault=1;InterlockedExchange(&nsp_fault_state,1);nsp_control(L"emergency-stop");}
                }
            }
            if(spatial!=previous_spatial && (spatial==NSP_SPATIAL_WARNING || previous_spatial==NSP_SPATIAL_WARNING))
                PostMessageW(window,WM_SPATIAL_NOTICE,(WPARAM)spatial,0);
            previous_spatial=spatial;
        } else if(!nsp_configured() && (InterlockedCompareExchange(&nsp_requested,0,0) || InterlockedCompareExchange(&nsp_starting,0,0) || nsp_locked || InterlockedCompareExchange(&nsp_ui_locked,0,0) || nsp_session_marker_exists() || nsp_has_pending_control())) {
            nsp_handle_unconfigured_request(&nsp_locked,&nsp_fault,&nsp_fault_notified);
        }
        nsp_set_ui_lock_persistent(nsp_locked);
        if(nsp_locked){
            int route_auto;AcquireSRWLockShared(&state_lock);route_auto=automatic;ReleaseSRWLockShared(&state_lock);
            InterlockedExchange(&foreground_needed,route_auto && has_foreground);
            if(route_auto && !nsp_fault && InterlockedCompareExchange(&route_lock_index,0,0)>=0 && GetTickCount64()>=route_due){
                int target=-1;ULONGLONG now=GetTickCount64();route_due=now+500;
                if(observe_rules(&target)){
                    target=route_lock_target(InterlockedCompareExchange(&route_lock_index,0,0),target);
                    int stable=settled(&d,target,now,debounce_ms);
                    if(target>=MODE_STEREO && target<MODE_ATMOS && (available_modes&(1u<<target)) && stable){
                        InterlockedExchange(&nsp_next_mode,target);nsp_queue_request(2);SetEvent(wake);
                    }
                }
            }
            HANDLE pending[]={stop,wake};if(WaitForMultipleObjects(2,pending,FALSE,250)==WAIT_OBJECT_0)break;continue;
        }
        int auto_mode,lock_mode;
        AcquireSRWLockShared(&state_lock); auto_mode=automatic; lock_mode=manual; ReleaseSRWLockShared(&state_lock);
        InterlockedExchange(&foreground_needed,auto_mode && has_foreground);
        ULONGLONG now=GetTickCount64();
        if(now>=audit) {
            AL_Snapshot actual;SpatialSettings settings;
            hr=read_actual(p,&actual,&settings,&cached);
            if(SUCCEEDED(hr)) {
                if(have_baseline && !actual_equal(&actual,&settings,&baseline,&baseline_spatial)) {
                    AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
                    auto_mode=0;lock_mode=-1;d.pending=-1;PostMessageW(window,WM_STATUS,0,0);
                    log_line(L"External audio change: manual lock",S_OK);
                }
                baseline=actual;baseline_spatial=settings;have_baseline=1;verified=matches_profile(cached,&actual,&settings)?cached:-1;
            } else {cached=-1;verified=-1;have_baseline=0;}
            if(now>=capability_due){
                check_capabilities(p);
                capability_due=now+30000;
            }
            if(SUCCEEDED(hr)) InterlockedExchange(&worker_read_ok,1);
            publish(cached,FAILED(hr)?UI(TXT_UNAVAILABLE):UI(TXT_READY)); audit=now+10000;
        }
        int target=lock_mode;
        if(auto_mode && !observe_rules(&target)) target=-1;
        target=route_lock_target(InterlockedCompareExchange(&route_lock_index,0,0),target);
        if(target>=0 && !(available_modes&(1<<target)))target=-1;
        if(target==MODE_NSP && (lock_mode>=0 || settled(&d,target,now,debounce_ms))){
            InterlockedExchange(&nsp_starting,1);nsp_queue_request(1);SetEvent(wake);continue;
        }
        if(target>=0 && (lock_mode>=0 || settled(&d,target,now,debounce_ms)) && target!=verified &&
           (target!=failed_target || now>=retry)) {
            if(generation!=InterlockedCompareExchange(&control_generation,0,0))continue;
            if(have_baseline) {
                AL_Snapshot live;SpatialSettings live_settings;int mode;
                HRESULT read=read_actual(p,&live,&live_settings,&mode);
                if(FAILED(read)){audit=0;continue;}
                if(!actual_equal(&live,&live_settings,&baseline,&baseline_spatial)) {audit=0;continue;}
            }
            publish(cached,UI(TXT_SWITCHING));
            hr=switch_mode(p,target);
            log_line(names[target],hr);
            if(SUCCEEDED(hr)) {
                cached=verified=target;failed_target=-1;publish(cached,UI(TXT_VERIFIED));
                int observed;have_baseline=SUCCEEDED(read_actual(p,&baseline,&baseline_spatial,&observed));
                AcquireSRWLockExclusive(&state_lock);if(!automatic && manual==target)manual=-1;ReleaseSRWLockExclusive(&state_lock);
            }
            else { cached=verified=-1; failed_target=target; retry=now+30000; publish(-1,UI(TXT_SWITCH_FAILED)); }
            audit=GetTickCount64()+10000;
        }
        ULONGLONG after=GetTickCount64();
        ULONGLONG due=(auto_mode && target>=0 && d.pending>=0 && after-d.since<debounce_ms)?d.since+debounce_ms:0;
        DWORD delay=next_wait(after,audit,auto_mode && enabled_rules,due,
                             target>=0 && target==failed_target && retry>after?retry:0);
        if(nsp_configured() && delay>2000)delay=2000;
        if(delay>1000)delay=1000; /* FSA default-device synchronization cadence. */
        if(capture_profile_process && delay>250)delay=250;
        if(WaitForMultipleObjects(2,events,FALSE,delay)==WAIT_OBJECT_0) break;
    }
    if(capture_profile_process){CloseHandle(capture_profile_process);capture_profile_process=NULL;}
    if(p)p->v->release(p); CoUninitialize(); return 0;
}
static NOTIFYICONDATAW tray;
static const wchar_t *mode_display_label(int mode) {
    static const FSA_Text ids[MODE_COUNT]={
        TXT_STEREO,TXT_51,TXT_71,TXT_ATMOS_HT,TXT_DTS_HT,TXT_SONIC,TXT_NSP,
        TXT_ATMOS_HEADPHONES,TXT_ATMOS_SPEAKERS,TXT_DTS_HEADPHONES,TXT_DTS_ULTRA
    };
    return mode>=0 && mode<MODE_COUNT?UI(ids[mode]):UI(TXT_UNKNOWN);
}
static void update_tray(void) {
    AcquireSRWLockShared(&state_lock);
    int known=current>=0 && current<MODE_COUNT;
    int fault=InterlockedCompareExchange(&nsp_fault_state,0,0)!=0;
    int cp_busy=InterlockedCompareExchange(&capture_profile_busy,0,0)!=0;
    int starting=!fault && (InterlockedCompareExchange(&nsp_starting,0,0)!=0 || cp_busy || !known);
    ULONGLONG now=GetTickCount64();int frontend=pipeline_index();
    int source=frontend>=0?pipeline_modes[frontend]:MODE_NSP;
    if(fault || starting || current!=MODE_NSP)success_spinning=0;
    if(InterlockedExchange(&nsp_success_requested,0) && !fault && !starting && current==MODE_NSP){
        BOOL animation=TRUE;SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION,0,&animation,0);
        if(animation){success_started=now;success_spinning=1;}
    }
    if(success_spinning && now-success_started>=FSA_SPIN_FRAMES*FSA_SUCCESS_INTERVAL_MS)success_spinning=0;
    if(success_spinning && success_source!=source){
        free_spinner(success_icons);success_source=-1;
        if(make_spinner(tray_icon_running?tray_icon_running:mode_icons[source],GetSystemMetrics(SM_CXSMICON),GetSystemMetrics(SM_CYSMICON),success_icons))success_source=source;
        else success_spinning=0;
    }
    int kind=starting?1:success_spinning?2:0;
    if(kind && (!spin_timer || kind!=spin_kind)){
        if(kind==1)spin_started=now;
        spin_timer=SetTimer(window,TIMER_NSP_SPIN,kind==2?FSA_SUCCESS_INTERVAL_MS:FSA_SPIN_INTERVAL_MS,NULL)!=0;
    }
    if(!kind && spin_timer){KillTimer(window,TIMER_NSP_SPIN);spin_timer=0;}
    spin_kind=kind;
    unsigned frame=(unsigned)((GetTickCount64()-spin_started)/FSA_SPIN_INTERVAL_MS%FSA_SPIN_FRAMES);
    HICON base_icon=current==MODE_NSP?(tray_icon_running?tray_icon_running:mode_icons[source]):(tray_icon_idle?tray_icon_idle:mode_icons[MODE_STEREO]);
    tray.hIcon=fault?(tray_icon_fault?tray_icon_fault:base_icon):
        starting?(starting_icons[frame]?starting_icons[frame]:base_icon):
        success_spinning?success_icons[(now-success_started)/FSA_SUCCESS_INTERVAL_MS]:base_icon;
    const wchar_t *label=current==MODE_NSP?fsa_locked_nsp_label(language,frontend):known?mode_display_label(current):UI(TXT_UNKNOWN);
    const wchar_t *tip_status=cp_busy?UI(TXT_CAPTURE_LAYOUT_BUSY):status;
    fsa_format_tray_tooltip(tray.szTip,sizeof(tray.szTip)/sizeof(*tray.szTip),label,automatic?UI(TXT_AUTO):UI(TXT_MANUAL),tip_status,UI(TXT_TRAY_WEB_HINT));
    ReleaseSRWLockShared(&state_lock); Shell_NotifyIconW(NIM_MODIFY,&tray);
}
static int startup_enabled(void) {
    wchar_t value[2*MAX_PATH],path[MAX_PATH],expected[2*MAX_PATH];DWORD bytes=sizeof(value);
    GetModuleFileNameW(NULL,path,MAX_PATH);swprintf(expected,2*MAX_PATH,L"\"%ls\"",path);
    return RegGetValueW(HKEY_CURRENT_USER,L"Software\\Microsoft\\Windows\\CurrentVersion\\Run",L"Merula",RRF_RT_REG_SZ,NULL,value,&bytes)==ERROR_SUCCESS && !_wcsicmp(value,expected);
}
static void toggle_startup(void) {
    HKEY key;LONG result=RegCreateKeyExW(HKEY_CURRENT_USER,L"Software\\Microsoft\\Windows\\CurrentVersion\\Run",0,NULL,0,KEY_SET_VALUE,NULL,&key,NULL);
    if(result==ERROR_SUCCESS) {
        if(startup_enabled())result=RegDeleteValueW(key,L"Merula");
        else {wchar_t path[MAX_PATH],value[2*MAX_PATH];GetModuleFileNameW(NULL,path,MAX_PATH);swprintf(value,2*MAX_PATH,L"\"%ls\"",path);result=RegSetValueExW(key,L"Merula",0,REG_SZ,(BYTE*)value,(DWORD)((wcslen(value)+1)*sizeof(wchar_t)));}
        RegCloseKey(key);
    }
    if(result!=ERROR_SUCCESS)MessageBoxW(window,UI(TXT_STARTUP_FAILED),L"Merula",MB_ICONERROR);
}
static void open_text(const wchar_t *path) {
    wchar_t argument[2*MAX_PATH];swprintf(argument,2*MAX_PATH,L"\"%ls\"",path);
    ShellExecuteW(window,L"open",L"notepad.exe",argument,NULL,SW_SHOWNORMAL);
}
typedef struct {
    int choice;
    int done;
} RecoveryDialogState;
static LRESULT CALLBACK recovery_dialog_proc(HWND hwnd,UINT msg,WPARAM w,LPARAM l) {
    RecoveryDialogState *st=(RecoveryDialogState*)GetWindowLongPtrW(hwnd,GWLP_USERDATA);
    if(msg==WM_NCCREATE) {
        st=(RecoveryDialogState*)((CREATESTRUCTW*)l)->lpCreateParams;
        SetWindowLongPtrW(hwnd,GWLP_USERDATA,(LONG_PTR)st);
    }
    if(msg==WM_COMMAND && st) {
        WORD id=LOWORD(w);
        if(id==101 || id==102 || id==IDCANCEL) {
            st->choice=(id==101)?1:(id==102)?2:0;
            st->done=1;
            DestroyWindow(hwnd);
            return 0;
        }
    }
    if(msg==WM_TIMER && w==1 && st) {
        if(InterlockedCompareExchange(&exit_requested,0,0)) {
            st->choice=0;
            st->done=1;
            DestroyWindow(hwnd);
        }
        return 0;
    }
    if(msg==WM_CLOSE && st) {
        st->choice=0;
        st->done=1;
        DestroyWindow(hwnd);
        return 0;
    }
    if(msg==WM_DESTROY && st) {
        KillTimer(hwnd,1);
        st->done=1;
        return 0;
    }
    return DefWindowProcW(hwnd,msg,w,l);
}
static int show_recovery_dialog(HWND owner,const wchar_t *body,const wchar_t *primary_btn,
                                const wchar_t *secondary_btn,const wchar_t *close_btn) {
    if(InterlockedCompareExchange(&exit_requested,0,0))return 0;
    HINSTANCE instance=(HINSTANCE)GetWindowLongPtrW(owner,GWLP_HINSTANCE);
    if(!instance)instance=GetModuleHandleW(NULL);
    WNDCLASSW wc={0};
    wc.lpfnWndProc=recovery_dialog_proc;
    wc.hInstance=instance;
    wc.lpszClassName=L"MerulaRecoveryDialog";
    wc.hCursor=LoadCursorW(NULL,MAKEINTRESOURCEW(32512));
    wc.hbrBackground=(HBRUSH)(COLOR_WINDOW+1);
    wc.hIcon=app_icon;
    RegisterClassW(&wc);
    int dpi=(int)GetDpiForWindow(owner);
    if(!dpi)dpi=96;
    int margin=MulDiv(16,dpi,96);
    int gap=MulDiv(8,dpi,96);
    int client_w=MulDiv(460,dpi,96);
    int btn_h=MulDiv(30,dpi,96);
    HFONT font=CreateFontW(-MulDiv(13,dpi,96),0,0,0,FW_NORMAL,0,0,0,DEFAULT_CHARSET,0,0,CLEARTYPE_QUALITY,0,L"Segoe UI");
    HDC dc=GetDC(NULL);
    HGDIOBJ old_font=font?SelectObject(dc,font):NULL;
    RECT text_rc={0,0,client_w-margin*2,0};
    DrawTextW(dc,body,-1,&text_rc,DT_CALCRECT|DT_WORDBREAK|DT_NOPREFIX);
    int max_text_h=MulDiv(300,dpi,96);
    int text_h=text_rc.bottom-text_rc.top+MulDiv(8,dpi,96);
    if(text_h<MulDiv(48,dpi,96))text_h=MulDiv(48,dpi,96);
    if(text_h>max_text_h)text_h=max_text_h;
    int w1=0,w2=0,w3=0;
    const wchar_t *labels[3]={primary_btn,secondary_btn,close_btn};
    int widths[3]={0,0,0};
    for(int i=0;i<3;i++) {
        if(!labels[i] || !labels[i][0])continue;
        SIZE sz={0};
        GetTextExtentPoint32W(dc,labels[i],(int)wcslen(labels[i]),&sz);
        int w=sz.cx+MulDiv(28,dpi,96);
        if(w<MulDiv(92,dpi,96))w=MulDiv(92,dpi,96);
        widths[i]=w;
    }
    w1=widths[0];w2=widths[1];w3=widths[2];
    if(old_font)SelectObject(dc,old_font);
    ReleaseDC(NULL,dc);
    int total_btn_w=w1+w2+w3+gap*2;
    if(total_btn_w+margin*2>client_w)client_w=total_btn_w+margin*2;
    int client_h=margin+text_h+margin+btn_h+margin;
    RECT win_rc={0,0,client_w,client_h};
    DWORD style=WS_OVERLAPPED|WS_CAPTION|WS_SYSMENU;
    AdjustWindowRectEx(&win_rc,style,FALSE,WS_EX_DLGMODALFRAME|WS_EX_TOPMOST);
    int win_w=win_rc.right-win_rc.left;
    int win_h=win_rc.bottom-win_rc.top;
    POINT pt={0,0};GetCursorPos(&pt);
    MONITORINFO mi={.cbSize=sizeof(mi)};
    GetMonitorInfoW(MonitorFromPoint(pt,MONITOR_DEFAULTTONEAREST),&mi);
    int x=mi.rcWork.left+(mi.rcWork.right-mi.rcWork.left-win_w)/2;
    int y=mi.rcWork.top+(mi.rcWork.bottom-mi.rcWork.top-win_h)/2;
    RecoveryDialogState st={0,0};
    HWND dlg=CreateWindowExW(WS_EX_DLGMODALFRAME|WS_EX_TOPMOST,wc.lpszClassName,L"Merula",style,
                             x,y,win_w,win_h,owner,NULL,instance,&st);
    if(!dlg){if(font)DeleteObject(font);return 0;}
    if(app_icon_small)SendMessageW(dlg,WM_SETICON,ICON_SMALL,(LPARAM)app_icon_small);
    HWND lbl=CreateWindowExW(0,L"STATIC",body,WS_CHILD|WS_VISIBLE|SS_LEFT|SS_NOPREFIX,
                             margin,margin,client_w-margin*2,text_h,dlg,NULL,instance,NULL);
    int btn_y=margin+text_h+margin;
    int rx=client_w-margin;
    HWND b3=NULL,b2=NULL,b1=NULL;
    if(w3) {
        rx-=w3;
        b3=CreateWindowExW(0,L"BUTTON",close_btn,WS_CHILD|WS_VISIBLE|WS_TABSTOP|BS_PUSHBUTTON,
                           rx,btn_y,w3,btn_h,dlg,(HMENU)(INT_PTR)IDCANCEL,instance,NULL);
        rx-=gap;
    }
    if(w2) {
        rx-=w2;
        b2=CreateWindowExW(0,L"BUTTON",secondary_btn,WS_CHILD|WS_VISIBLE|WS_TABSTOP|BS_PUSHBUTTON,
                           rx,btn_y,w2,btn_h,dlg,(HMENU)(INT_PTR)102,instance,NULL);
        rx-=gap;
    }
    if(w1) {
        rx-=w1;
        b1=CreateWindowExW(0,L"BUTTON",primary_btn,WS_CHILD|WS_VISIBLE|WS_TABSTOP|BS_DEFPUSHBUTTON,
                           rx,btn_y,w1,btn_h,dlg,(HMENU)(INT_PTR)101,instance,NULL);
    }
    if(font) {
        if(lbl)SendMessageW(lbl,WM_SETFONT,(WPARAM)font,FALSE);
        if(b1)SendMessageW(b1,WM_SETFONT,(WPARAM)font,FALSE);
        if(b2)SendMessageW(b2,WM_SETFONT,(WPARAM)font,FALSE);
        if(b3)SendMessageW(b3,WM_SETFONT,(WPARAM)font,FALSE);
    }
    SetTimer(dlg,1,200,NULL);
    ShowWindow(dlg,SW_SHOWNORMAL);
    SetForegroundWindow(dlg);
    if(b1)SetFocus(b1);
    MSG msg;
    while(!st.done) {
        if(InterlockedCompareExchange(&exit_requested,0,0)){DestroyWindow(dlg);break;}
        int r=GetMessageW(&msg,NULL,0,0);
        if(r<=0){if(!r)PostQuitMessage((int)msg.wParam);break;}
        if(IsWindow(dlg) && IsDialogMessageW(dlg,&msg))continue;
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if(IsWindow(dlg))DestroyWindow(dlg);
    if(font)DeleteObject(font);
    return st.choice;
}
static void request_manual_mode(int target) {
    if(InterlockedCompareExchange(&edid_busy,0,0))return;
    if(InterlockedCompareExchange(&exit_requested,0,0))return;
    if(target<MODE_STEREO || target>=MODE_COUNT || target==MODE_NSP)return;
    if(route_lock_target(InterlockedCompareExchange(&route_lock_index,0,0),target)==MODE_NSP){
        if(!(available_modes&(1u<<MODE_NSP)))return;
        if(!nsp_playback_output_ready(ini)){
            log_line(L"Merula start blocked: output device not configured; opening Configuration",S_OK);
            if(!quiet_start)web_open(FSA_WEB_ROUTE_CONFIG_SETUP);
            return;
        }
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;int running=current==MODE_NSP;ReleaseSRWLockExclusive(&state_lock);
        if(!running){InterlockedExchange(&nsp_starting,1);InterlockedExchange(&nsp_next_mode,-1);nsp_queue_request(1);SetEvent(wake);}
        return;
    }
    if(!(available_modes&(1u<<target)))return;
    AcquireSRWLockExclusive(&state_lock);automatic=0;ReleaseSRWLockExclusive(&state_lock);
    if(InterlockedCompareExchange(&nsp_ui_locked,0,0)){
        InterlockedExchange(&nsp_starting,0);
        InterlockedExchange(&nsp_next_mode,target);
        nsp_queue_request(2);
        publish(-1,UI(TXT_NSP_STOPPING_SWITCH));
    }else{
        AcquireSRWLockExclusive(&state_lock);manual=target;automatic=0;int already_selected=current==target;ReleaseSRWLockExclusive(&state_lock);
        int front=pipeline_format_for_mode(target);
        if(already_selected && front>=0)WritePrivateProfileStringW(L"NSP",L"FrontendFormat",pipeline_names[front],ini);
        InterlockedIncrement(&control_generation);
    }
    SetEvent(wake);
}
static void read_menu_state(FSA_MenuState *state){
    memset(state,0,sizeof(*state));state->language=language;state->frontend=pipeline_index();
    state->edid=(unsigned)InterlockedCompareExchange(&edid_menu_state,0,0);
    state->extreme=(GetPrivateProfileIntW(L"NSP",L"PersistEnumerationHook",0,ini)?1u:0u)|
                  (GetPrivateProfileIntW(L"NSP",L"HookHeadphones",0,ini)?2u:0u)|
                  (GetPrivateProfileIntW(L"NSP",L"HookSpeakers",0,ini)?4u:0u);
    int locked=InterlockedCompareExchange(&route_lock_index,0,0);
    if(locked>=0){state->extreme|=FSA_MENU_ROUTE_LOCK;state->frontend=locked;}
    if(InterlockedCompareExchange(&route_lock_busy,0,0))state->extreme|=FSA_MENU_LOCK_PENDING;
    state->nsp_locked=InterlockedCompareExchange(&nsp_ui_locked,0,0);
    AcquireSRWLockShared(&state_lock);state->selected=current;state->automatic=automatic;ReleaseSRWLockShared(&state_lock);
    state->available=(unsigned)InterlockedCompareExchange(&available_modes,0,0);state->startup=startup_enabled();
    state->capture=(unsigned)InterlockedCompareExchange(&capture_profile_state,0,0)|
        (InterlockedCompareExchange(&capture_profile_busy,0,0)?FSA_CP_BUSY:0u);
}
static void pipeline_menu_action(UINT command){
    if(InterlockedCompareExchange(&edid_busy,0,0))return;
    if(command==414){
        unsigned state=(unsigned)InterlockedCompareExchange(&edid_menu_state,0,0);
        if(!(state&FSA_EDID_ELIGIBLE) || (state&FSA_EDID_SUPPORTED) || InterlockedCompareExchange(&nsp_ui_locked,0,0))return;
        if(InterlockedCompareExchange(&edid_busy,1,0))return;
        AcquireSRWLockExclusive(&state_lock);wcscpy(edid_request_endpoint,edid_state_endpoint);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        InterlockedOr(&edid_menu_state,FSA_EDID_BUSY);InterlockedExchange(&edid_requested,1);
        PostMessageW(window,WM_STATUS,0,0);SetEvent(wake);return;
    }
    if(command==311){
        if(!InterlockedExchange(&route_lock_busy,1)){InterlockedExchange(&route_lock_requested,InterlockedCompareExchange(&route_lock_index,0,0)>=0?2:1);SetEvent(wake);}
        return;
    }
    if(command<410 || command>413)return;
    if(command<=412 && InterlockedCompareExchange(&route_lock_index,0,0)>=0)return;
    const wchar_t *keys[]={L"PersistEnumerationHook",L"HookHeadphones",L"HookSpeakers"};
    if(command<=412 && !InterlockedCompareExchange(&nsp_ui_locked,0,0)){int index=(int)command-410;int old=GetPrivateProfileIntW(L"NSP",keys[index],0,ini)!=0;WritePrivateProfileStringW(L"NSP",keys[index],old?L"0":L"1",ini);InterlockedExchange(&pipeline_requested,3);}
    if(command==413){WritePrivateProfileStringW(L"NSP",L"PersistEnumerationHook",L"0",ini);InterlockedExchange(&pipeline_requested,2);}
    InterlockedExchange(&reload_requested,1);SetEvent(wake);
}
static void request_nsp_toggle(void){
    if(InterlockedCompareExchange(&edid_busy,0,0) || InterlockedCompareExchange(&exit_requested,0,0))return;
    FSA_MenuState state={0};
    AcquireSRWLockShared(&state_lock);state.selected=current;ReleaseSRWLockShared(&state_lock);
    state.nsp_locked=InterlockedCompareExchange(&nsp_ui_locked,0,0);
    LONG request=fsa_nsp_toggle_request(&state);
    if(request==1 && !(InterlockedCompareExchange(&available_modes,0,0)&(1u<<MODE_NSP)))return;
    if(request==1 && !nsp_playback_output_ready(ini)){
        log_line(L"Merula start blocked: output device not configured; opening Configuration",S_OK);
        if(!quiet_start)web_open(FSA_WEB_ROUTE_CONFIG_SETUP);
        return;
    }
    AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
    InterlockedExchange(&nsp_starting,request==1);update_tray();
    InterlockedExchange(&nsp_next_mode,-1);nsp_latch_ui_command_lock();
    nsp_queue_request(request);SetEvent(wake);
}
static void menu(void) {
    static int showing=0;if(showing)return;
    FSA_MenuState state;read_menu_state(&state);
    showing=1;UINT command=fsa_popup(window,&state);showing=0;
    if(!IsWindow(window))return;
    if(InterlockedCompareExchange(&edid_busy,0,0) && command!=204 && command!=205 && command!=209 && command!=FSA_CMD_WEB_UI && command!=FSA_CMD_WEB_CONFIG)return;
    if(InterlockedCompareExchange(&exit_requested,0,0) && command!=209 && command!=205 && command!=204)return;
    if(command==FSA_CMD_WEB_UI){web_open(FSA_WEB_ROUTE_HOME);return;}
    if(command==FSA_CMD_WEB_CONFIG){web_open(FSA_WEB_ROUTE_CONFIG);return;}
    if(command==311 || (command>=410 && command<=414)){
        pipeline_menu_action(command);return;
    }
    if(command==106){request_nsp_toggle();return;}
    if(command==FSA_CMD_CAPTURE_LAYOUT || command==FSA_CMD_CAPTURE_IMPORT){
        if(InterlockedCompareExchange(&nsp_ui_locked,0,0) || InterlockedCompareExchange(&capture_profile_busy,0,0))return;
        wchar_t file[MAX_PATH]={0};
        if(command==FSA_CMD_CAPTURE_IMPORT && !capture_profile_pick(file,MAX_PATH))return;
        HRESULT launch_hr=S_OK;
        FSA_CaptureLaunchResult launch_res=capture_profile_launch(command==FSA_CMD_CAPTURE_IMPORT?file:NULL,&launch_hr);
        if(launch_res!=FSA_CAPTURE_LAUNCH_OK)capture_profile_report_launch_failure(launch_res,launch_hr);
        else {update_tray();PostMessageW(window,WM_STATUS,0,0);SetEvent(wake);}
        return;
    }
    if(command==FSA_CMD_RESET_PROFILES){
        if(InterlockedCompareExchange(&nsp_ui_locked,0,0) || InterlockedCompareExchange(&edid_busy,0,0) || InterlockedCompareExchange(&exit_requested,0,0))return;
        InterlockedExchange(&profile_reset_requested,1);
        SetEvent(wake);
        return;
    }
    if(command==209){
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        InterlockedExchange(&nsp_starting,0);update_tray();
        InterlockedExchange(&nsp_next_mode,-1);
        nsp_latch_ui_command_lock();
        if(!nsp_emergency_dispatch())publish(-1,UI(TXT_NSP_EMERGENCY_FAILED));
        nsp_queue_request(3);SetEvent(wake);return;
    }
    if(InterlockedCompareExchange(&nsp_ui_locked,0,0) && ((command==200 && InterlockedCompareExchange(&route_lock_index,0,0)<0) || command==206))return;
    if(command>=100 && command<100+MODE_COUNT && command!=106 && (available_modes&(1<<(command-100)))) {
        request_manual_mode(command-100);return;
    } else if(command==200) {
        AcquireSRWLockExclusive(&state_lock);manual=-1;automatic=!automatic;ReleaseSRWLockExclusive(&state_lock);
    } else if(command==202)open_text(ini);
    else if(command==203){InterlockedExchange(&reload_requested,1);SetEvent(wake);}
    else if(command==204)open_text(logpath);
    else if(command==205)request_exit();
    else if(command==206) {
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        InterlockedExchange(&capture_requested,1);
    } else if(command==207)toggle_startup();
    if((command>=100 && command<100+MODE_COUNT && command!=106) || command==200 || command==206){InterlockedIncrement(&control_generation);SetEvent(wake);}
    if(IsWindow(window))update_tray();
}
static void CALLBACK foreground_event(HWINEVENTHOOK hook,DWORD event,HWND hwnd,LONG object,LONG child,DWORD tid,DWORD time) {
    (void)hook;(void)event;(void)hwnd;(void)object;(void)child;(void)tid;(void)time;
    if(InterlockedCompareExchange(&foreground_needed,0,0)) SetEvent(wake);
}
static LRESULT CALLBACK wndproc(HWND hwnd,UINT msg,WPARAM w,LPARAM l) {
    static UINT recreated;
    if(!recreated) recreated=RegisterWindowMessageW(L"TaskbarCreated");
    if(msg==recreated) { Shell_NotifyIconW(NIM_ADD,&tray); return 0; }
    if(msg==WM_TRAY && (l==WM_RBUTTONUP || l==WM_LBUTTONUP)) {menu();return 0;}
    if(msg==WM_TRAY && l==NIN_BALLOONUSERCLICK && spatial_balloon){
        spatial_balloon=0;web_open(FSA_WEB_ROUTE_CONFIG);return 0;
    }
    if(msg==WM_TRAY && (l==NIN_BALLOONHIDE || l==NIN_BALLOONTIMEOUT))spatial_balloon=0;
    if(msg==WM_SPATIAL_NOTICE){
        /* Cancel a stale alert silently. Only a verified clear reading
           warrants a recovery message, never a missing endpoint report. */
        if(w==NSP_SPATIAL_MISSING && !spatial_balloon)return 0;
        NOTIFYICONDATAW notice=tray;
        notice.uFlags=NIF_INFO;
        notice.dwInfoFlags=w==NSP_SPATIAL_WARNING?NIIF_WARNING:NIIF_INFO;
        const wchar_t *title=w==NSP_SPATIAL_WARNING?UI(TXT_NSP_SPATIAL_WARNING):L"Merula";
        const wchar_t *detail=w==NSP_SPATIAL_WARNING?UI(TXT_NSP_SPATIAL_HINT):
            w==NSP_SPATIAL_CLEAR?UI(TXT_NSP_SPATIAL_CLEAR):L"";
        swprintf(notice.szInfoTitle,64,L"%ls",title);
        swprintf(notice.szInfo,256,L"%ls",detail);
        spatial_balloon=Shell_NotifyIconW(NIM_MODIFY,&notice) && w==NSP_SPATIAL_WARNING;
        return 0;
    }
    if(msg==WM_NOTICE) {
        if(w==8 || w==9){MessageBoxW(hwnd,w==8?UI(TXT_WEB_START_FAILED):UI(TXT_WEB_TIMEOUT),L"Merula",MB_OK|MB_ICONWARNING);return 0;}
        if(w==6){MessageBoxW(hwnd,UI(TXT_CAPTURE_LAYOUT_UPDATED),L"Merula",MB_OK|MB_ICONINFORMATION);return 0;}
        if(w==7){
            FSA_CaptureStatus st;
            AcquireSRWLockShared(&state_lock);st=capture_profile_last_status;ReleaseSRWLockShared(&state_lock);
            wchar_t body[1536];
            format_capture_failure_message(language,&st,body,sizeof(body)/sizeof(body[0]));
            int choice=show_recovery_dialog(hwnd,body,UI(TXT_CAPTURE_LAYOUT_IMPORT),UI(TXT_CAPTURE_LAYOUT_OPEN_LOG),UI(TXT_CLOSE));
            if(choice==1 && !InterlockedCompareExchange(&exit_requested,0,0) &&
               !InterlockedCompareExchange(&nsp_ui_locked,0,0) && !InterlockedCompareExchange(&capture_profile_busy,0,0)) {
                wchar_t file[MAX_PATH]={0};
                if(capture_profile_pick(file,MAX_PATH)) {
                    HRESULT launch_hr=S_OK;
                    FSA_CaptureLaunchResult launch_res=capture_profile_launch(file,&launch_hr);
                    if(launch_res==FSA_CAPTURE_LAUNCH_OK){update_tray();PostMessageW(window,WM_STATUS,0,0);SetEvent(wake);}
                    else capture_profile_report_launch_failure(launch_res,launch_hr);
                }
            } else if(choice==2) {
                wchar_t refresh_log[MAX_PATH];
                if(capture_profile_data_path(L"capture-profile-refresh.log",refresh_log))open_text(refresh_log);
            }
            return 0;
        }
        if(w==10){
            int choice=show_recovery_dialog(hwnd,UI(TXT_PROFILE_INIT_RECOVERY),UI(TXT_RESET_PROFILES),UI(TXT_LOG),UI(TXT_CLOSE));
            if(choice==1 && !InterlockedCompareExchange(&exit_requested,0,0) &&
               !InterlockedCompareExchange(&nsp_ui_locked,0,0) && !InterlockedCompareExchange(&edid_busy,0,0)) {
                InterlockedExchange(&profile_reset_requested,1);
                SetEvent(wake);
            } else if(choice==2) {
                open_text(logpath);
            }
            return 0;
        }
        if(w==11){MessageBoxW(hwnd,UI(TXT_PROFILE_RESET_FAILED),L"Merula",MB_OK|MB_ICONWARNING);return 0;}
        if(w==4 || w==5){MessageBoxW(hwnd,UI(w==4?TXT_EDID_VERIFIED_NOTICE:TXT_EDID_FAILED_NOTICE),L"Merula",MB_OK|(w==4?MB_ICONINFORMATION:MB_ICONWARNING));return 0;}
        if(w==1){if(!quiet_start)web_open(FSA_WEB_ROUTE_CONFIG);return 0;}
        const wchar_t *message=w==2?UI(TXT_CAPTURE_OK):UI(TXT_CAPTURE_FAILED);
        MessageBoxW(hwnd,message,L"Merula",MB_OK|(w==2?MB_ICONINFORMATION:MB_ICONWARNING));return 0;
    }
    if(msg==WM_FAULT_NOTICE) {
        NOTIFYICONDATAW notice=tray;
        notice.uFlags=NIF_INFO;
        notice.dwInfoFlags=NIIF_ERROR;
        spatial_balloon=0;
        fsa_format_balloon_notice(language,(FSA_Text)w,(FSA_Text)l,
                                  notice.szInfoTitle,sizeof(notice.szInfoTitle)/sizeof(notice.szInfoTitle[0]),
                                  notice.szInfo,sizeof(notice.szInfo)/sizeof(notice.szInfo[0]));
        Shell_NotifyIconW(NIM_MODIFY,&notice);
        return 0;
    }
    if(msg==WM_STATUS) { update_tray();FSA_MenuState state;read_menu_state(&state);fsa_popup_update(&state);return 0; }
    if(msg==FSA_WM_MENU_ACTION){pipeline_menu_action((UINT)w);FSA_MenuState state;read_menu_state(&state);fsa_popup_update(&state);return 0;}
    if(msg==WM_NSP_COMMAND && w>=1 && w<=3) {
        if(w==1 && InterlockedCompareExchange(&edid_busy,0,0))return 0;
        if(InterlockedCompareExchange(&exit_requested,0,0) && w!=3)return 0;
        if(w==1 && !nsp_configured()){
            nsp_record_fault_category_ascii("installation_incomplete");
            if(!InterlockedCompareExchange(&nsp_ui_locked,0,0) && !nsp_session_marker_exists() && !nsp_has_pending_control()){
                InterlockedExchange(&nsp_starting,0);
                InterlockedExchange(&nsp_next_mode,-1);
            }
            InterlockedExchange(&nsp_fault_state,1);
            web_nsp_code=NSP_UNKNOWN;
            log_line(L"Merula start failed: scheduler executable missing or unconfigured",HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
            publish(-1,UI(TXT_NSP_FAULT_INSTALL));
            PostMessageW(hwnd,WM_FAULT_NOTICE,(WPARAM)TXT_NSP_FAULT_INSTALL,0);
            update_tray();
            return 0;
        }
        if(w==1 && !nsp_playback_output_ready(ini)){
            log_line(L"Merula start blocked: output device not configured; opening Configuration",S_OK);
            if(!quiet_start)web_open(FSA_WEB_ROUTE_CONFIG_SETUP);
            return 0;
        }
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        InterlockedExchange(&nsp_starting,w==1);update_tray();
        InterlockedExchange(&nsp_next_mode,-1);
        nsp_latch_ui_command_lock();
        if(w==3)nsp_emergency_dispatch();
        nsp_queue_request((LONG)w);SetEvent(wake);return 0;
    }
    if(msg==WM_MODE_COMMAND && w<MODE_COUNT && w!=MODE_NSP){request_manual_mode((int)w);return 0;}
    if(msg==WM_MENU_COMMAND){menu();return 0;}
    if(msg==WM_WEB_COMMAND && (w==FSA_WEB_ROUTE_HOME || w==FSA_WEB_ROUTE_CONFIG || w==FSA_WEB_ROUTE_CONFIG_SETUP)){web_open((FSA_WebRoute)w);return 0;}
    if(msg==WM_WEB_READY){
        if(!InterlockedCompareExchange(&exit_requested,0,0))
            ShellExecuteW(hwnd,L"open",fsa_web_route_url((FSA_WebRoute)w),NULL,NULL,SW_SHOWNORMAL);
        return 0;
    }
    if(msg==WM_SETTINGCHANGE || msg==WM_DPICHANGED) {
        if(load_mode_icons((HINSTANCE)GetWindowLongPtrW(hwnd,GWLP_HINSTANCE))) update_tray();
        return 0;
    }
    if(msg==WM_TIMER && w==TIMER_NSP_SPIN) {update_tray();return 0;}
    if(msg==WM_TIMER && w==1) {KillTimer(hwnd,1);request_exit();return 0;}
    if(msg==WM_TIMER && w==3) {KillTimer(hwnd,3);menu();return 0;}
    if(msg==WM_CLOSE) {request_exit();return 0;}
    if(msg==WM_EXIT_READY) {if(InterlockedCompareExchange(&exit_verified,0,0))DestroyWindow(hwnd);return 0;}
    if(msg==WM_DESTROY) {KillTimer(hwnd,TIMER_NSP_SPIN);spin_timer=0;SetEvent(stop); Shell_NotifyIconW(NIM_DELETE,&tray); PostQuitMessage(0); return 0; }
    return DefWindowProcW(hwnd,msg,w,l);
}
int WINAPI wWinMain(HINSTANCE instance,HINSTANCE previous,LPWSTR cmd,int show) {
    (void)previous;(void)show;
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    while(*cmd==L' ') cmd++;
    size_t command_length=wcslen(cmd);
    while(command_length && cmd[command_length-1]==L' ') cmd[--command_length]=0;
    const wchar_t *mode_commands[]={L"--mode-stereo",L"--mode-5.1",L"--mode-7.1",L"--mode-atmos",L"--mode-dts",L"--mode-sonic",L"",L"--mode-dolby-headphones",L"--mode-dolby-speakers",L"--mode-dts-headphones",L"--mode-dtsx-ultra"};
    for(unsigned mode=0;mode<sizeof(mode_commands)/sizeof(mode_commands[0]);mode++)if(mode_commands[mode][0] && !wcscmp(cmd,mode_commands[mode])){
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        return existing && PostMessageW(existing,WM_MODE_COMMAND,mode,0)?0:1;
    }
    if(!wcscmp(cmd,L"--menu")){
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        if(existing)return PostMessageW(existing,WM_MENU_COMMAND,0,0)?0:1;
    }
    int web_command=!wcscmp(cmd,L"--web-ui")?1:!wcscmp(cmd,L"--config")?2:0;
    if(web_command){
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        if(existing)return PostMessageW(existing,WM_WEB_COMMAND,(WPARAM)(web_command==2?FSA_WEB_ROUTE_CONFIG:FSA_WEB_ROUTE_HOME),0)?0:1;
    }
    if(!wcscmp(cmd,L"--nsp-lock")){
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        return existing && PostMessageW(existing,FSA_WM_MENU_ACTION,311,0)?0:1;
    }
    int nsp_command=!wcscmp(cmd,L"--start-nsp")?1:!wcscmp(cmd,L"--stop-nsp")?2:!wcscmp(cmd,L"--emergency-stop-nsp")?3:0;
    if(nsp_command){
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        if(existing)return PostMessageW(existing,WM_NSP_COMMAND,nsp_command,0)?0:1;
        if(nsp_command!=1)return 0;
        nsp_queue_request(1);nsp_latch_ui_command_lock();
        InterlockedExchange(&nsp_starting,1);
    }
    if(!wcscmp(cmd,L"--stop")) {
        HWND existing=FindWindowW(L"MerulaWindow",L"Merula");
        if(!existing) return 0;
        DWORD pid=0; GetWindowThreadProcessId(existing,&pid);
        HANDLE process=OpenProcess(SYNCHRONIZE,FALSE,pid);
        if(!process) return 1;
        PostMessageW(existing,WM_CLOSE,0,0);
        DWORD wait=WaitForSingleObject(process,15000); CloseHandle(process);
        return wait==WAIT_OBJECT_0?0:1;
    }
    SetCurrentProcessExplicitAppUserModelID(L"creep-crow.Merula");
    GetModuleFileNameW(NULL,root,MAX_PATH);
    wchar_t *slash=wcsrchr(root,L'\\'); if(!slash) return 1; *slash=0;
    slash=wcsrchr(root,L'\\'); if(!slash) return 1; *slash=0;
    swprintf(ini,MAX_PATH,L"%ls\\merula.ini",root); swprintf(logpath,MAX_PATH,L"%ls\\merula.log",root);
    wchar_t language_setting[32];
    GetPrivateProfileStringW(L"Manager",L"Language",L"auto",language_setting,32,ini);
    language=fsa_select_language(language_setting,GetUserDefaultUILanguage());
    wcscpy(status,UI(TXT_READING));
    log_line(L"Startup",S_OK);
    quiet_start=!wcscmp(cmd,L"--smoke") || !wcscmp(cmd,L"--check");
    if(!quiet_start && !nsp_command && GetPrivateProfileIntW(L"NSP",L"StartOnLaunch",0,ini)) {
        nsp_queue_request(1);nsp_latch_ui_command_lock();InterlockedExchange(&nsp_starting,1);
    }
    if(!wcscmp(cmd,L"--check")) {
        HRESULT hr=CoInitializeEx(NULL,COINIT_MULTITHREADED);if(FAILED(hr))return 1;
        int first=0,ok=initialize_profiles(&first);load_rules();CoUninitialize();return ok?0:1;
    }
    HANDLE mutex=CreateMutexW(NULL,FALSE,L"Local\\Merula");
    if(!mutex || GetLastError()==ERROR_ALREADY_EXISTS) { if(mutex) CloseHandle(mutex); return 0; }
    wake=CreateEventW(NULL,FALSE,FALSE,NULL); stop=CreateEventW(NULL,TRUE,FALSE,NULL);
    if(!load_mode_icons(instance)) { log_line(L"Mode icon resources unavailable",E_FAIL); return 1; }
    app_icon=merula_load_icon(instance,IDI_MERULA_APP,GetSystemMetrics(SM_CXICON),GetSystemMetrics(SM_CYICON));
    app_icon_small=merula_load_icon(instance,IDI_MERULA_APP,GetSystemMetrics(SM_CXSMICON),GetSystemMetrics(SM_CYSMICON));
    if(!app_icon || !app_icon_small) { release_icons(); return 1; }
    WNDCLASSW wc={0}; wc.lpfnWndProc=wndproc; wc.hInstance=instance; wc.lpszClassName=L"MerulaWindow";
    wc.hIcon=app_icon;
    if(!wake || !stop || !RegisterClassW(&wc)) return 1;
    window=CreateWindowExW(0,wc.lpszClassName,L"Merula",0,0,0,0,0,NULL,NULL,instance,NULL);
    if(!window) return 1;
    SendMessageW(window,WM_SETICON,ICON_SMALL,(LPARAM)app_icon_small);
    tray.cbSize=sizeof(tray); tray.hWnd=window; tray.uID=1; tray.uFlags=NIF_ICON|NIF_MESSAGE|NIF_TIP;
    tray.uCallbackMessage=WM_TRAY; tray.hIcon=mode_icons[MODE_STEREO]; swprintf(tray.szTip,128,L"Merula (%ls)",UI(TXT_MANUAL));
    if(!Shell_NotifyIconW(NIM_ADD,&tray)) { log_line(L"Tray creation failed",HRESULT_FROM_WIN32(GetLastError())); DestroyWindow(window); return 1; }
    update_tray();
    web_mapping=CreateFileMappingW(INVALID_HANDLE_VALUE,NULL,PAGE_READWRITE,0,sizeof(FSA_WebSnapshot),FSA_WEB_MAPPING);
    if(web_mapping)web_snapshot=MapViewOfFile(web_mapping,FILE_MAP_WRITE,0,0,sizeof(FSA_WebSnapshot));
    if(web_snapshot){ZeroMemory(web_snapshot,sizeof(*web_snapshot));web_snapshot->magic=FSA_WEB_MAGIC;web_snapshot->version=1;web_snapshot->size=sizeof(*web_snapshot);web_snapshot->pid=GetCurrentProcessId();}
    web_start();
    web_command_requested=web_command!=0;
    if(web_command) web_open(web_command==2?FSA_WEB_ROUTE_CONFIG:FSA_WEB_ROUTE_HOME);
    thread=(HANDLE)_beginthreadex(NULL,0,worker,NULL,0,NULL);
    nsp_standby_dispatch();
    if(!thread) { DestroyWindow(window); return 1; }
    if(!wcscmp(cmd,L"--smoke")) SetTimer(window,1,2000,NULL);
    if(!wcscmp(cmd,L"--menu")) SetTimer(window,3,1000,NULL);
    HWINEVENTHOOK hook=SetWinEventHook(EVENT_SYSTEM_FOREGROUND,EVENT_SYSTEM_FOREGROUND,NULL,foreground_event,0,0,WINEVENT_OUTOFCONTEXT|WINEVENT_SKIPOWNPROCESS);
    MSG msg; while(GetMessageW(&msg,NULL,0,0)>0) { TranslateMessage(&msg); DispatchMessageW(&msg); }
    if(hook) UnhookWinEvent(hook); SetEvent(stop); WaitForSingleObject(thread,INFINITE);
    if(web_open_thread){WaitForSingleObject(web_open_thread,INFINITE);CloseHandle(web_open_thread);web_open_thread=NULL;}
    CloseHandle(thread); CloseHandle(wake); CloseHandle(stop);
    if(web_snapshot)UnmapViewOfFile(web_snapshot);
    if(web_mapping)CloseHandle(web_mapping);
    if(web_process)CloseHandle(web_process); /* Host observes this FSA process exit. */
    if(nsp_emergency_process)CloseHandle(nsp_emergency_process);
    films_tv_shutdown();
    CloseHandle(mutex);
    release_icons();
    return !wcscmp(cmd,L"--smoke") && !worker_read_ok ? 1 : 0;
}
