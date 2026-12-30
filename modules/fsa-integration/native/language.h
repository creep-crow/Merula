// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef FSA_LANGUAGE_H
#define FSA_LANGUAGE_H
#include <windows.h>
#include <wchar.h>
#include "nsp_state.h"

typedef enum { FSA_EN, FSA_ZH } FSA_Language;
typedef enum {
    TXT_STEREO, TXT_51, TXT_71, TXT_ATMOS, TXT_DTS, TXT_AUTO, TXT_ADVANCED,
    TXT_EXIT, TXT_CAPTURE, TXT_EDIT, TXT_RELOAD, TXT_LOG, TXT_STARTUP,
    TXT_READING, TXT_CAPTURED, TXT_INIT_FAILED, TXT_COM_FAILED, TXT_UNAVAILABLE,
    TXT_READY, TXT_SWITCHING, TXT_VERIFIED, TXT_SWITCH_FAILED, TXT_UNKNOWN,
    TXT_MANUAL, TXT_STARTUP_FAILED, TXT_NO_SPATIAL, TXT_CAPTURE_OK, TXT_CAPTURE_FAILED,
    TXT_NSP, TXT_NSP_STOP, TXT_NSP_EMERGENCY, TXT_SONIC,
    TXT_CAPTURE_LAYOUT, TXT_CAPTURE_LAYOUT_IMPORT, TXT_CAPTURE_LAYOUT_UPDATED,
    TXT_CAPTURE_LAYOUT_FAILED,
    TXT_WEB_UI, TXT_WEB_CONFIG, TXT_WEB_START_FAILED, TXT_WEB_TIMEOUT, TXT_TRAY_WEB_HINT,
    TXT_ATMOS_HEADPHONES, TXT_ATMOS_SPEAKERS, TXT_ATMOS_HT,
    TXT_DTS_HEADPHONES, TXT_DTS_ULTRA, TXT_DTS_HT,
    TXT_HT_SUPPORT, TXT_NS_EXTREME, TXT_NSP_LOCK, TXT_SUBMENU_ADVANCED,
    TXT_EXIT_STOPPING_NSP, TXT_EXIT_WAITING_EDID, TXT_EXIT_AWAITING_STOP,
    TXT_EDID_WRITING, TXT_NSP_LOCK_SELECT_FIRST, TXT_NSP_FRONTEND_VERIFIED,
    TXT_NSP_STARTING_STOPPING, TXT_NSP_UNKNOWN_FAULT, TXT_NSP_STOPPING_SWITCH,
    TXT_NSP_EMERGENCY_FAILED,
    TXT_NSP_FAULT_HOOK, TXT_NSP_FAULT_AOIP, TXT_NSP_FAULT_DEVICE,
    TXT_NSP_FAULT_CONFIG, TXT_NSP_FAULT_STOP_TIMEOUT, TXT_NSP_FAULT_UNCLEAN_EXIT,
    TXT_NSP_FAULT_RECOVERY_REQ, TXT_NSP_FAULT_LAUNCH, TXT_NSP_FAULT_PROCESS_LOCK,
    TXT_NSP_FAULT_NOTIFY_TITLE, TXT_NSP_FAULT_NOTIFY_HINT, TXT_NSP_FAULT_INSTALL,
    TXT_EDID_VERIFIED_NOTICE, TXT_EDID_FAILED_NOTICE,
    TXT_LOCKED_SONIC, TXT_LOCKED_ATMOS_HEADPHONES, TXT_LOCKED_ATMOS_SPEAKERS, TXT_LOCKED_ATMOS_HT,
    TXT_LOCKED_DTS_HEADPHONES, TXT_LOCKED_DTS_ULTRA, TXT_LOCKED_DTS_HT,
    TXT_FILTER_CAPTURE_PROFILE, TXT_FILTER_PDB_SYMBOLS, TXT_FILTER_ALL_FILES,
    TXT_CAPTURE_LAYOUT_BUSY, TXT_CAPTURE_LAYOUT_OPEN_LOG, TXT_CLOSE,
    TXT_CAPTURE_LAYOUT_ELAPSED, TXT_CAPTURE_LAYOUT_DETAIL,
    TXT_CP_ERR_SCRIPT_MISSING, TXT_CP_ERR_TABLE_MISSING, TXT_CP_ERR_PYTHON_SPAWN,
    TXT_CP_ERR_SELECTOR_TIMEOUT, TXT_CP_ERR_SELECTOR_FAILED, TXT_CP_ERR_PROFILE_MISSING,
    TXT_CP_ERR_PROFILE_INVALID, TXT_CP_ERR_INPUT_MISSING, TXT_CP_ERR_INTERNAL_ERROR,
    TXT_RESET_PROFILES, TXT_PROFILE_INIT_RECOVERY,
    TXT_PROFILE_RESET_OK, TXT_PROFILE_RESET_FAILED,
    TXT_NSP_LSAC_INVALID, TXT_NSP_LSAC_UNAVAILABLE,
    TXT_NSP_SPATIAL_WARNING, TXT_NSP_SPATIAL_HINT, TXT_NSP_SPATIAL_CLEAR,
    TXT_COUNT
} FSA_Text;

