// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "language.h"
#undef NDEBUG
#include <assert.h>
#include <stdio.h>
int main(void) {
    LANGID chinese[]={0x0804,0x0404,0x0c04,0x1004,0x1404};
    LANGID other[]={0x0409,0x0809,0x0411,0x0407,0x040c,0};
    for(unsigned i=0;i<sizeof(chinese)/sizeof(*chinese);i++) {
        assert(fsa_select_language(L"auto",chinese[i])==FSA_ZH);
        assert(fsa_select_language(L"EN",chinese[i])==FSA_EN);
    }
    for(unsigned i=0;i<sizeof(other)/sizeof(*other);i++) {
        assert(fsa_select_language(L"auto",other[i])==FSA_EN);
        assert(fsa_select_language(L"ZH",other[i])==FSA_ZH);
    }
    assert(fsa_select_language(NULL,0x0804)==FSA_ZH);
    assert(fsa_select_language(L"invalid",0x0409)==FSA_EN);
    assert(fsa_select_language(L"",0x0404)==FSA_ZH);
    assert(!wcscmp(fsa_text(FSA_EN,TXT_MANUAL),L"Manual lock"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_ADVANCED),L"高级"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_WEB_UI),L"Open Web UI"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_WEB_CONFIG),L"Configuration"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_STEREO),L"Stereo"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_STEREO),L"\u7acb\u4f53\u58f0"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_51),L"5.1 Surround"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_51),L"5.1 \u73af\u7ed5\u58f0"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_71),L"7.1 Surround"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_71),L"7.1 \u73af\u7ed5\u58f0"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_ATMOS_HT),L"Dolby Atmos (Home Theater)"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_ATMOS_HT),L"Dolby Atmos\uff08\u5bb6\u5ead\u5f71\u9662\uff09"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_HT_SUPPORT),L"Home Theater Support"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_HT_SUPPORT),L"\u5bb6\u5ead\u5f71\u9662\u652f\u6301"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NS_EXTREME),L"Extended Modes"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_NS_EXTREME),L"\u6269\u5c55\u6a21\u5f0f"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NSP_LOCK),L"Merula Lock"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_NSP_LOCK),L"Merula \u9501\u5b9a"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NSP_FRONTEND_VERIFIED),L"Merula frontend: verified"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_NSP_FRONTEND_VERIFIED),L"Merula \u524d\u7aef\uff1a\u5df2\u9a8c\u8bc1"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NSP_FAULT_HOOK),L"Merula fault: Audio hook activation"));
    assert(!wcscmp(fsa_text(FSA_ZH,TXT_NSP_FAULT_HOOK),L"Merula \u6545\u969c\uff1a\u97f3\u9891\u6302\u94a9\u542f\u52a8\u5931\u8d25"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_NSP_FAULT_NOTIFY_TITLE),L"Merula session faulted"));
    wchar_t filter_en[256]={0}, filter_zh[256]={0};
    assert(fsa_format_capture_filter(FSA_EN,filter_en,256)>0);
    assert(fsa_format_capture_filter(FSA_ZH,filter_zh,256)>0);
    assert(!wcscmp(filter_en,L"Capture profile (*.json)"));
    assert(!wcscmp(filter_zh,L"\u6355\u83b7\u5e03\u5c40\u914d\u7f6e (*.json)"));
    wchar_t tip[128]={0};
    fsa_format_tray_tooltip(tip,128,fsa_text(FSA_EN,TXT_LOCKED_ATMOS_HT),fsa_text(FSA_EN,TXT_MANUAL),fsa_text(FSA_EN,TXT_READY),fsa_text(FSA_EN,TXT_TRAY_WEB_HINT));
    assert(wcslen(tip)<=127 && wcsstr(tip,fsa_text(FSA_EN,TXT_TRAY_WEB_HINT))!=NULL);
    fsa_format_tray_tooltip(tip,128,fsa_text(FSA_EN,TXT_LOCKED_ATMOS_HT),fsa_text(FSA_EN,TXT_MANUAL),fsa_text(FSA_EN,TXT_EXIT_AWAITING_STOP),fsa_text(FSA_EN,TXT_TRAY_WEB_HINT));
    assert(wcslen(tip)<=127 && wcsstr(tip,fsa_text(FSA_EN,TXT_EXIT_AWAITING_STOP))!=NULL);
    fsa_format_tray_tooltip(tip,128,fsa_text(FSA_EN,TXT_LOCKED_ATMOS_HT),fsa_text(FSA_EN,TXT_MANUAL),
        L"This is a deliberately long status message with multiple distinct words to verify clean word boundary truncation without mid-word clipping",
        fsa_text(FSA_EN,TXT_TRAY_WEB_HINT));
    assert(wcslen(tip)<=127 && wcslen(tip)>=3 && !wcscmp(tip+wcslen(tip)-3,L"..."));
    fsa_format_tray_tooltip(tip,128,fsa_text(FSA_ZH,TXT_LOCKED_ATMOS_HT),fsa_text(FSA_ZH,TXT_MANUAL),fsa_text(FSA_ZH,TXT_EXIT_AWAITING_STOP),fsa_text(FSA_ZH,TXT_TRAY_WEB_HINT));
    assert(wcslen(tip)<=127 && wcsstr(tip,fsa_text(FSA_ZH,TXT_LOCKED_ATMOS_HT))!=NULL);
    assert(!wcscmp(fsa_text(FSA_EN,TXT_CAPTURE_LAYOUT_BUSY),L"Updating capture layout..."));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_CAPTURE_LAYOUT_OPEN_LOG),L"Open log"));
    assert(!wcscmp(fsa_text(FSA_EN,TXT_RESET_PROFILES),L"Reset Audio Profiles"));
    assert(*fsa_text(FSA_ZH,TXT_RESET_PROFILES));
    assert(*fsa_text(FSA_EN,TXT_CP_ERR_SELECTOR_TIMEOUT) && *fsa_text(FSA_ZH,TXT_CP_ERR_SELECTOR_TIMEOUT));
    for(int i=0;i<TXT_COUNT;i++) {
        assert(*fsa_text(FSA_ZH,(FSA_Text)i));
        const wchar_t *en=fsa_text(FSA_EN,(FSA_Text)i);
        assert(*en);
        for(;*en;en++)assert(*en<128);
    }
    const struct { NSP_SpatialFormat format; FSA_Text label_id; } spatial_formats[]={
        {NSP_SPATIAL_FMT_WINDOWS_SONIC,TXT_SONIC},
        {NSP_SPATIAL_FMT_ATMOS_HEADPHONES,TXT_ATMOS_HEADPHONES},
        {NSP_SPATIAL_FMT_ATMOS_SPEAKERS,TXT_ATMOS_SPEAKERS},
        {NSP_SPATIAL_FMT_ATMOS_HT,TXT_ATMOS_HT},
        {NSP_SPATIAL_FMT_DTS_HEADPHONES,TXT_DTS_HEADPHONES},
        {NSP_SPATIAL_FMT_DTS_ULTRA,TXT_DTS_ULTRA},
        {NSP_SPATIAL_FMT_DTS_HT,TXT_DTS_HT},
    };
    wchar_t hint[256]={0};
    for(unsigned i=0;i<sizeof(spatial_formats)/sizeof(*spatial_formats);i++) {
        const wchar_t *en_label=fsa_spatial_format_label(FSA_EN,spatial_formats[i].format);
        const wchar_t *zh_label=fsa_spatial_format_label(FSA_ZH,spatial_formats[i].format);
        assert(en_label && !wcscmp(en_label,fsa_text(FSA_EN,spatial_formats[i].label_id)));
        assert(zh_label && !wcscmp(zh_label,fsa_text(FSA_ZH,spatial_formats[i].label_id)));
        fsa_format_spatial_hint(FSA_EN,spatial_formats[i].format,hint,256);
        assert(wcslen(hint)<=255 && wcsstr(hint,en_label)!=NULL);
        assert(wcsstr(hint,L"Click this notification to open Configuration")!=NULL);
        assert(wcsstr(hint,L"WASAPI Exclusive")!=NULL);
        assert(wcsstr(hint,L"save")!=NULL && wcsstr(hint,L"restart")!=NULL);
        for(const wchar_t *p=hint;*p;p++) assert(*p<128);
        fsa_format_spatial_hint(FSA_ZH,spatial_formats[i].format,hint,256);
        assert(wcslen(hint)<=255 && wcsstr(hint,zh_label)!=NULL);
        assert(wcsstr(hint,L"\u70b9\u51fb\u6b64\u901a\u77e5\u6253\u5f00\u914d\u7f6e")!=NULL);
        assert(wcsstr(hint,L"WASAPI \u72ec\u5360")!=NULL);
    }
    assert(fsa_spatial_format_label(FSA_EN,NSP_SPATIAL_FMT_NONE)==NULL);
    assert(fsa_spatial_format_label(FSA_ZH,(NSP_SpatialFormat)99)==NULL);
    fsa_format_spatial_hint(FSA_EN,NSP_SPATIAL_FMT_NONE,hint,256);
    assert(wcslen(hint)<=255 && wcsstr(hint,L"Windows spatial sound")!=NULL);
    assert(wcsstr(hint,L"Click this notification to open Configuration")!=NULL);
    for(const wchar_t *p=hint;*p;p++) assert(*p<128);
    fsa_format_spatial_hint(FSA_ZH,(NSP_SpatialFormat)99,hint,256);
    assert(wcslen(hint)<=255 && wcsstr(hint,L"Windows \u7a7a\u95f4\u97f3\u6548")!=NULL);
    wchar_t small_hint[16]={0};
    fsa_format_spatial_hint(FSA_EN,NSP_SPATIAL_FMT_ATMOS_HT,small_hint,16);
    assert(wcslen(small_hint)==15);
    fsa_format_spatial_hint(FSA_EN,NSP_SPATIAL_FMT_ATMOS_HT,small_hint,1);
    assert(small_hint[0]==0);
    /* Match the popup's font, left text inset and right padding at common DPIs. */
    HDC dc=CreateCompatibleDC(NULL);assert(dc);
    int dpis[]={96,120,144,192};
    for(unsigned d=0;d<sizeof(dpis)/sizeof(*dpis);d++) {
        HFONT font=CreateFontW(-MulDiv(14,dpis[d],96),0,0,0,FW_NORMAL,0,0,0,DEFAULT_CHARSET,0,0,CLEARTYPE_QUALITY,0,L"Segoe UI");assert(font);
        HGDIOBJ old=SelectObject(dc,font);
        for(int i=0;i<=TXT_STARTUP;i++) {
            const wchar_t *label=fsa_text(FSA_EN,(FSA_Text)i);SIZE size;
            assert(GetTextExtentPoint32W(dc,label,(int)wcslen(label),&size));
            assert(size.cx<=MulDiv(200-44-8,dpis[d],96));
        }
        const FSA_Text web_labels[]={TXT_WEB_UI,TXT_WEB_CONFIG};
        for(unsigned i=0;i<sizeof(web_labels)/sizeof(*web_labels);i++) {
            const wchar_t *label=fsa_text(FSA_EN,web_labels[i]);SIZE size;
            assert(GetTextExtentPoint32W(dc,label,(int)wcslen(label),&size));
            assert(size.cx<=MulDiv(200-44-8,dpis[d],96));
        }
        SelectObject(dc,old);DeleteObject(font);
    }
    DeleteDC(dc);
    puts("PASS language detection, overrides, fallback, translation coverage and English menu widths at 4 DPIs");
    return 0;
}
