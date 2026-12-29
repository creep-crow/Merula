// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#define FSA_CONTROL_TEST
#include "final_spatial_audio.c"
#include <assert.h>
static LONG fake_code=NSP_UNKNOWN,fake_status_code=NSP_UNKNOWN,calls,status_calls;
static int fake_use_status_code;
static wchar_t fake_last_action[32];
static int fake_control(const wchar_t *action) {
    assert(!wcscmp(action,L"shutdown") || !wcscmp(action,L"stop") || !wcscmp(action,L"emergency-stop") || !wcscmp(action,L"status"));
    wcsncpy(fake_last_action,action,31);fake_last_action[31]=0;
    if(!wcscmp(action,L"status")){
        InterlockedIncrement(&status_calls);
        return InterlockedCompareExchange(fake_use_status_code?&fake_status_code:&fake_code,0,0);
    }
    InterlockedIncrement(&calls);
    return InterlockedCompareExchange(&fake_code,0,0);
}
static HRESULT fake_coinit_fail(void *reserved,DWORD coinit) {
    (void)reserved;(void)coinit;
    return RPC_E_CHANGED_MODE;
}
static int fake_init_profiles_fail(int *first) {
    if(first)*first=0;
    return 0;
}
static unsigned __stdcall test_worker(void *context) {(void)context;return exit_only_worker();}
static void pump(void) {
    MSG msg;
    while(PeekMessageW(&msg,NULL,0,0,PM_REMOVE)){
        if(msg.message!=WM_QUIT){TranslateMessage(&msg);DispatchMessageW(&msg);}
    }
}
static void test_worker_init_failure_and_unobserved_session(WNDCLASSW *wc) {
    wchar_t temp_root[MAX_PATH],temp_dir[MAX_PATH],merula_dir[MAX_PATH],runtime_dir[MAX_PATH],session_path[MAX_PATH],missing_exe[MAX_PATH],self_exe[MAX_PATH];
    wchar_t saved_ini[MAX_PATH];
    wcscpy(saved_ini,ini);
    assert(GetModuleFileNameW(NULL,self_exe,MAX_PATH)>0);
    assert(GetTempPathW(MAX_PATH,temp_root)>0);
    swprintf(temp_dir,MAX_PATH,L"%lsmerula-exit-init-%lu",temp_root,GetCurrentProcessId());
    CreateDirectoryW(temp_dir,NULL);
    swprintf(merula_dir,MAX_PATH,L"%ls\\Merula",temp_dir);
    CreateDirectoryW(merula_dir,NULL);
    assert(SetEnvironmentVariableW(L"PROGRAMDATA",temp_dir));
    assert(SetEnvironmentVariableW(L"LOCALAPPDATA",temp_dir));
    assert(nsp_runtime_dir(runtime_dir,MAX_PATH));
    CreateDirectoryW(runtime_dir,NULL);
    swprintf(missing_exe,MAX_PATH,L"%ls\\missing-merula-scheduler.exe",temp_dir);
    swprintf(ini,MAX_PATH,L"%ls\\test.ini",temp_dir);
    assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",ini));
    assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));
    assert(!nsp_configured());

    quiet_start=1;
    /* 0. Idle exit regression: no scheduler, no session.json, no previous worker lock, no in-flight control.
       WM_NSP_COMMAND(2/3) sets a temporary UI lock that must NOT be promoted to a persistent worker lock.
       Calling request_exit() clears the queue and exit_ready() must return 1, 1, 1. */
    for(WPARAM stop_cmd=2;stop_cmd<=3;stop_cmd++){
        int local_locked=0,local_fault=0,local_notified=0;
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;profile_degraded=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        window=CreateWindowExW(0,wc->lpszClassName,L"IdleStopExit",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_ui_command_lock,0,0)==1);
        assert(nsp_handle_unconfigured_request(&local_locked,&local_fault,&local_notified)==1);
        assert(local_locked==0);
        nsp_set_ui_lock_persistent(local_locked);
        request_exit();
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(exit_ready()==1 && exit_ready()==1 && exit_ready()==1);
        DestroyWindow(window);window=NULL;pump();

        /* Immediate request_exit() before worker runs must also allow exit_ready() == 1, 1, 1. */
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        window=CreateWindowExW(0,wc->lpszClassName,L"IdleStopExitImmediate",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        request_exit();
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(exit_ready()==1 && exit_ready()==1 && exit_ready()==1);
        DestroyWindow(window);window=NULL;pump();

        /* Prior UI lock held BEFORE WM_NSP_COMMAND(2/3) must still be promoted and block exit_ready(). */
        local_locked=0;local_fault=0;local_notified=0;
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=1;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        window=CreateWindowExW(0,wc->lpszClassName,L"PriorLockStopExit",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        assert(InterlockedCompareExchange(&nsp_ui_command_lock,0,0)==0);
        assert(nsp_handle_unconfigured_request(&local_locked,&local_fault,&local_notified)==1);
        assert(local_locked==1);
        nsp_set_ui_lock_persistent(local_locked);
        request_exit();
        assert(exit_ready()==0 && exit_ready()==0 && exit_ready()==0);
        DestroyWindow(window);window=NULL;pump();
    }

    /* 1. Without session.json, both CoInitializeEx and initialize_profiles failures cancel an undispatched start (1). */
    for(int branch=0;branch<2;branch++){
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;profile_degraded=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        window=CreateWindowExW(0,wc->lpszClassName,L"InitFailStart",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        nsp_queue_request(1);InterlockedExchange(&nsp_starting,1);nsp_latch_ui_command_lock();
        fsa_test_coinit=(branch==0)?fake_coinit_fail:NULL;
        fsa_test_init_profiles=(branch==1)?fake_init_profiles_fail:NULL;
        SetEvent(stop);
        assert(worker(NULL)==0);
        fsa_test_coinit=NULL;fsa_test_init_profiles=NULL;
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_starting,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
        DestroyWindow(window);window=NULL;pump();
    }

    /* 2. With session.json present and scheduler missing, queue stop (2) / emergency stop (3) through WM_NSP_COMMAND
       and force either CoInitializeEx or initialize_profiles to fail in a live worker thread.
       Verify retention while missing, then restore the scheduler and verify actual dispatch without exiting. */
    swprintf(session_path,MAX_PATH,L"%ls\\session.json",runtime_dir);
    HANDLE sf=CreateFileW(session_path,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
    assert(sf!=INVALID_HANDLE_VALUE);
    DWORD written=0;
    assert(WriteFile(sf,"{\"state\":\"running\"}",19,&written,NULL));
    CloseHandle(sf);
    assert(nsp_session_marker_exists());

    for(int branch=0;branch<2;branch++)for(WPARAM stop_cmd=2;stop_cmd<=3;stop_cmd++){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));
        assert(!nsp_configured());
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;profile_degraded=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        fake_code=NSP_STOPPED;calls=0;fake_last_action[0]=0;
        nsp_clear_fault_category();
        window=CreateWindowExW(0,wc->lpszClassName,L"InitFailStop",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        fsa_test_coinit=(branch==0)?fake_coinit_fail:NULL;
        fsa_test_init_profiles=(branch==1)?fake_init_profiles_fail:NULL;
        HANDLE wthread=(HANDLE)_beginthreadex(NULL,0,worker,NULL,0,NULL);
        assert(wthread!=NULL);
        ULONGLONG deadline=GetTickCount64()+3000;
        while(!InterlockedCompareExchange(&nsp_fault_state,0,0) && GetTickCount64()<deadline){pump();Sleep(5);}
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        wchar_t cat[64]={0};
        nsp_get_fault_category(cat,64);
        assert(!wcscmp(cat,L"installation_incomplete"));
        assert(InterlockedCompareExchange(&calls,0,0)==0);

        /* Restore the scheduler and wake the worker; stop / emergency-stop must dispatch without calling request_exit(). */
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",self_exe,ini));
        assert(nsp_configured());
        SetEvent(wake);
        deadline=GetTickCount64()+3000;
        while((!InterlockedCompareExchange(&calls,0,0) || InterlockedCompareExchange(&nsp_requested,0,0)!=0 || InterlockedCompareExchange(&nsp_ui_locked,0,0)!=0) && GetTickCount64()<deadline){
            pump();Sleep(5);
        }
        assert(InterlockedCompareExchange(&calls,0,0)>=1);
        assert(!wcscmp(fake_last_action,stop_cmd==3?L"emergency-stop":L"stop"));
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
        assert(InterlockedCompareExchange(&exit_requested,0,0)==0);

        SetEvent(stop);
        assert(WaitForSingleObject(wthread,3000)==WAIT_OBJECT_0);
        CloseHandle(wthread);
        fsa_test_coinit=NULL;fsa_test_init_profiles=NULL;
        DestroyWindow(window);window=NULL;pump();
    }

    /* 2b. Delayed Case 1: pending control handle from a timed-out stop is still running while the scheduler
       is unavailable, WM_NSP_COMMAND(2/3) is queued, and the scheduler is restored before the old child exits.
       Verify the queued request is preserved with zero launches while the old handle is alive, then dispatches
       once after the old handle drains. */
    for(int branch=0;branch<2;branch++)for(WPARAM stop_cmd=2;stop_cmd<=3;stop_cmd++){
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));
        assert(!nsp_configured());
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;profile_degraded=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        fake_use_status_code=0;fake_code=NSP_STOPPED;calls=0;status_calls=0;fake_last_action[0]=0;
        nsp_clear_fault_category();
        HANDLE pending_evt=CreateEventW(NULL,TRUE,FALSE,NULL);
        assert(pending_evt!=NULL);
        HANDLE dup_pending=NULL;
        assert(DuplicateHandle(GetCurrentProcess(),pending_evt,GetCurrentProcess(),&dup_pending,SYNCHRONIZE,FALSE,0));
        nsp_pending_control=dup_pending;

        window=CreateWindowExW(0,wc->lpszClassName,L"InitFailPendingHandle",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        fsa_test_coinit=(branch==0)?fake_coinit_fail:NULL;
        fsa_test_init_profiles=(branch==1)?fake_init_profiles_fail:NULL;
        HANDLE wthread=(HANDLE)_beginthreadex(NULL,0,worker,NULL,0,NULL);
        assert(wthread!=NULL);
        ULONGLONG deadline=GetTickCount64()+3000;
        while(!InterlockedCompareExchange(&nsp_fault_state,0,0) && GetTickCount64()<deadline){pump();Sleep(5);}
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        assert(InterlockedCompareExchange(&calls,0,0)==0);

        /* Restore scheduler before the old child exits and advance five ticks: zero launches, request preserved. */
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",self_exe,ini));
        assert(nsp_configured());
        if(stop_cmd==3){
            /* Lower-priority stop must not overwrite pending emergency-stop. */
            SendMessageW(window,WM_NSP_COMMAND,2,0);
        }
        for(int tick=0;tick<5;tick++){
            SetEvent(wake);
            pump();
            Sleep(15);
        }
        assert(InterlockedCompareExchange(&calls,0,0)==0);
        assert(InterlockedCompareExchange(&status_calls,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);

        /* Signal old handle and wake worker: queued stop/emergency-stop must now dispatch once and unlock. */
        assert(SetEvent(pending_evt));
        SetEvent(wake);
        deadline=GetTickCount64()+3000;
        while((!InterlockedCompareExchange(&calls,0,0) || InterlockedCompareExchange(&nsp_requested,0,0)!=0 || InterlockedCompareExchange(&nsp_ui_locked,0,0)!=0) && GetTickCount64()<deadline){
            SetEvent(wake);
            pump();
            Sleep(10);
        }
        assert(InterlockedCompareExchange(&calls,0,0)==1);
        assert(!wcscmp(fake_last_action,stop_cmd==3?L"emergency-stop":L"stop"));
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
        assert(nsp_pending_control==NULL);
        assert(InterlockedCompareExchange(&exit_requested,0,0)==0);

        SetEvent(stop);
        assert(WaitForSingleObject(wthread,3000)==WAIT_OBJECT_0);
        CloseHandle(wthread);
        CloseHandle(pending_evt);
        fsa_test_coinit=NULL;fsa_test_init_profiles=NULL;
        DestroyWindow(window);window=NULL;pump();
    }

    /* 2c. Delayed Case 2: accepted stop/emergency-stop returns NSP_BUSY (11); degraded worker must
       distinguish awaiting completion from undispatched requests, avoid re-launching stop, and poll
       status until verified NSP_STOPPED (10) clears the UI lock. */
    for(int branch=0;branch<2;branch++)for(WPARAM stop_cmd=2;stop_cmd<=3;stop_cmd++){
        HANDLE sf2=CreateFileW(session_path,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
        assert(sf2!=INVALID_HANDLE_VALUE);
        DWORD w2=0;
        assert(WriteFile(sf2,"{\"state\":\"running\"}",19,&w2,NULL));
        CloseHandle(sf2);
        assert(nsp_session_marker_exists());
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));
        assert(!nsp_configured());
        ResetEvent(stop);ResetEvent(wake);
        exit_requested=exit_verified=0;profile_degraded=0;
        nsp_requested=0;nsp_starting=0;nsp_ui_locked=0;nsp_ui_command_lock=0;nsp_next_mode=-1;nsp_fault_state=0;
        fake_use_status_code=1;fake_code=NSP_BUSY;fake_status_code=NSP_BUSY;calls=0;status_calls=0;fake_last_action[0]=0;
        nsp_clear_fault_category();

        window=CreateWindowExW(0,wc->lpszClassName,L"InitFailBusyPoll",0,0,0,0,0,NULL,NULL,wc->hInstance,NULL);
        assert(window);
        SendMessageW(window,WM_NSP_COMMAND,stop_cmd,0);
        fsa_test_coinit=(branch==0)?fake_coinit_fail:NULL;
        fsa_test_init_profiles=(branch==1)?fake_init_profiles_fail:NULL;
        HANDLE wthread=(HANDLE)_beginthreadex(NULL,0,worker,NULL,0,NULL);
        assert(wthread!=NULL);
        ULONGLONG deadline=GetTickCount64()+3000;
        while(!InterlockedCompareExchange(&nsp_fault_state,0,0) && GetTickCount64()<deadline){pump();Sleep(5);}
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==1);
        assert(InterlockedCompareExchange(&calls,0,0)==0);

        /* Restore scheduler: stop/emergency-stop dispatches once and returns NSP_BUSY (11). */
        assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",self_exe,ini));
        assert(nsp_configured());
        SetEvent(wake);
        deadline=GetTickCount64()+3000;
        while((!InterlockedCompareExchange(&calls,0,0) || InterlockedCompareExchange(&nsp_requested,0,0)!=0 || InterlockedCompareExchange(&nsp_fault_state,0,0)!=0) && GetTickCount64()<deadline){
            SetEvent(wake);
            pump();
            Sleep(10);
        }
        assert(InterlockedCompareExchange(&calls,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==0);

        /* While still busy, degraded loop polls status without re-launching stop. */
        deadline=GetTickCount64()+3000;
        while(!InterlockedCompareExchange(&status_calls,0,0) && GetTickCount64()<deadline){
            SetEvent(wake);
            pump();
            Sleep(10);
        }
        assert(InterlockedCompareExchange(&status_calls,0,0)>=1);
        assert(InterlockedCompareExchange(&calls,0,0)==1);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);

        /* Remove session marker and report STOPPED (10) from status: lock must clear without re-launching stop. */
        assert(DeleteFileW(session_path));
        assert(!nsp_session_marker_exists());
        InterlockedExchange(&fake_status_code,NSP_STOPPED);
        SetEvent(wake);
        deadline=GetTickCount64()+3000;
        while(InterlockedCompareExchange(&nsp_ui_locked,0,0)!=0 && GetTickCount64()<deadline){
            SetEvent(wake);
            pump();
            Sleep(10);
        }
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==0);
        assert(InterlockedCompareExchange(&calls,0,0)==1);
        assert(InterlockedCompareExchange(&status_calls,0,0)>=2);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==0);
        assert(InterlockedCompareExchange(&nsp_fault_state,0,0)==0);
        assert(InterlockedCompareExchange(&exit_requested,0,0)==0);

        /* Once verified stopped, further ticks must not keep polling status. */
        LONG settled_status=InterlockedCompareExchange(&status_calls,0,0);
        for(int tick=0;tick<3;tick++){
            SetEvent(wake);
            pump();
            Sleep(15);
        }
        assert(InterlockedCompareExchange(&status_calls,0,0)==settled_status);
        assert(InterlockedCompareExchange(&calls,0,0)==1);

        SetEvent(stop);
        assert(WaitForSingleObject(wthread,3000)==WAIT_OBJECT_0);
        CloseHandle(wthread);
        fsa_test_coinit=NULL;fsa_test_init_profiles=NULL;
        DestroyWindow(window);window=NULL;pump();
    }
    fake_use_status_code=0;
    /* Recreate session.json for test 3 below. */
    sf=CreateFileW(session_path,GENERIC_WRITE,0,NULL,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL,NULL);
    assert(sf!=INVALID_HANDLE_VALUE);
    written=0;
    assert(WriteFile(sf,"{\"state\":\"running\"}",19,&written,NULL));
    CloseHandle(sf);
    assert(nsp_session_marker_exists());
    assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",missing_exe,ini));

    /* 3. Unobserved session.json marker: tray restarted with nsp_locked=0 and scheduler unavailable.
       nsp_handle_unconfigured_request promotes nsp_locked=1 before returning so worker() keeps ui_locked=1
       and request_manual_mode(MODE_STEREO) defers instead of switching immediately. */
    for(WPARAM stop_cmd=2;stop_cmd<=3;stop_cmd++){
        int local_locked=0,local_fault=0,local_notified=0;
        available_modes=(1u<<MODE_STEREO)|(1u<<MODE_NSP);
        nsp_requested=(LONG)stop_cmd;nsp_ui_locked=0;nsp_next_mode=-1;nsp_fault_state=0;
        AcquireSRWLockExclusive(&state_lock);automatic=0;manual=-1;ReleaseSRWLockExclusive(&state_lock);
        assert(nsp_handle_unconfigured_request(&local_locked,&local_fault,&local_notified)==1);
        assert(local_locked==1);
        InterlockedExchange(&nsp_ui_locked,local_locked);
        assert(InterlockedCompareExchange(&nsp_ui_locked,0,0)==1);
        request_manual_mode(MODE_STEREO);
        AcquireSRWLockShared(&state_lock);assert(manual==-1);ReleaseSRWLockShared(&state_lock);
        assert(InterlockedCompareExchange(&nsp_next_mode,0,0)==MODE_STEREO);
        assert(InterlockedCompareExchange(&nsp_requested,0,0)==(LONG)stop_cmd);
    }

    quiet_start=0;
    nsp_requested=0;nsp_ui_locked=0;nsp_starting=0;nsp_next_mode=-1;nsp_fault_state=0;profile_degraded=0;
    ResetEvent(stop);ResetEvent(wake);
    DeleteFileW(session_path);
    DeleteFileW(ini);
    if(wcscmp(runtime_dir,merula_dir))RemoveDirectoryW(runtime_dir);
    RemoveDirectoryW(merula_dir);
    RemoveDirectoryW(temp_dir);
    wcscpy(ini,saved_ini);
}
int wmain(void) {
    HANDLE mutex=CreateMutexW(NULL,FALSE,L"Local\\Merula-Exit-Regression");
    assert(mutex && GetLastError()!=ERROR_ALREADY_EXISTS);
    wchar_t path[MAX_PATH];GetModuleFileNameW(NULL,path,MAX_PATH);
    assert(GetTempFileNameW(L".",L"fsa",0,ini));
    assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",path,ini));
    assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",ini));
    nsp_control=fake_control;language=FSA_EN;
    wake=CreateEventW(NULL,FALSE,FALSE,NULL);stop=CreateEventW(NULL,TRUE,FALSE,NULL);
    retry_start_after_stop(1,NSP_STOPPED,1);assert(nsp_requested==1);nsp_requested=0;
    /* Rejected preflight (OutputConfigurationRequired / 10) with no prior locked session must not requeue. */
    for(int iter=0;iter<3;iter++){
        int was_locked=0;
        nsp_requested=0;
        retry_start_after_stop(1,NSP_STOPPED,was_locked);
        assert(nsp_requested==0);
    }
    retry_start_after_stop(1,NSP_BUSY,1);assert(nsp_requested==0);
    retry_start_after_stop(1,NSP_UNKNOWN,1);assert(nsp_requested==0);
    retry_start_after_stop(2,NSP_STOPPED,1);assert(nsp_requested==0);
    exit_requested=1;retry_start_after_stop(1,NSP_STOPPED,1);assert(nsp_requested==0);exit_requested=0;
    WNDCLASSW wc={0};wc.lpfnWndProc=wndproc;wc.hInstance=GetModuleHandleW(NULL);wc.lpszClassName=L"FSAExitRegressionOnly";
    assert(RegisterClassW(&wc));
    int observations[]={NSP_RUNNING,NSP_STOPPED,NSP_BUSY,NSP_PREFLIGHT,NSP_UNKNOWN};
    unsigned combinations=0;
    for(int locked=0;locked<=1;locked++)for(int target=MODE_STEREO;target<MODE_COUNT;target++){
        if(target==MODE_NSP)continue;
        for(unsigned i=0;i<sizeof(observations)/sizeof(*observations);i++){
            exit_requested=exit_verified=0;nsp_ui_locked=locked;nsp_next_mode=-1;nsp_requested=0;
            automatic=1;manual=-1;available_modes=(1u<<MODE_COUNT)-1;
            window=CreateWindowExW(0,wc.lpszClassName,L"Regression",0,0,0,0,0,NULL,NULL,wc.hInstance,NULL);
            assert(window);
            request_manual_mode(target);
            if(locked)assert(nsp_next_mode==target && manual==-1);
            else assert(manual==target);
            nsp_queue_request(3);nsp_queue_request(2);nsp_queue_request(1);
            assert(nsp_requested==3); /* Stops cannot be overwritten by start. */
            SendMessageW(window,WM_CLOSE,0,0);SendMessageW(window,WM_CLOSE,0,0);
            assert(IsWindow(window) && exit_requested && !exit_verified);
            assert(!automatic && manual==-1 && nsp_next_mode==-1 && nsp_requested==0);
            SendMessageW(window,WM_MODE_COMMAND,target,0);
            SendMessageW(window,WM_NSP_COMMAND,1,0);
            assert(manual==-1 && nsp_next_mode==-1 && nsp_requested==0);
            fake_code=observations[i];
            assert(exit_ready()==(observations[i]==NSP_STOPPED));
            SendMessageW(window,WM_EXIT_READY,0,0);assert(IsWindow(window));
            exit_verified=1;SendMessageW(window,WM_EXIT_READY,0,0);assert(!IsWindow(window));
            pump();ResetEvent(stop);combinations++;
        }
    }
    /* Exercise the real worker/message loop: unknown retains the window;
       verified stop releases the worker and then destroys it. No audio API. */
    exit_requested=exit_verified=0;fake_code=NSP_UNKNOWN;calls=0;
    window=CreateWindowExW(0,wc.lpszClassName,L"Regression",0,0,0,0,0,NULL,NULL,wc.hInstance,NULL);assert(window);
    thread=(HANDLE)_beginthreadex(NULL,0,test_worker,NULL,0,NULL);assert(thread);
    SendMessageW(window,WM_CLOSE,0,0);
    ULONGLONG deadline=GetTickCount64()+3000;
    while(!InterlockedCompareExchange(&calls,0,0) && GetTickCount64()<deadline){pump();Sleep(5);}
    assert(calls && IsWindow(window) && !exit_verified);
    fake_code=NSP_STOPPED;SetEvent(wake);deadline=GetTickCount64()+3000;
    while(IsWindow(window) && GetTickCount64()<deadline){pump();Sleep(5);}
    assert(!IsWindow(window));assert(WaitForSingleObject(thread,1000)==WAIT_OBJECT_0);
    CloseHandle(thread);
    test_worker_init_failure_and_unobserved_session(&wc);
    CloseHandle(wake);CloseHandle(stop);CloseHandle(mutex);
    assert(DeleteFileW(ini));
    printf("PASS %u mode/lock/observation combinations; repeated close, priority, stale requests, live worker exit and mutex release\n",combinations);
    return 0;
}
