// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "final_spatial_audio.c"
#include <assert.h>
int wmain(int argc,wchar_t **argv) {
    assert(!wcscmp(names[MODE_NSP],L"Merula"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NSP),L"Merula"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_NSP),L"Merula"));
    FSA_MenuState menu_state={0};menu_state.selected=MODE_SONIC;
    assert(fsa_menu_checked(&menu_state,105) && !fsa_menu_checked(&menu_state,106));
    assert(fsa_nsp_toggle_request(&menu_state)==1);
    menu_state.selected=MODE_NSP;
    assert(fsa_menu_checked(&menu_state,105) && fsa_menu_checked(&menu_state,106));
    menu_state.frontend=5;assert(fsa_menu_checked(&menu_state,110) && !fsa_menu_checked(&menu_state,105));
    assert(fsa_nsp_toggle_request(&menu_state)==2);
    menu_state.selected=-1;
    for(UINT command=100;command<=106;command++)assert(!fsa_menu_checked(&menu_state,command));
    menu_state.nsp_locked=1;assert(fsa_nsp_toggle_request(&menu_state)==2);
    menu_state.nsp_locked=0;assert(fsa_nsp_toggle_request(&menu_state)==1);
    puts("PASS independent Sonic endpoint and Merula feature checks, stop/start toggle, unknown state unselected");
    assert(load_mode_icons(GetModuleHandleW(NULL)) && mode_icons[MODE_NSP]);
    release_icons();
    {
        wchar_t directory[MAX_PATH],temporary[MAX_PATH],program[MAX_PATH];
        GetModuleFileNameW(NULL,directory,MAX_PATH);
        wchar_t *slash=wcsrchr(directory,L'\\');assert(slash);*slash=0;
        assert(GetTempFileNameW(directory,L"nsp",0,temporary));
        wcscpy(ini,temporary);
        assert(WritePrivateProfileStringW(L"NSP",L"Python",L"python.exe",ini));
        assert(WritePrivateProfileStringW(L"NSP",L"ControlScript",L"legacy.py",ini));
        assert(nsp_program(program));
        assert(wcsstr(program,L"nsp-product\\merula-scheduler.exe"));
        assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Invalid",ini));
        assert(!nsp_program(program));
        assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Python",ini));
        assert(!nsp_program(program));
        assert(WritePrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",ini));
        assert(!nsp_verified_program(program));
        const wchar_t *bad_programs[]={
            L"\\\\attacker\\share\\merula-scheduler.exe",
            L"C:\\Program Files\\Merula\\..\\evil\\merula-scheduler.exe",
            L"merula-scheduler.exe",
            L".\\merula-scheduler.exe",
            L"C:\\Program Files\\Merula\\merula-scheduler.exe:stream"
        };
        for(size_t i=0;i<sizeof(bad_programs)/sizeof(bad_programs[0]);i++){
            assert(WritePrivateProfileStringW(L"NSP",L"ControlExecutable",bad_programs[i],ini));
            assert(!nsp_program(program));
            assert(!nsp_verified_program(program));
        }
        assert(DeleteFileW(temporary));ini[0]=0;
        puts("PASS native scheduler resolution and rejection of retired Python and untrusted ControlExecutable values");
    }
    assert(sizeof(spatial_profiles)/sizeof(spatial_profiles[0])==3);
    assert(sizeof(encoders)/sizeof(encoders[0])==3);
    AL_Snapshot state={0};SpatialSettings sonic={0};sonic.words[0]=1;
    memcpy(&sonic.words[3],&encoders[2],16);
    assert(classify(&state,&sonic)==MODE_SONIC);
    assert(classify(&state,&sonic)!=MODE_NSP);
    for(int i=0;i<7;i++){
        GUID g;assert(SUCCEEDED(CLSIDFromString(pipeline_guids[i],&g)));memcpy(&sonic.words[3],&g,16);
        assert(classify(&state,&sonic)==pipeline_modes[i]);
        assert(pipeline_format_for_mode(pipeline_modes[i])==i);
        menu_state.selected=pipeline_modes[i];assert(fsa_menu_checked(&menu_state,100+pipeline_modes[i]));
    }
    wake=CreateEventW(NULL,FALSE,FALSE,NULL);
    available_modes=1u<<MODE_NSP;current=MODE_SONIC;
    /* Without a configured playback output, start is blocked without locking. */
    quiet_start=1;
    request_nsp_toggle();assert(nsp_requested==0 && !nsp_ui_locked && !nsp_starting);
    {
        wchar_t directory[MAX_PATH],temp_ini[MAX_PATH],temp_pb[MAX_PATH];
        GetModuleFileNameW(NULL,directory,MAX_PATH);
        wchar_t *slash=wcsrchr(directory,L'\\');assert(slash);*slash=0;
        assert(GetTempFileNameW(directory,L"uip",0,temp_pb));
        assert(GetTempFileNameW(directory,L"uii",0,temp_ini));
        FILE *f=_wfopen(temp_pb,L"wb");assert(f);
        fputs("{\"outputBackend\":\"asio\",\"driver\":\"asio:fixture\"}",f);fclose(f);
        assert(WritePrivateProfileStringW(L"NSP",L"PlaybackConfig",temp_pb,temp_ini));
        wcscpy(ini,temp_ini);
        request_nsp_toggle();assert(nsp_requested==1 && nsp_ui_locked && nsp_starting);
        request_nsp_toggle();assert(nsp_requested==2 && nsp_ui_locked && !nsp_starting && nsp_start_cancelled());
        request_nsp_toggle();assert(nsp_requested==2); /* Stopping never becomes start. */
        nsp_requested=0;current=-1;available_modes=0;nsp_ui_locked=1;
        request_nsp_toggle();assert(nsp_requested==2 && nsp_start_cancelled()); /* Fault/unknown stop needs no frontend capability. */
        nsp_requested=3;request_nsp_toggle();assert(nsp_requested==3); /* Preserve emergency priority. */
        nsp_requested=0;nsp_ui_locked=0;
        assert(!nsp_start_cancelled());exit_requested=1;assert(nsp_start_cancelled());exit_requested=0;
        request_nsp_toggle();assert(nsp_requested==0); /* Unsupported idle frontend cannot start. */
        available_modes=1u<<MODE_STEREO;
        nsp_ui_locked=1;manual=-1;
        request_manual_mode(MODE_STEREO);
        assert(nsp_next_mode==MODE_STEREO && nsp_requested==2 && manual==-1);
        request_manual_mode(MODE_DTS);
        assert(nsp_next_mode==MODE_STEREO && manual==-1);
        nsp_ui_locked=0;nsp_next_mode=-1;nsp_requested=0;
        request_manual_mode(MODE_STEREO);
        assert(manual==MODE_STEREO && nsp_requested==0);
        assert(DeleteFileW(temp_ini));assert(DeleteFileW(temp_pb));ini[0]=0;
    }
    quiet_start=0;
    manual=-1;CloseHandle(wake);wake=NULL;
    if(argc==2){
        assert(wcslen(argv[1])<MAX_PATH);wcscpy(ini,argv[1]);
        assert(nsp_configured());
        assert(nsp_control(L"status")==NSP_STOPPED);
        assert(nsp_control(L"stop")==NSP_STOPPED);
        assert(nsp_control(L"emergency-stop")==NSP_STOPPED);
        puts("PASS native FSA -> selected scheduler -> correlated user-state disk read (idle/stop/emergency)");
    }
    puts("PASS seven spatial identities, active checkmarks, Merula frontend mapping and separate Hook qualification");
    puts("PASS unified Merula start, cancel, fault stop, repeated stop and emergency priority");
    return 0;
}
