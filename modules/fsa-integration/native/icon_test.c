// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "resource.h"
#include "stock_icon.h"
/* Verify the linked executable, including non-native DPI sizes, without
   starting the application or changing any audio settings. */
int wmain(int argc,wchar_t **argv) {
    if(argc!=2) return 2;
    HMODULE module=LoadLibraryExW(argv[1],NULL,LOAD_LIBRARY_AS_DATAFILE|LOAD_LIBRARY_AS_IMAGE_RESOURCE);
    if(!module) return 1;
    const int merula_ids[]={IDI_MERULA_APP,IDI_MERULA_RUNNING,IDI_MERULA_FAULT};
    const int legacy_ids[]={IDI_FSA_STEREO,IDI_FSA_51,IDI_FSA_71,IDI_FSA_ATMOS,IDI_FSA_DTSX};
    const int sizes[]={16,20,24,32,40,48,64};
    unsigned verified=0; int failed=0;
    for(unsigned i=0;i<sizeof(legacy_ids)/sizeof(legacy_ids[0]);i++) {
        HRSRC group=FindResourceW(module,MAKEINTRESOURCEW(legacy_ids[i]),RT_GROUP_ICON);
        if(group) failed=1; /* No upstream FSA artwork may be embedded. */
    }
    for(unsigned i=0;i<sizeof(merula_ids)/sizeof(merula_ids[0]);i++) {
        HRSRC group=FindResourceW(module,MAKEINTRESOURCEW(merula_ids[i]),RT_GROUP_ICON);
        if(!group) { failed=1; continue; }
        for(unsigned j=0;j<sizeof(sizes)/sizeof(sizes[0]);j++) {
            HICON icon=(HICON)LoadImageW(module,MAKEINTRESOURCEW(merula_ids[i]),IMAGE_ICON,sizes[j],sizes[j],LR_DEFAULTCOLOR);
            ICONINFO info={0}; BITMAP bitmap={0};
            if(!icon || !GetIconInfo(icon,&info) || !GetObjectW(info.hbmColor,sizeof(bitmap),&bitmap) ||
               bitmap.bmWidth!=sizes[j] || bitmap.bmHeight!=sizes[j]) failed=1;
            else verified++;
            if(info.hbmColor) DeleteObject(info.hbmColor);
            if(info.hbmMask) DeleteObject(info.hbmMask);
            if(icon) DestroyIcon(icon);
        }
    }
    printf("%s Merula branded icon resources: %u size checks\n",failed?"FAIL":"PASS",verified);
    int manifest_failed=0;
    HRSRC manifest=FindResourceW(module,MAKEINTRESOURCEW(1),MAKEINTRESOURCEW(24));
    DWORD bytes=manifest?SizeofResource(module,manifest):0;
    const char *data=manifest?(const char*)LockResource(LoadResource(module,manifest)):NULL;
    char *xml=bytes && bytes<1024*1024?(char*)calloc((size_t)bytes+1,1):NULL;
    if(!xml || !data)manifest_failed=1;
    else {
        memcpy(xml,data,bytes);
        if(!strstr(xml,"name=\"Merula\"") || !strstr(xml,"level=\"requireAdministrator\"") || !strstr(xml,"uiAccess=\"false\""))manifest_failed=1;
    }
    free(xml);FreeLibrary(module);
    printf("%s embedded administrator execution manifest\n",manifest_failed?"FAIL":"PASS");
    return failed || manifest_failed;
}
