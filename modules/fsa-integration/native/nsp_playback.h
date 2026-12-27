// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
/* Optional immutable playback profile. No audio/device operations in FSA. */
#ifndef FSA_NSP_PLAYBACK_H
#define FSA_NSP_PLAYBACK_H
static int nsp_is_safe_local_playback_path(const wchar_t *path) {
    if(!path || !path[0])return 0;
    int drive=((path[0]>=L'A' && path[0]<=L'Z') || (path[0]>=L'a' && path[0]<=L'z')) &&
        path[1]==L':' && (path[2]==L'\\' || path[2]==L'/');
    if(!drive)return 0;
    if(wcschr(path+2,L':'))return 0;
    const wchar_t *p=path+2;
    while(*p){
        while(*p==L'\\' || *p==L'/')p++;
        const wchar_t *start=p;
        while(*p && *p!=L'\\' && *p!=L'/')p++;
        size_t len=(size_t)(p-start);
        if((len==1 && start[0]==L'.') || (len==2 && start[0]==L'.' && start[1]==L'.'))return 0;
    }
    return 1;
}
static int nsp_resolve_playback_path(const wchar_t *configuration,wchar_t *out,size_t cap,int *found) {
    if(found)*found=0;
    if(!configuration || !out || cap<16)return 0;
    wchar_t path[1024];
    DWORD n=GetPrivateProfileStringW(L"NSP",L"PlaybackConfig",L"",path,1024,configuration);
    wchar_t legacy[1024],user[1024];
    DWORD full=GetFullPathNameW(configuration,1024,legacy,NULL);
    if(!full || full>=1024)return 0;
    wchar_t *slash=wcsrchr(legacy,L'\\'),*other=wcsrchr(legacy,L'/');
    if(other && (!slash || other>slash))slash=other;
    if(!slash || (size_t)(slash-legacy)+1+wcslen(L"playback.json")>=1024)return 0;
    wcscpy(slash+1,L"playback.json");
    wchar_t normalized[1024];DWORD resolved=n?GetFullPathNameW(path,1024,normalized,NULL):0;
    int old_default=n && resolved && resolved<1024 && !_wcsicmp(normalized,legacy);
    if(!n || old_default){
        DWORD local=GetEnvironmentVariableW(L"LOCALAPPDATA",user,1024);
        if(!local || local>=1024 || local+wcslen(L"\\Merula\\playback.json")>=1024)return 0;
        wcscat(user,L"\\Merula\\playback.json");
        DWORD attrs=GetFileAttributesW(user);
        if(attrs!=INVALID_FILE_ATTRIBUTES && !(attrs&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT)))wcscpy(path,user);
        else if(!n){
            attrs=GetFileAttributesW(legacy);
            if(attrs==INVALID_FILE_ATTRIBUTES || (attrs&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT))){
                out[0]=0;
                return 1;
            }
            wcscpy(path,legacy); /* Read-only fallback until Web migration. */
        }
        n=(DWORD)wcslen(path);
    }
    if(n>=1023 || n>=cap || wcspbrk(path,L"\"\r\n"))return 0;
    if(!nsp_is_safe_local_playback_path(path))return 0;
    DWORD attributes=GetFileAttributesW(path);
    if(attributes==INVALID_FILE_ATTRIBUTES || (attributes&(FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT)))return 0;
    HANDLE handle=CreateFileW(path,FILE_READ_ATTRIBUTES,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(handle==INVALID_HANDLE_VALUE)return 0;
    wchar_t final_path[1024];
    DWORD final_len=GetFinalPathNameByHandleW(handle,final_path,1024,FILE_NAME_NORMALIZED|VOLUME_NAME_DOS);
    CloseHandle(handle);
    if(!final_len || final_len>=1024)return 0;
    if(!_wcsnicmp(final_path,L"\\\\?\\UNC\\",8))return 0;
    const wchar_t *canonical=(!wcsncmp(final_path,L"\\\\?\\",4))?final_path+4:final_path;
    if(!nsp_is_safe_local_playback_path(canonical))return 0;
    wcscpy(out,path);
    if(found)*found=1;
    return 1;
}
static int nsp_playback_exists(const wchar_t *configuration) {
    wchar_t path[1024];
    int found=0;
    return nsp_resolve_playback_path(configuration,path,1024,&found) && found;
}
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
static int nsp_append_playback(wchar_t *command,size_t capacity,const wchar_t *configuration) {
    wchar_t path[1024];
    int found=0;
    if(!nsp_resolve_playback_path(configuration,path,1024,&found))return 0;
    if(!found)return 1;
    size_t n=wcslen(path);
    size_t used=wcslen(command),needed=wcslen(L" --playback-config \"\"")+n;
    if(used>=capacity || needed>=capacity-used)return 0;
    return swprintf(command+used,capacity-used,L" --playback-config \"%ls\"",path)>0;
}
#endif
