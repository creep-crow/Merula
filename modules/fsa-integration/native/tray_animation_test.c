// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#define INITGUID
#include <windows.h>
#include <shellapi.h>
static HICON last_tray_icon;
static NOTIFYICONDATAW last_notice;
static int notice_count;
static BOOL WINAPI record_tray(DWORD message,PNOTIFYICONDATAW data) {
    if(message==NIM_MODIFY && (data->uFlags&NIF_INFO)){last_notice=*data;notice_count++;}
    (void)message;last_tray_icon=data->hIcon;return TRUE;
}
#define Shell_NotifyIconW record_tray
#include "final_spatial_audio.c"
#include <assert.h>
static unsigned long long icon_hash(HICON icon,int size) {
    ICONINFO info={0};assert(GetIconInfo(icon,&info));
    BITMAPINFO bi={0};bi.bmiHeader.biSize=sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth=size;bi.bmiHeader.biHeight=-size;
    bi.bmiHeader.biPlanes=1;bi.bmiHeader.biBitCount=32;
    BYTE *bits=calloc((size_t)size*size,4);assert(bits);
    HDC dc=CreateCompatibleDC(NULL);assert(GetDIBits(dc,info.hbmColor,0,size,bits,&bi,DIB_RGB_COLORS));
    unsigned long long hash=1469598103934665603ULL;int visible=0;
    for(int i=0;i<size*size;i++){
        visible+=bits[i*4+3]!=0;
        for(int c=0;c<3;c++)assert(bits[i*4+c]<=bits[i*4+3]);
        for(int c=0;c<4;c++){hash^=bits[i*4+c];hash*=1099511628211ULL;}
    }
    assert(visible>0);assert(bits[3]==0 && bits[((size-1)*size+size-1)*4+3]==0);
    free(bits);DeleteDC(dc);DeleteObject(info.hbmColor);DeleteObject(info.hbmMask);
    return hash;
}
int wmain(void) {
    HINSTANCE instance=GetModuleHandleW(NULL);
    const int sizes[]={16,20,24,32,40,48,64};
    DWORD before=0,user_before=0;
    for(int pass=0;pass<2;pass++){
    for(unsigned i=0;i<sizeof(sizes)/sizeof(sizes[0]);i++){
        int size=sizes[i];HICON frames[FSA_SPIN_FRAMES]={0};
        HICON source=merula_stock_icon(size,size);assert(source);
        assert(make_spinner(source,size,size,frames));
        unsigned long long first=icon_hash(frames[0],size),rotated=icon_hash(frames[4],size);assert(first!=rotated);
        for(int f=0;f<FSA_SPIN_FRAMES;f++)icon_hash(frames[f],size);
        free_spinner(frames);DestroyIcon(source);
    }
    DWORD after=GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS);
    DWORD user_after=GetGuiResources(GetCurrentProcess(),GR_USEROBJECTS);
    if(pass){assert(after==before);assert(user_after==user_before);}
    before=after;user_before=user_after;
    }
    assert(load_mode_icons(instance));
    WNDCLASSW wc={0};wc.lpfnWndProc=wndproc;wc.hInstance=instance;wc.lpszClassName=L"FSATrayAnimationTest";
    assert(RegisterClassW(&wc));window=CreateWindowW(wc.lpszClassName,L"Test",0,0,0,0,0,NULL,NULL,instance,NULL);assert(window);
    stop=CreateEventW(NULL,TRUE,FALSE,NULL);assert(stop);
    current=-1;nsp_starting=1;update_tray();assert(spin_timer && last_tray_icon==starting_icons[0]);
    spin_started-=FSA_SPIN_INTERVAL_MS*4;wndproc(window,WM_TIMER,TIMER_NSP_SPIN,0);
    assert(IsWindow(window) && last_tray_icon!=starting_icons[0]);
    nsp_starting=0;current=MODE_NSP;update_tray();assert(!spin_timer && last_tray_icon==tray_icon_running);
    language=FSA_EN;
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_WARNING,0);
    assert(spatial_balloon && notice_count==1 && last_notice.dwInfoFlags==NIIF_WARNING);
    assert(wcsstr(last_notice.szInfo,L"Windows spatial sound") && wcsstr(last_notice.szInfo,L"Click this notification") && wcsstr(last_notice.szInfo,L"WASAPI Exclusive") && nsp_fault_state==0);
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_WARNING,NSP_SPATIAL_FMT_ATMOS_HEADPHONES);
    assert(spatial_balloon && notice_count==2 && last_notice.dwInfoFlags==NIIF_WARNING);
    assert(wcsstr(last_notice.szInfo,fsa_text(FSA_EN,TXT_ATMOS_HEADPHONES)) && !wcscmp(last_notice.szInfoTitle,fsa_text(FSA_EN,TXT_NSP_SPATIAL_WARNING)));
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_MISSING,0);
    assert(!spatial_balloon && notice_count==3 && last_notice.szInfo[0]==0);
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_MISSING,0);
    assert(notice_count==3);
    language=FSA_ZH;
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_WARNING,NSP_SPATIAL_FMT_ATMOS_HEADPHONES);
    assert(spatial_balloon && !wcscmp(last_notice.szInfoTitle,fsa_text(FSA_ZH,TXT_NSP_SPATIAL_WARNING)));
    assert(wcsstr(last_notice.szInfo,fsa_text(FSA_ZH,TXT_ATMOS_HEADPHONES))!=NULL);
    wndproc(window,WM_SPATIAL_NOTICE,NSP_SPATIAL_CLEAR,0);
    assert(!spatial_balloon && last_notice.dwInfoFlags==NIIF_INFO);
    assert(!wcscmp(last_notice.szInfo,fsa_text(FSA_ZH,TXT_NSP_SPATIAL_CLEAR)));
    language=FSA_EN;
    nsp_fault_state=1;update_tray();assert(!spin_timer && last_tray_icon==tray_icon_fault);
    nsp_fault_state=0;
    nsp_starting=1;current=-1;update_tray();assert(spin_timer);
    nsp_starting=0;update_tray();assert(spin_timer); /* Unknown remains animated after initialization fails. */
    spin_started-=FSA_SPIN_INTERVAL_MS*4;wndproc(window,WM_TIMER,TIMER_NSP_SPIN,0);
    assert(last_tray_icon==starting_icons[(GetTickCount64()-spin_started)/FSA_SPIN_INTERVAL_MS%FSA_SPIN_FRAMES]);
    current=MODE_COUNT;update_tray();assert(spin_timer); /* Invalid modes are unknown too. */
    for(int mode=0;mode<MODE_COUNT;mode++){
        current=mode;update_tray();assert(!spin_timer && last_tray_icon==(mode==MODE_NSP?tray_icon_running:tray_icon_idle));
    }
    /* Capture layout refresh drives the tray spinner and bilingual busy tooltip. */
    current=MODE_STEREO;nsp_starting=0;language=FSA_EN;
    capture_profile_busy=1;update_tray();
    assert(spin_timer && last_tray_icon==starting_icons[0]);
    assert(wcsstr(tray.szTip,fsa_text(FSA_EN,TXT_CAPTURE_LAYOUT_BUSY))!=NULL);
    language=FSA_ZH;update_tray();
    assert(wcsstr(tray.szTip,fsa_text(FSA_ZH,TXT_CAPTURE_LAYOUT_BUSY))!=NULL);
    capture_profile_busy=0;language=FSA_EN;update_tray();
    assert(!spin_timer && last_tray_icon==tray_icon_idle);
    wchar_t directory[MAX_PATH],temporary[MAX_PATH];GetModuleFileNameW(NULL,directory,MAX_PATH);
    wchar_t *slash=wcsrchr(directory,L'\\');assert(slash);*slash=0;
    assert(GetTempFileNameW(directory,L"rot",0,temporary));wcscpy(ini,temporary);
    assert(WritePrivateProfileStringW(L"NSP",L"FrontendFormat",L"DTSXUltra",ini));
    current=MODE_NSP;nsp_success_requested=1;update_tray();
    BOOL animation=TRUE;SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION,0,&animation,0);
    if(animation){
        assert(success_spinning && spin_timer && success_source==MODE_DTS_SP);
        success_started-=FSA_SUCCESS_INTERVAL_MS*5;update_tray();
        assert(last_tray_icon==success_icons[(GetTickCount64()-success_started)/FSA_SUCCESS_INTERVAL_MS]);
        DWORD gdi=GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS),objects=GetGuiResources(GetCurrentProcess(),GR_USEROBJECTS);
        for(int i=0;i<12;i++)update_tray();
        assert(gdi==GetGuiResources(GetCurrentProcess(),GR_GDIOBJECTS) && objects==GetGuiResources(GetCurrentProcess(),GR_USEROBJECTS));
        success_started-=FSA_SPIN_FRAMES*FSA_SUCCESS_INTERVAL_MS;update_tray();
    }
    assert(!success_spinning && !spin_timer && last_tray_icon==tray_icon_running);
    update_tray();assert(!success_spinning && !spin_timer);
    assert(DeleteFileW(temporary));ini[0]=0;
    DestroyWindow(window);CloseHandle(stop);release_icons();
    puts("PASS rotating stereo frames, alpha/DPI cleanup, one verified success turn with the frontend icon, cached frames and timer completion");
    return 0;
}