/* Select once before starting the worker. All Chinese UI sublanguages qualify;
   keyboard layout, regional formats and the system ANSI code page do not. */
static inline FSA_Language fsa_select_language(const wchar_t *setting, LANGID ui) {
    if(setting && !_wcsicmp(setting,L"en")) return FSA_EN;
    if(setting && !_wcsicmp(setting,L"zh")) return FSA_ZH;
    return PRIMARYLANGID(ui)==LANG_CHINESE?FSA_ZH:FSA_EN;
}
static inline const wchar_t *fsa_text(FSA_Language language,FSA_Text id) {
    static const wchar_t *const strings[TXT_COUNT][2]={
        {L"Stereo",L"\u7acb\u4f53\u58f0"}, {L"5.1 Surround",L"5.1 \u73af\u7ed5\u58f0"},
        {L"7.1 Surround",L"7.1 \u73af\u7ed5\u58f0"}, {L"Dolby Atmos",L"Dolby Atmos"}, {L"DTS:X",L"DTS:X"},
        {L"Auto switch",L"自动切换"}, {L"Advanced",L"高级"}, {L"Exit",L"退出"},
        {L"Capture intent",L"意图捕获"}, {L"Edit rules",L"编辑规则"},
        {L"Reload rules",L"重新加载规则"}, {L"View log",L"查看日志"},
        {L"Start with Windows",L"开机自启"},
        {L"Reading audio status",L"正在读取音频状态"},
        {L"Intent captured and saved",L"意图已捕获并保存"},
        {L"Profile initialization failed; see log",L"配置初始化失败；请查看日志"},
        {L"COM initialization failed",L"COM 初始化失败"},
        {L"Endpoint unavailable",L"音频设备不可用"}, {L"Ready",L"就绪"},
        {L"Switching...",L"正在切换…"}, {L"Verified",L"已验证"},
        {L"Switch failed; see log (30s backoff)",L"切换失败；请查看日志（30 秒后重试）"},
        {L"Custom / unknown",L"自定义 / 未知"}, {L"Manual lock",L"手动锁定"},
        {L"Unable to update startup settings.",L"无法更新开机自启设置。"},
        {L"The current output device reports no available home theater spatial audio mode (Dolby Atmos / DTS:X). This may depend on the device, connection or spatial audio components. Unavailable modes are disabled; supported standard modes remain available.",
         L"当前输出设备未报告可用的家庭影院空间音频模式（Dolby Atmos / DTS:X）。可能与设备、连接方式或空间音频组件有关。不可用的模式已置灰；可继续使用支持的标准模式。"},
        {L"The current Windows audio settings have been captured and saved to the corresponding mode profile.",L"已捕获当前系统音频设置，并更新对应模式的配置。"},
        {L"Capture failed: the current state is not a supported mode, or the profile could not be saved. See the log for details.",L"捕获失败：当前状态无法识别为受支持模式，或配置无法保存。请查看日志。"}
        ,{L"Merula",L"Merula"}
        ,{L"Stop Merula",L"\u505c\u6b62 Merula"}
        ,{L"Emergency stop Merula",L"\u6025\u505c Merula"}
        ,{L"Windows Sonic",L"Windows Sonic"}
        ,{L"Capture layout",L"\u6355\u83b7\u5e03\u5c40"}
        ,{L"Import layout...",L"\u5bfc\u5165\u5e03\u5c40\u2026"}
        ,{L"The capture layout for this Windows build is ready.",L"\u5f53\u524d Windows \u7248\u672c\u7684\u6355\u83b7\u5e03\u5c40\u5df2\u5c31\u7eea\u3002"}
        ,{L"Capture layout update failed. See the log for details.",L"\u6355\u83b7\u5e03\u5c40\u66f4\u65b0\u5931\u8d25\u3002\u8be6\u60c5\u89c1\u65e5\u5fd7\u3002"}
        ,{L"Open Web UI",L"\u6253\u5f00\u7f51\u9875\u754c\u9762"}
        ,{L"Configuration",L"\u914d\u7f6e"}
        ,{L"Unable to start the local Web UI host. Audio mode switching remains available. See the Merula log for details.",L"\u65e0\u6cd5\u542f\u52a8\u672c\u5730\u7f51\u9875\u754c\u9762\u5bbf\u4e3b\u3002\u97f3\u9891\u6a21\u5f0f\u5207\u6362\u4ecd\u53ef\u6b63\u5e38\u4f7f\u7528\uff0c\u8bf7\u67e5\u770b Merula \u65e5\u5fd7\u4e86\u89e3\u8be6\u60c5\u3002"}
        ,{L"The local Web UI host did not respond on 127.0.0.1:8867 in time. Audio mode switching remains available. See the Merula log for details.",L"\u672c\u5730\u7f51\u9875\u754c\u9762\u5bbf\u4e3b\u672a\u5728\u89c4\u5b9a\u65f6\u95f4\u5185\u54cd\u5e94 127.0.0.1:8867\u3002\u97f3\u9891\u6a21\u5f0f\u5207\u6362\u4ecd\u53ef\u6b63\u5e38\u4f7f\u7528\uff0c\u8bf7\u67e5\u770b Merula \u65e5\u5fd7\u4e86\u89e3\u8be6\u60c5\u3002"}
        ,{L"Web UI: 127.0.0.1:8867",L"\u7f51\u9875\u754c\u9762: 127.0.0.1:8867"}
        ,{L"Dolby Atmos (Headphones)",L"Dolby Atmos\uff08\u8033\u673a\uff09"}
        ,{L"Dolby Atmos (Speakers)",L"Dolby Atmos\uff08\u626c\u58f0\u5668\uff09"}
        ,{L"Dolby Atmos (Home Theater)",L"Dolby Atmos\uff08\u5bb6\u5ead\u5f71\u9662\uff09"}
        ,{L"DTS Headphone:X",L"DTS Headphone:X"}
        ,{L"DTS:X Ultra",L"DTS:X Ultra"}
        ,{L"DTS:X (Home Theater)",L"DTS:X\uff08\u5bb6\u5ead\u5f71\u9662\uff09"}
        ,{L"Home Theater Support",L"\u5bb6\u5ead\u5f71\u9662\u652f\u6301"}
        ,{L"Extended Modes",L"\u6269\u5c55\u6a21\u5f0f"}
        ,{L"Merula Lock",L"Merula \u9501\u5b9a"}
        ,{L"Merula Advanced",L"Merula \u9ad8\u7ea7"}
        ,{L"Stopping Merula and verifying exit...",L"\u6b63\u5728\u505c\u6b62 Merula \u5e76\u9a8c\u8bc1\u9000\u51fa\u2026"}
        ,{L"Waiting for EDID operation before exit",L"\u7b49\u5f85 EDID \u64cd\u4f5c\u5b8c\u6210\u540e\u9000\u51fa"}
        ,{L"Exit awaiting stop verification; emergency stop remains available",L"\u9000\u51fa\u7b49\u5f85\u505c\u6b62\u9a8c\u8bc1\uff1b\u53ef\u91cd\u8bd5\u6025\u505c\uff0c\u6258\u76d8\u4ecd\u53ef\u64cd\u4f5c"}
        ,{L"Writing EDID and reloading the display driver",L"\u6b63\u5728\u5199\u5165 EDID \u5e76\u91cd\u8f7d\u663e\u793a\u9a71\u52a8"}
        ,{L"Merula Lock: select an active spatial format first",L"Merula \u9501\u5b9a\uff1a\u8bf7\u5148\u9009\u62e9\u6d3b\u52a8\u7684\u7a7a\u95f4\u97f3\u9891\u683c\u5f0f"}
        ,{L"Merula frontend: verified",L"Merula \u524d\u7aef\uff1a\u5df2\u9a8c\u8bc1"}
        ,{L"Merula: starting / stopping",L"Merula\uff1a\u6b63\u5728\u542f\u52a8 / \u505c\u6b62"}
        ,{L"Merula: unknown / fault locked",L"Merula\uff1a\u672a\u77e5 / \u6545\u969c\u9501\u5b9a"}
        ,{L"Merula: stopping before audio mode switch",L"Merula\uff1a\u5207\u6362\u97f3\u9891\u6a21\u5f0f\u524d\u6b63\u5728\u505c\u6b62"}
        ,{L"Sonic Merula: emergency dispatch failed",L"Sonic Merula\uff1a\u6025\u505c\u6d3e\u53d1\u5931\u8d25"}
        ,{L"Merula fault: Audio hook activation",L"Merula \u6545\u969c\uff1a\u97f3\u9891\u6302\u94a9\u542f\u52a8\u5931\u8d25"}
        ,{L"Merula fault: AoIP output stream",L"Merula \u6545\u969c\uff1aAoIP \u8f93\u51fa\u6d41\u6545\u969c"}
        ,{L"Merula fault: Audio device unavailable",L"Merula \u6545\u969c\uff1a\u97f3\u9891\u8bbe\u5907\u4e0d\u53ef\u7528"}
        ,{L"Merula fault: Invalid configuration",L"Merula \u6545\u969c\uff1a\u4f1a\u8bdd\u914d\u7f6e\u65e0\u6548"}
        ,{L"Merula fault: Stop timed out",L"Merula \u6545\u969c\uff1a\u505c\u6b62\u8d85\u65f6"}
        ,{L"Merula fault: Unexpected session exit",L"Merula \u6545\u969c\uff1a\u4f1a\u8bdd\u5f02\u5e38\u9000\u51fa"}
        ,{L"Merula fault: Recovery required",L"Merula \u6545\u969c\uff1a\u9700\u8981\u6062\u590d\u4f1a\u8bdd"}
        ,{L"Merula fault: Session launch failed",L"Merula \u6545\u969c\uff1a\u4f1a\u8bdd\u542f\u52a8\u5931\u8d25"}
        ,{L"Merula fault: Session lock held",L"Merula \u6545\u969c\uff1a\u4f1a\u8bdd\u9501\u88ab\u5360\u7528"}
        ,{L"Merula session faulted",L"Merula \u4f1a\u8bdd\u6545\u969c"}
        ,{L"Open Configuration for recovery instructions and logs.",L"请打开配置页查看恢复说明和日志。"}
        ,{L"Required Merula files unavailable. Repair the installation and check permissions.",L"无法读取 Merula 必需文件。请修复安装并检查文件权限。"}
        ,{L"HT capability verified. The menu has been refreshed.",L"HT \u80fd\u529b\u56de\u9a8c\u901a\u8fc7\uff0c\u83dc\u5355\u5df2\u5237\u65b0\u3002"}
        ,{L"EDID initialization did not verify. See result.json at the path in the Merula log; any applied transaction is retained.",L"EDID \u521d\u59cb\u5316\u672a\u901a\u8fc7\u3002\u8bf7\u67e5\u770b Merula \u65e5\u5fd7\u6307\u5411\u7684 result.json\uff1b\u82e5\u5df2\u5199\u5165\uff0c\u4e8b\u52a1\u4e0e\u6062\u590d\u8bb0\u5f55\u4f1a\u4fdd\u7559\u3002"}
        ,{L"Windows Sonic (Merula)",L"Windows Sonic\uff08Merula\uff09"}
        ,{L"Dolby Atmos Headphones (Merula)",L"Dolby Atmos \u8033\u673a\uff08Merula\uff09"}
        ,{L"Dolby Atmos Speakers (Merula)",L"Dolby Atmos \u626c\u58f0\u5668\uff08Merula\uff09"}
        ,{L"Dolby Atmos Home Theater (Merula)",L"Dolby Atmos \u5bb6\u5ead\u5f71\u9662\uff08Merula\uff09"}
        ,{L"DTS Headphone:X (Merula)",L"DTS Headphone:X\uff08Merula\uff09"}
        ,{L"DTS:X Ultra (Merula)",L"DTS:X Ultra\uff08Merula\uff09"}
        ,{L"DTS:X Home Theater (Merula)",L"DTS:X \u5bb6\u5ead\u5f71\u9662\uff08Merula\uff09"}
        ,{L"Capture profile (*.json)",L"\u6355\u83b7\u5e03\u5c40\u914d\u7f6e (*.json)"}
        ,{L"PDB symbols (*.pdb)",L"PDB \u7b26\u53f7\u6587\u4ef6 (*.pdb)"}
        ,{L"All files (*.*)",L"\u6240\u6709\u6587\u4ef6 (*.*)"}
        ,{L"Updating capture layout...",L"正在更新捕获布局…"}
        ,{L"Open log",L"打开日志"}
        ,{L"Close",L"关闭"}
        ,{L"Elapsed",L"耗时"}
        ,{L"Details",L"详情"}
        ,{L"The capture layout selector script (resolve.py) is missing from the installation.",L"安装目录中缺少捕获布局选择脚本（resolve.py）。"}
        ,{L"The shipped capture layout table (capture-profiles.json) could not be found.",L"找不到随附的捕获布局表（capture-profiles.json）。"}
        ,{L"Failed to launch Python to run the capture layout selector. Check Python settings in merula.ini.",L"无法启动 Python 运行捕获布局选择工具。请检查 merula.ini 中的 Python 配置。"}
        ,{L"The capture layout selector timed out after 40 seconds while resolving symbols.",L"捕获布局选择工具解析符号超过 40 秒超时。"}
        ,{L"The capture layout selector exited with an error. Check the refresh log or import a layout offline.",L"捕获布局选择工具执行失败。请查看刷新日志或离线导入布局。"}
        ,{L"The selector completed without writing capture-profile.json.",L"选择工具已结束，但未生成 capture-profile.json。"}
        ,{L"The generated capture-profile.json failed validation.",L"生成的 capture-profile.json 未通过校验。"}
        ,{L"The selected layout or PDB file could not be found.",L"找不到所选的布局文件或 PDB 符号文件。"}
        ,{L"An internal error occurred while preparing the capture layout refresh.",L"准备捕获布局刷新时发生内部错误。"}
        ,{L"Reset Audio Profiles",L"重置音频配置"}
        ,{L"Audio profile initialization failed. Any invalid profile file was backed up as .corrupt.bak. Select Reset Audio Profiles to rebuild default 24-bit 48-kHz profiles and resume mode switching.",L"音频配置初始化失败。无效配置文件已备份为 .corrupt.bak。点击“重置音频配置”可重建默认 24 位 48 kHz 配置并恢复模式切换。"}
        ,{L"Audio profiles reset to 24-bit 48-kHz defaults",L"音频配置已重置为 24 位 48 kHz 默认值"}
        ,{L"Failed to reset audio profiles. See the log for details.",L"重置音频配置失败。详情请查看日志。"}
        ,{L"LSAC requires a 48 kHz 12-to-2 .nbf matrix. Choose a valid file or use binaural rendering.",L"LSAC 需要 48 kHz 的 12→2 .nbf 矩阵。请选择有效文件或切换到双耳渲染。"}
        ,{L"Cannot read the LSAC filter. Check the local .nbf path and read permissions.",L"无法读取 LSAC 滤波器。请检查本地 .nbf 文件的路径和读取权限。"}
        ,{L"Spatial sound may be applied twice",L"空间音效可能被重复应用"}
        ,{L"%ls is active on the shared output. Click this notification to open Configuration, select WASAPI Exclusive, then save and restart the session.",L"共享输出设备已开启 %ls。点击此通知打开配置，选择 WASAPI 独占，保存后重启会话。"}
        ,{L"The risk of double spatial processing has cleared.",L"重复空间化风险已解除。"}
    };
    if((unsigned)id>=TXT_COUNT) return L"";
    return strings[id][language==FSA_ZH?FSA_ZH:FSA_EN];
}
static inline void fsa_wappend(wchar_t *out,size_t *pos,size_t limit,const wchar_t *src) {
    if(!src) return;
    while(*src && *pos<limit) out[(*pos)++]=*src++;
}
static inline const wchar_t *fsa_spatial_format_label(FSA_Language language,NSP_SpatialFormat format) {
    switch(format) {
        case NSP_SPATIAL_FMT_WINDOWS_SONIC: return fsa_text(language,TXT_SONIC);
        case NSP_SPATIAL_FMT_ATMOS_HEADPHONES: return fsa_text(language,TXT_ATMOS_HEADPHONES);
        case NSP_SPATIAL_FMT_ATMOS_SPEAKERS: return fsa_text(language,TXT_ATMOS_SPEAKERS);
        case NSP_SPATIAL_FMT_ATMOS_HT: return fsa_text(language,TXT_ATMOS_HT);
        case NSP_SPATIAL_FMT_DTS_HEADPHONES: return fsa_text(language,TXT_DTS_HEADPHONES);
        case NSP_SPATIAL_FMT_DTS_ULTRA: return fsa_text(language,TXT_DTS_ULTRA);
        case NSP_SPATIAL_FMT_DTS_HT: return fsa_text(language,TXT_DTS_HT);
        default: return NULL;
    }
}
static inline void fsa_format_spatial_hint(FSA_Language language,NSP_SpatialFormat format,
                                           wchar_t *out,size_t capacity) {
    if(!out || capacity==0) return;
    size_t limit=capacity-1;
    size_t pos=0;
    const wchar_t *label=fsa_spatial_format_label(language,format);
    if(!label || !*label) label=language==FSA_ZH?L"Windows \u7a7a\u95f4\u97f3\u6548":L"Windows spatial sound";
    const wchar_t *tmpl=fsa_text(language,TXT_NSP_SPATIAL_HINT);
    const wchar_t *slot=wcsstr(tmpl,L"%ls");
    if(slot) {
        for(const wchar_t *p=tmpl;p<slot && pos<limit;p++) out[pos++]=*p;
        fsa_wappend(out,&pos,limit,label);
        fsa_wappend(out,&pos,limit,slot+3);
    } else {
        fsa_wappend(out,&pos,limit,tmpl);
    }
    out[pos]=0;
}
static inline size_t fsa_format_capture_filter(FSA_Language language,wchar_t *out,size_t capacity) {
    if(!out || capacity<2) return 0;
    const wchar_t *parts[6]={
        fsa_text(language,TXT_FILTER_CAPTURE_PROFILE), L"*.json",
        fsa_text(language,TXT_FILTER_PDB_SYMBOLS), L"*.pdb",
        fsa_text(language,TXT_FILTER_ALL_FILES), L"*.*"
    };
    size_t pos=0;
    for(unsigned i=0;i<6;i++) {
        size_t len=wcslen(parts[i]);
        if(pos+len+2>capacity) { out[0]=0; out[1]=0; return 0; }
        wmemcpy(out+pos,parts[i],len);
        pos+=len;
        out[pos++]=0;
    }
    out[pos++]=0;
    return pos;
}
/* Prioritize mode and status inside Windows NOTIFYICONDATAW.szTip (127 wchars + NUL). */
static inline void fsa_format_tray_tooltip(wchar_t *out,size_t capacity,const wchar_t *mode_label,
                                           const wchar_t *switch_mode,const wchar_t *status_text,
                                           const wchar_t *web_hint) {
    if(!out || capacity==0) return;
    size_t limit=capacity-1;
    if(limit==0) { out[0]=0; return; }
    if(!mode_label) mode_label=L"";
    if(!switch_mode) switch_mode=L"";
    if(!status_text) status_text=L"";
    if(!web_hint) web_hint=L"";
    const wchar_t *prefix=L"Merula: ";
    const wchar_t *sep=L" - ";
    size_t plen=wcslen(prefix), mlen=wcslen(mode_label), swlen=wcslen(switch_mode), stlen=wcslen(status_text), wlen=wcslen(web_hint);
    size_t line1=plen+mlen;
    size_t line2=swlen+3+stlen;
    size_t pos=0;
    if(line1+1+line2+(wlen?1+wlen:0)<=limit) {
        fsa_wappend(out,&pos,limit,prefix);
        fsa_wappend(out,&pos,limit,mode_label);
        fsa_wappend(out,&pos,limit,L"\n");
        fsa_wappend(out,&pos,limit,switch_mode);
        fsa_wappend(out,&pos,limit,sep);
        fsa_wappend(out,&pos,limit,status_text);
        if(wlen) { fsa_wappend(out,&pos,limit,L"\n"); fsa_wappend(out,&pos,limit,web_hint); }
        out[pos]=0;
        return;
    }
    if(line1+1+line2<=limit) {
        fsa_wappend(out,&pos,limit,prefix);
        fsa_wappend(out,&pos,limit,mode_label);
        fsa_wappend(out,&pos,limit,L"\n");
        fsa_wappend(out,&pos,limit,switch_mode);
        fsa_wappend(out,&pos,limit,sep);
        fsa_wappend(out,&pos,limit,status_text);
        out[pos]=0;
        return;
    }
    size_t text_limit=limit>=3?limit-3:0;
    size_t line2_start=0;
    if(line1+1<text_limit) {
        fsa_wappend(out,&pos,text_limit,prefix);
        fsa_wappend(out,&pos,text_limit,mode_label);
        fsa_wappend(out,&pos,text_limit,L"\n");
        line2_start=pos;
        fsa_wappend(out,&pos,text_limit,switch_mode);
        fsa_wappend(out,&pos,text_limit,sep);
        fsa_wappend(out,&pos,text_limit,status_text);
    } else {
        fsa_wappend(out,&pos,text_limit,prefix);
        fsa_wappend(out,&pos,text_limit,mode_label);
    }
    size_t cut=pos;
    size_t min_break=line2_start+(cut-line2_start)/2;
    size_t space_cut=0;
    for(size_t i=cut;i>min_break;i--) {
        if(out[i-1]==L' ') { space_cut=i-1; break; }
    }
    if(space_cut>line2_start) cut=space_cut;
    while(cut>line2_start && (out[cut-1]==L' ' || out[cut-1]==L'-' || out[cut-1]==L',' || out[cut-1]==L';')) cut--;
    pos=cut;
    if(limit>=3) fsa_wappend(out,&pos,limit,L"...");
    out[pos]=0;
}
#endif
