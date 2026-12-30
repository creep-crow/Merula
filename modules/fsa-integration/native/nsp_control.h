// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
/* Worker-only bridge. Files are observations, never proof that Hook is off. */
#include <string.h>
#include <stdint.h>
#include <stdlib.h>
#include <wchar.h>
#include "nsp_path_guard.h"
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
/* Keep config_invalid on the wire. Specialize only the tray's local message. */
static void nsp_filter_fault_message(char *category,size_t cap,const char *code) {
    if(strcmp(category,"config_invalid"))return;
    if(strcmp(code,"LsacFilterInvalid") && strcmp(code,"LsacFilterUnavailable"))return;
    size_t len=strlen(code);
    if(len<cap)memcpy(category,code,len+1);
}
static int nsp_extract_fault_category(const char *json,char *out,size_t out_cap) {
    if(!out || out_cap<2)return 0;
    out[0]=0;
    const char *fault_obj=nsp_json_find_value(json,"fault");
    if(!fault_obj || *fault_obj!='{')return 0;
    if(!nsp_json_find_string(fault_obj,"category",out,out_cap))return 0;
    char code[64];
    if(nsp_json_find_string(fault_obj,"code",code,sizeof(code)))nsp_filter_fault_message(out,out_cap,code);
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
static int nsp_json_find_bool(const char *json,const char *key,int *out) {
    if(!out)return 0;
    const char *p=nsp_json_find_value(json,key);
    if(!p)return 0;
    if(!strncmp(p,"true",4)){
        char next=p[4];
        if(next==0 || next==' ' || next=='\t' || next=='\r' || next=='\n' || next==',' || next=='}' || next==']'){*out=1;return 1;}
    }
    if(!strncmp(p,"false",5)){
        char next=p[5];
        if(next==0 || next==' ' || next=='\t' || next=='\r' || next=='\n' || next==',' || next=='}' || next==']'){*out=0;return 1;}
    }
    return 0;
}
static int nsp_is_hex(char ch) {
    return (ch>='0' && ch<='9') || (ch>='a' && ch<='f') || (ch>='A' && ch<='F');
}
static const char *nsp_json_skip_ws_end(const char *p,const char *end) {
    while(p<end && (*p==' ' || *p=='\t' || *p=='\r' || *p=='\n'))p++;
    return p;
}
static int nsp_json_validate_string(const char **cursor,const char *end) {
    const char *p=*cursor;
    if(p>=end || *p!='"')return 0;
    p++;
    while(p<end){
        unsigned char ch=(unsigned char)*p;
        if(ch=='"'){*cursor=p+1;return 1;}
        if(ch<0x20)return 0;
        if(ch=='\\'){
            p++;
            if(p>=end)return 0;
            switch(*p){
                case '"': case '\\': case '/': case 'b': case 'f': case 'n': case 'r': case 't':
                    p++;
                    break;
                case 'u':
                    if((size_t)(end-p)<5)return 0;
                    if(!nsp_is_hex(p[1]) || !nsp_is_hex(p[2]) || !nsp_is_hex(p[3]) || !nsp_is_hex(p[4]))return 0;
                    p+=5;
                    break;
                default:
                    return 0;
            }
            continue;
        }
        p++;
    }
    return 0;
}
static int nsp_json_validate_number(const char **cursor,const char *end) {
    const char *p=*cursor;
    if(p<end && *p=='-')p++;
    if(p>=end)return 0;
    if(*p=='0'){
        p++;
    } else if(*p>='1' && *p<='9'){
        while(p<end && *p>='0' && *p<='9')p++;
    } else {
        return 0;
    }
    if(p<end && *p=='.'){
        p++;
        if(p>=end || *p<'0' || *p>'9')return 0;
        while(p<end && *p>='0' && *p<='9')p++;
    }
    if(p<end && (*p=='e' || *p=='E')){
        p++;
        if(p<end && (*p=='+' || *p=='-'))p++;
        if(p>=end || *p<'0' || *p>'9')return 0;
        while(p<end && *p>='0' && *p<='9')p++;
    }
    *cursor=p;
    return 1;
}
static int nsp_json_validate_value(const char **cursor,const char *end,int depth) {
    if(depth>32)return 0;
    const char *p=nsp_json_skip_ws_end(*cursor,end);
    if(p>=end)return 0;
    if(*p=='"'){
        *cursor=p;
        return nsp_json_validate_string(cursor,end);
    }
    if(*p=='{'){
        p=nsp_json_skip_ws_end(p+1,end);
        if(p<end && *p=='}'){*cursor=p+1;return 1;}
        for(;;){
            if(!nsp_json_validate_string(&p,end))return 0;
            p=nsp_json_skip_ws_end(p,end);
            if(p>=end || *p!=':')return 0;
            p++;
            if(!nsp_json_validate_value(&p,end,depth+1))return 0;
            p=nsp_json_skip_ws_end(p,end);
            if(p>=end)return 0;
            if(*p=='}'){*cursor=p+1;return 1;}
            if(*p!=',')return 0;
            p=nsp_json_skip_ws_end(p+1,end);
        }
    }
    if(*p=='['){
        p=nsp_json_skip_ws_end(p+1,end);
        if(p<end && *p==']'){*cursor=p+1;return 1;}
        for(;;){
            if(!nsp_json_validate_value(&p,end,depth+1))return 0;
            p=nsp_json_skip_ws_end(p,end);
            if(p>=end)return 0;
            if(*p==']'){*cursor=p+1;return 1;}
            if(*p!=',')return 0;
            p=nsp_json_skip_ws_end(p+1,end);
        }
    }
    if((size_t)(end-p)>=4 && !memcmp(p,"true",4)){*cursor=p+4;return 1;}
    if((size_t)(end-p)>=5 && !memcmp(p,"false",5)){*cursor=p+5;return 1;}
    if((size_t)(end-p)>=4 && !memcmp(p,"null",4)){*cursor=p+4;return 1;}
    *cursor=p;
    return nsp_json_validate_number(cursor,end);
}
static int nsp_json_validate_object(const char *body,size_t len) {
    if(!body || len<2)return 0;
    const char *end=body+len;
    const char *p=nsp_json_skip_ws_end(body,end);
    if(p>=end || *p!='{')return 0;
    if(!nsp_json_validate_value(&p,end,0))return 0;
    p=nsp_json_skip_ws_end(p,end);
    return p==end;
}
static int nsp_ascii_ieql(const char *a,size_t a_len,const char *b) {
    size_t b_len=strlen(b);
    if(a_len!=b_len)return 0;
    for(size_t i=0;i<a_len;i++){
        unsigned char ca=(unsigned char)a[i];
        unsigned char cb=(unsigned char)b[i];
        if(ca>='A' && ca<='Z')ca=(unsigned char)(ca+'a'-'A');
        if(cb>='A' && cb<='Z')cb=(unsigned char)(cb+'a'-'A');
        if(ca!=cb)return 0;
    }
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
static const char *nsp_find_bytes(const char *hay,const char *end,const char *needle,size_t nlen) {
    if(!hay || !end || !needle || nlen==0 || (size_t)(end-hay)<nlen)return NULL;
    const char *limit=end-nlen;
    for(const char *p=hay;p<=limit;p++){
        if(*p==needle[0] && !memcmp(p,needle,nlen))return p;
    }
    return NULL;
}
static int nsp_http_status_ok_body(const char *response,size_t len,const char **body_out,size_t *body_len_out) {
    if(!response || !body_out || !body_len_out || len<16)return 0;
    if(memchr(response,'\0',len)!=NULL)return 0;
    if(memcmp(response,"HTTP/1.1 200",12) && memcmp(response,"HTTP/1.0 200",12))return 0;
    if(response[12]!=' ' && response[12]!='\r')return 0;
    const char *end=response+len;
    const char *status_end=nsp_find_bytes(response,end,"\r\n",2);
    if(!status_end)return 0;
    const char *sep=nsp_find_bytes(status_end,end,"\r\n\r\n",4);
    if(!sep)return 0;

    int have_content_length=0;
    size_t content_length=0;
    const char *line=status_end+2;
    while(line<sep){
        const char *line_end=nsp_find_bytes(line,sep+2,"\r\n",2);
        if(!line_end || line_end>sep)return 0;
        const char *colon=(const char *)memchr(line,':',(size_t)(line_end-line));
        if(!colon || colon==line)return 0;
        size_t name_len=(size_t)(colon-line);
        const char *val=colon+1;
        const char *val_end=line_end;
        while(val<val_end && (*val==' ' || *val=='\t'))val++;
        while(val_end>val && (val_end[-1]==' ' || val_end[-1]=='\t'))val_end--;
        if(nsp_ascii_ieql(line,name_len,"transfer-encoding"))return 0;
        if(nsp_ascii_ieql(line,name_len,"content-encoding"))return 0;
        if(nsp_ascii_ieql(line,name_len,"content-length")){
            if(have_content_length || val==val_end)return 0;
            size_t parsed=0;
            for(const char *p=val;p<val_end;p++){
                if(*p<'0' || *p>'9')return 0;
                size_t digit=(size_t)(*p-'0');
                if(parsed>(SIZE_MAX-digit)/10u)return 0;
                parsed=parsed*10u+digit;
            }
            content_length=parsed;
            have_content_length=1;
        }
        line=line_end+2;
    }
    if(!have_content_length)return 0;
    const char *body=sep+4;
    size_t body_len=(size_t)(end-body);
    if(body_len!=content_length)return 0;
    *body_out=body;
    *body_len_out=body_len;
    return 1;
}
static int nsp_map_status_response(const char *body,size_t body_len,uint64_t now_seconds) {
    if(!nsp_json_validate_object(body,body_len))return NSP_UNKNOWN;
    uint64_t checked=0;
    if(!nsp_json_find_u64(body,"checkedAt",&checked))return NSP_UNKNOWN;
    if(now_seconds<checked || now_seconds-checked>5ULL)return NSP_UNKNOWN;
    char state[48];
    if(!nsp_json_find_string(body,"sessionState",state,sizeof(state)))return NSP_UNKNOWN;
    int hook_verified=0;
    if(!nsp_json_find_bool(body,"hookVerified",&hook_verified) || !hook_verified)return NSP_UNKNOWN;
    uint64_t observed_code=NSP_UNKNOWN;
    if(!nsp_json_find_u64(body,"observedCode",&observed_code))return NSP_UNKNOWN;
    if(observed_code==NSP_RUNNING && !strcmp(state,"running"))return NSP_RUNNING;
    if(observed_code==NSP_STOPPED && (!strcmp(state,"idle") || !strcmp(state,"stopped")))return NSP_STOPPED;
    if(observed_code==NSP_BUSY && (!strcmp(state,"starting") || !strcmp(state,"stopping")))return NSP_BUSY;
    return NSP_UNKNOWN;
}
/* This is advisory only. It must never change hook ownership, trigger a stop,
   or mistake the capture frontend's spatialFormat for the output format. */
enum { NSP_SPATIAL_MISSING, NSP_SPATIAL_CLEAR, NSP_SPATIAL_WARNING };
static NSP_SpatialFormat nsp_parse_spatial_format(const char *format) {
    if(!format)return NSP_SPATIAL_FMT_NONE;
    if(!strcmp(format,"WindowsSonic"))return NSP_SPATIAL_FMT_WINDOWS_SONIC;
    if(!strcmp(format,"DolbyAtmosForHeadphones"))return NSP_SPATIAL_FMT_ATMOS_HEADPHONES;
    if(!strcmp(format,"DolbyAtmosForSpeakers"))return NSP_SPATIAL_FMT_ATMOS_SPEAKERS;
    if(!strcmp(format,"DolbyAtmosForHomeTheater"))return NSP_SPATIAL_FMT_ATMOS_HT;
    if(!strcmp(format,"DTSHeadphoneX"))return NSP_SPATIAL_FMT_DTS_HEADPHONES;
    if(!strcmp(format,"DTSXUltra"))return NSP_SPATIAL_FMT_DTS_ULTRA;
    if(!strcmp(format,"DTSXForHomeTheater"))return NSP_SPATIAL_FMT_DTS_HT;
    return NSP_SPATIAL_FMT_NONE;
}
static int nsp_spatial_observation(const char *body,NSP_SpatialFormat *format_out) {
    if(format_out)*format_out=NSP_SPATIAL_FMT_NONE;
    const char *session=nsp_json_find_value(body,"session");
    const char *playback=nsp_json_find_value(session,"playback");
    const char *wasapi=nsp_json_find_value(playback,"wasapi");
    const char *spatial=nsp_json_find_value(session,"spatialAudio");
    char renderer[24],backend[24],mode[24],format[48];
    int risk=0;
    if(!nsp_json_find_string(playback,"renderer",renderer,sizeof(renderer)) || strcmp(renderer,"binaural") ||
       !nsp_json_find_string(playback,"outputBackend",backend,sizeof(backend)) || strcmp(backend,"wasapi") ||
       !nsp_json_find_string(wasapi,"mode",mode,sizeof(mode)) ||
       !nsp_json_find_string(spatial,"format",format,sizeof(format)) ||
       !nsp_json_find_bool(spatial,"doubleSpatialization",&risk))return NSP_SPATIAL_MISSING;
    int shared=!strcmp(mode,"shared");
    if(!shared && strcmp(mode,"exclusive"))return NSP_SPATIAL_MISSING;
    NSP_SpatialFormat parsed=nsp_parse_spatial_format(format);
    int active=parsed!=NSP_SPATIAL_FMT_NONE;
    if((!active && strcmp(format,"off")) || risk!=(active && shared))return NSP_SPATIAL_MISSING;
    if(risk && format_out)*format_out=parsed;
    return risk?NSP_SPATIAL_WARNING:NSP_SPATIAL_CLEAR;
}
static int nsp_playback_json_output_ready(const char *json,size_t len) {
    if(!nsp_json_validate_object(json,len))return 0;
    char backend[32]="asio";
    const char *backend_val=nsp_json_find_value(json,"outputBackend");
    if(backend_val){
        if(!nsp_json_find_string(json,"outputBackend",backend,sizeof(backend)))return 0;
    }
    if(!strcmp(backend,"asio")){
        char driver[512];
        if(!nsp_json_find_string(json,"driver",driver,sizeof(driver)))return 0;
        return !strncmp(driver,"asio:",5) && driver[5]!=0;
    }
    if(!strcmp(backend,"wasapi")){
        const char *wasapi_val=nsp_json_find_value(json,"wasapi");
        return wasapi_val!=NULL && *wasapi_val=='{';
    }
    if(!strcmp(backend,"aoip")){
        const char *aoip_val=nsp_json_find_value(json,"aoip");
        return aoip_val!=NULL && *aoip_val=='{';
    }
    return 0;
}
static int nsp_parse_hook_status_ini(const char *text,int *code_out,uint64_t *checked_out,char *request_id_out,size_t request_id_cap) {
    if(!text || !code_out || !checked_out || !request_id_out || request_id_cap<2)return 0;
    int in_nsp=0,have_code=0,have_checked=0,have_req=0;
    const char *p=text;
    if((unsigned char)p[0]==0xEF && (unsigned char)p[1]==0xBB && (unsigned char)p[2]==0xBF)p+=3;
    while(*p){
        const char *line_end=p;
        while(*line_end && *line_end!='\r' && *line_end!='\n')line_end++;
        const char *s=p;
        const char *e=line_end;
        while(s<e && (*s==' ' || *s=='\t'))s++;
        while(e>s && (e[-1]==' ' || e[-1]=='\t'))e--;
        if(s<e && *s=='[' && e[-1]==']'){
            in_nsp=nsp_ascii_ieql(s+1,(size_t)((e-1)-(s+1)),"NSP");
        } else if(in_nsp && s<e && *s!=';' && *s!='#'){
            const char *eq=(const char *)memchr(s,'=',(size_t)(e-s));
            if(eq && eq>s){
                const char *k_end=eq;
                while(k_end>s && (k_end[-1]==' ' || k_end[-1]=='\t'))k_end--;
                const char *v=eq+1;
                while(v<e && (*v==' ' || *v=='\t'))v++;
                size_t klen=(size_t)(k_end-s);
                size_t vlen=(size_t)(e-v);
                if(nsp_ascii_ieql(s,klen,"Code") && vlen>0){
                    uint64_t val=0;
                    int ok=1;
                    for(size_t i=0;i<vlen;i++){
                        if(v[i]<'0' || v[i]>'9'){ok=0;break;}
                        val=val*10ULL+(uint64_t)(v[i]-'0');
                        if(val>255ULL){ok=0;break;}
                    }
                    if(!ok)return 0;
                    *code_out=(int)val;
                    have_code=1;
                } else if(nsp_ascii_ieql(s,klen,"CheckedAt") && vlen>0){
                    uint64_t val=0;
                    int ok=1;
                    for(size_t i=0;i<vlen;i++){
                        if(v[i]<'0' || v[i]>'9'){ok=0;break;}
                        uint64_t digit=(uint64_t)(v[i]-'0');
                        if(val>(UINT64_MAX-digit)/10ULL){ok=0;break;}
                        val=val*10ULL+digit;
                    }
                    if(!ok)return 0;
                    *checked_out=val;
                    have_checked=1;
                } else if(nsp_ascii_ieql(s,klen,"RequestId") && vlen>0 && vlen<request_id_cap){
                    memcpy(request_id_out,v,vlen);
                    request_id_out[vlen]=0;
                    have_req=1;
                }
            }
        }
        p=line_end;
        while(*p=='\r' || *p=='\n')p++;
    }
    return have_code && have_checked && have_req;
}
static int nsp_read_fault_field(const char *text,const char *key,char *out,size_t cap) {
    if(!out || cap<2)return 0;
    out[0]=0;
    if(!text)return 0;
    int in_nsp=0;
    const char *p=text;
    if((unsigned char)p[0]==0xEF && (unsigned char)p[1]==0xBB && (unsigned char)p[2]==0xBF)p+=3;
    while(*p){
        const char *line_end=p;
        while(*line_end && *line_end!='\r' && *line_end!='\n')line_end++;
        const char *s=p;
        const char *e=line_end;
        while(s<e && (*s==' ' || *s=='\t'))s++;
        while(e>s && (e[-1]==' ' || e[-1]=='\t'))e--;
        if(s<e && *s=='[' && e[-1]==']'){
            in_nsp=nsp_ascii_ieql(s+1,(size_t)((e-1)-(s+1)),"NSP");
        } else if(in_nsp && s<e && *s!=';' && *s!='#'){
            const char *eq=(const char *)memchr(s,'=',(size_t)(e-s));
            if(eq && eq>s){
                const char *k_end=eq;
                while(k_end>s && (k_end[-1]==' ' || k_end[-1]=='\t'))k_end--;
                const char *v=eq+1;
                while(v<e && (*v==' ' || *v=='\t'))v++;
                size_t klen=(size_t)(k_end-s);
                size_t vlen=(size_t)(e-v);
                if(nsp_ascii_ieql(s,klen,key)){
                    if(vlen==0 || vlen>=cap)return 0;
                    memcpy(out,v,vlen);
                    out[vlen]=0;
                    return 1;
                }
            }
        }
        p=line_end;
        while(*p=='\r' || *p=='\n')p++;
    }
    return 0;
}
static int nsp_parse_hook_status_ini_fault_category(const char *text,char *out,size_t cap) {
    if(!nsp_read_fault_field(text,"FaultCategory",out,cap))return 0;
    char code[64];
    if(nsp_read_fault_field(text,"FaultCode",code,sizeof(code)))nsp_filter_fault_message(out,cap,code);
    return 1;
}
static int nsp_resolve_status(int locked,int has_pending,int marker_exists,int (*http_fn)(void),int (*process_fn)(const wchar_t *)) {
    if(has_pending)return NSP_UNKNOWN;
    if(!locked && !marker_exists)return NSP_STOPPED;
    if(!marker_exists)return process_fn?process_fn(L"status"):NSP_UNKNOWN;
    int code=http_fn?http_fn():NSP_UNKNOWN;
    if(code==NSP_RUNNING || code==NSP_BUSY)return code;
    if(code==NSP_STOPPED && !locked)return NSP_STOPPED;
    return process_fn?process_fn(L"status"):NSP_UNKNOWN;
}
enum {
    NSP_HTTP_PATH_CAP=260,
    NSP_HTTP_TOKEN_CAP=256,
    NSP_HTTP_INITIAL_CAP=16384u,
    NSP_HTTP_MAX_CAP=262144u
};
typedef struct NSP_HttpCache {
    wchar_t runtime_path[NSP_HTTP_PATH_CAP];
    unsigned short port;
    char token[NSP_HTTP_TOKEN_CAP];
    int runtime_cached;
    int transport_ready;
    char *buf;
    size_t cap;
    size_t buf_allocs;
} NSP_HttpCache;
typedef struct NSP_HttpOps {
    int (*resolve_path)(void *ctx,wchar_t *out,size_t cap);
    int (*read_runtime)(void *ctx,const wchar_t *path,unsigned short *port,char *token,size_t token_cap);
    int (*init_transport)(void *ctx);
    void (*cleanup_transport)(void *ctx);
    int (*exchange)(void *ctx,unsigned short port,const char *token,NSP_HttpCache *cache,size_t *total_out);
    uint64_t (*now_seconds)(void *ctx);
    void (*on_status_result)(void *ctx,int result,const char *body);
} NSP_HttpOps;
static void nsp_http_cache_clear_runtime(NSP_HttpCache *cache) {
    if(!cache)return;
    cache->runtime_cached=0;
    cache->port=0;
    cache->runtime_path[0]=0;
    memset(cache->token,0,sizeof(cache->token));
}
static int nsp_http_cache_grow_buf(NSP_HttpCache *cache,size_t min_cap) {
    if(!cache || min_cap>NSP_HTTP_MAX_CAP)return 0;
    if(cache->buf && cache->cap>=min_cap)return 1;
    size_t next_cap=cache->cap?cache->cap:(size_t)NSP_HTTP_INITIAL_CAP;
    while(next_cap<min_cap){
        if(next_cap>=NSP_HTTP_MAX_CAP)return 0;
        next_cap=next_cap>(size_t)NSP_HTTP_MAX_CAP/2u?(size_t)NSP_HTTP_MAX_CAP:next_cap*2u;
    }
    char *grown=(char *)realloc(cache->buf,next_cap);
    if(!grown)return 0;
    cache->buf=grown;
    cache->cap=next_cap;
    cache->buf_allocs++;
    return 1;
}
static void nsp_http_cache_cleanup(NSP_HttpCache *cache,const NSP_HttpOps *ops,void *ctx) {
    if(!cache)return;
    nsp_http_cache_clear_runtime(cache);
    free(cache->buf);
    cache->buf=NULL;
    cache->cap=0;
    if(cache->transport_ready){
        if(ops && ops->cleanup_transport)ops->cleanup_transport(ctx);
        cache->transport_ready=0;
    }
}
static int nsp_http_cache_load_runtime(NSP_HttpCache *cache,const NSP_HttpOps *ops,void *ctx,const wchar_t *runtime_path) {
    nsp_http_cache_clear_runtime(cache);
    if(!runtime_path || !runtime_path[0])return 0;
    size_t path_len=wcslen(runtime_path);
    if(path_len>=NSP_HTTP_PATH_CAP)return 0;
    unsigned short port=0;
    char token[NSP_HTTP_TOKEN_CAP];
    if(!ops->read_runtime(ctx,runtime_path,&port,token,sizeof(token)))return 0;
    size_t tok_len=strlen(token);
    if(tok_len==0 || tok_len>=NSP_HTTP_TOKEN_CAP)return 0;
    memcpy(cache->runtime_path,runtime_path,(path_len+1)*sizeof(wchar_t));
    cache->port=port;
    memcpy(cache->token,token,tok_len+1);
    cache->runtime_cached=1;
    return 1;
}
static int nsp_http_cache_poll(NSP_HttpCache *cache,const NSP_HttpOps *ops,void *ctx) {
    if(!cache || !ops || !ops->resolve_path || !ops->read_runtime || !ops->exchange || !ops->now_seconds)return NSP_UNKNOWN;
    wchar_t runtime_path[NSP_HTTP_PATH_CAP];
    if(!ops->resolve_path(ctx,runtime_path,NSP_HTTP_PATH_CAP)){
        nsp_http_cache_clear_runtime(cache);
        return NSP_UNKNOWN;
    }
    int used_cache=0;
    if(cache->runtime_cached && wcscmp(cache->runtime_path,runtime_path)==0){
        used_cache=1;
    } else {
        if(!nsp_http_cache_load_runtime(cache,ops,ctx,runtime_path))return NSP_UNKNOWN;
    }
    if(!cache->transport_ready){
        if(ops->init_transport && !ops->init_transport(ctx))return NSP_UNKNOWN;
        cache->transport_ready=1;
    }
    if(!nsp_http_cache_grow_buf(cache,NSP_HTTP_INITIAL_CAP))return NSP_UNKNOWN;
    for(int attempt=0;attempt<2;attempt++){
        size_t total=0;
        int ok=ops->exchange(ctx,cache->port,cache->token,cache,&total);
        const char *body=NULL;
        size_t body_len=0;
        if(ok && total>0 && nsp_http_status_ok_body(cache->buf,total,&body,&body_len)){
            uint64_t seconds=ops->now_seconds(ctx);
            int result=nsp_map_status_response(body,body_len,seconds);
            if(ops->on_status_result)ops->on_status_result(ctx,result,body);
            return result;
        }
        if(used_cache){
            used_cache=0;
            if(!nsp_http_cache_load_runtime(cache,ops,ctx,runtime_path))return NSP_UNKNOWN;
            continue;
        }
        nsp_http_cache_clear_runtime(cache);
        return NSP_UNKNOWN;
    }
    return NSP_UNKNOWN;
}
#ifdef _WIN32
#include "nsp_playback.h"
static LONG nsp_requested;
static LONG nsp_ui_locked;
static LONG nsp_next_mode=-1;
static HANDLE nsp_emergency_process;
static HANDLE nsp_pending_control;
static SRWLOCK nsp_fault_lock=SRWLOCK_INIT;
static wchar_t nsp_fault_category[64];
static void nsp_clear_fault_category(void) {
    AcquireSRWLockExclusive(&nsp_fault_lock);
    nsp_fault_category[0]=0;
    ReleaseSRWLockExclusive(&nsp_fault_lock);
}
static void nsp_set_fault_category_w(const wchar_t *category) {
    AcquireSRWLockExclusive(&nsp_fault_lock);
    if(!category || !category[0]){nsp_fault_category[0]=0;}
    else {wcsncpy(nsp_fault_category,category,63);nsp_fault_category[63]=0;}
    ReleaseSRWLockExclusive(&nsp_fault_lock);
}
static void nsp_record_fault_category_ascii(const char *category) {
    wchar_t wide[64];
    size_t i=0;
    if(!category || !category[0]){nsp_clear_fault_category();return;}
    for(;category[i] && i<63;i++)wide[i]=(wchar_t)(unsigned char)category[i];
    wide[i]=0;
    nsp_set_fault_category_w(wide);
}
static void nsp_get_fault_category(wchar_t *out,size_t cap) {
    if(!out || !cap)return;
    AcquireSRWLockShared(&nsp_fault_lock);
    wcsncpy(out,nsp_fault_category,cap-1);
    out[cap-1]=0;
    ReleaseSRWLockShared(&nsp_fault_lock);
}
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
    if(!program)return 0;
    GetPrivateProfileStringW(L"NSP",L"Scheduler",L"Zig",scheduler,32,ini);
    if(_wcsicmp(scheduler,L"Zig"))return 0;
    GetPrivateProfileStringW(L"NSP",L"ControlExecutable",L"",program,MAX_PATH,ini);
    if(program[0])return nsp_is_safe_drive_path_w(program);
    wcscpy(script,ini);
    wchar_t *slash=wcsrchr(script,L'\\');if(!slash)slash=wcsrchr(script,L'/');
    if(!slash)return 0;*slash=0;
    wchar_t relative[2*MAX_PATH];
    swprintf(relative,2*MAX_PATH,L"%ls\\..\\nsp-product\\merula-scheduler.exe",script);
    DWORD length=GetFullPathNameW(relative,MAX_PATH,program,NULL);
    return length>0 && length<MAX_PATH && nsp_is_safe_drive_path_w(program);
}
static int nsp_verified_program(wchar_t *program) {
    wchar_t candidate[MAX_PATH];
    if(!program || !nsp_program(candidate))return 0;
    return nsp_verify_trusted_file_w(candidate,program,MAX_PATH);
}
static int nsp_verify_no_reparse_ancestors(const wchar_t *path) {
    if(!path || !path[0])return 0;
    wchar_t probe[MAX_PATH];
    size_t len=wcslen(path);
    if(len==0 || len>=MAX_PATH)return 0;
    memcpy(probe,path,(len+1)*sizeof(wchar_t));
    while(len>3){
        DWORD attrs=GetFileAttributesW(probe);
        if(attrs!=INVALID_FILE_ATTRIBUTES){
            if(attrs&FILE_ATTRIBUTE_REPARSE_POINT)return 0;
        } else {
            DWORD err=GetLastError();
            if(err!=ERROR_FILE_NOT_FOUND && err!=ERROR_PATH_NOT_FOUND)return 0;
        }
        while(len>3 && probe[len-1]!=L'\\' && probe[len-1]!=L'/')len--;
        while(len>3 && (probe[len-1]==L'\\' || probe[len-1]==L'/'))len--;
        probe[len]=0;
    }
    return 1;
}
static int nsp_read_file_no_reparse(const wchar_t *path,char *buf,size_t buf_cap,DWORD *bytes_read_out) {
    if(!path || !buf || buf_cap<2 || !bytes_read_out)return 0;
    if(!nsp_verify_no_reparse_ancestors(path))return 0;
    HANDLE file=CreateFileW(path,GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL|FILE_FLAG_OPEN_REPARSE_POINT,NULL);
    if(file==INVALID_HANDLE_VALUE)return 0;
    BY_HANDLE_FILE_INFORMATION file_info;
    if(!GetFileInformationByHandle(file,&file_info) || (file_info.dwFileAttributes&(FILE_ATTRIBUTE_REPARSE_POINT|FILE_ATTRIBUTE_DIRECTORY))){
        CloseHandle(file);
        return 0;
    }
    DWORD bytes_read=0;
    BOOL read_ok=ReadFile(file,buf,(DWORD)(buf_cap-1u),&bytes_read,NULL);
    CloseHandle(file);
    if(!read_ok || bytes_read==0 || (size_t)bytes_read>=buf_cap-1u)return 0;
    buf[bytes_read]=0;
    *bytes_read_out=bytes_read;
    return 1;
}
static int nsp_runtime_dir(wchar_t *out,size_t cap) {
    wchar_t base[MAX_PATH];
    if(nsp_process_is_elevated()){
        DWORD env_len=GetEnvironmentVariableW(L"PROGRAMDATA",base,MAX_PATH);
        if(env_len==0 || env_len>=MAX_PATH)return 0;
        int path_len=swprintf(out,cap,L"%ls\\Merula\\Runtime",base);
        return path_len>0 && (size_t)path_len<cap;
    }
    DWORD env_len=GetEnvironmentVariableW(L"LOCALAPPDATA",base,MAX_PATH);
    if(env_len==0 || env_len>=MAX_PATH)return 0;
    int path_len=swprintf(out,cap,L"%ls\\Merula",base);
    return path_len>0 && (size_t)path_len<cap;
}
static int nsp_runtime_merula_path(const wchar_t *leaf,wchar_t *out,size_t cap) {
    wchar_t runtime_dir[MAX_PATH];
    if(!nsp_runtime_dir(runtime_dir,MAX_PATH))return 0;
    int path_len=swprintf(out,cap,L"%ls\\%ls",runtime_dir,leaf);
    return path_len>0 && (size_t)path_len<cap;
}
static int nsp_append_runtime_home(wchar_t *command,size_t cap) {
    wchar_t runtime_dir[MAX_PATH];
    if(!nsp_runtime_dir(runtime_dir,MAX_PATH) || wcschr(runtime_dir,L'"'))return 0;
    size_t used=wcslen(command);
    int added=swprintf(command+used,cap-used,L" --home \"%ls\"",runtime_dir);
    return added>0 && used+(size_t)added<cap;
}
/* Emergency dispatch bypasses the potentially blocked arbitration worker. The
   short-lived adapter verifies the target instance before calling native stop. */
static int nsp_emergency_dispatch(void) {
    if(nsp_emergency_process){
        if(WaitForSingleObject(nsp_emergency_process,0)==WAIT_TIMEOUT)return 1;
        CloseHandle(nsp_emergency_process);nsp_emergency_process=NULL;
    }
    wchar_t program[MAX_PATH],command[2048];
    if(!nsp_verified_program(program))return 0;
    swprintf(command,2048,L"\"%ls\" emergency-stop",program);
    if(!nsp_append_runtime_home(command,2048))return 0;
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
    if(!nsp_verified_program(program))return;
    swprintf(command,4096,L"\"%ls\" standby-start --owner-pid %lu",program,GetCurrentProcessId());
    if(!nsp_append_runtime_home(command,4096))return;
    if(!nsp_append_playback(command,4096,ini))return;
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child)){
        CloseHandle(child.hThread);CloseHandle(child.hProcess);
    }
}
static int nsp_session_marker_exists(void) {
    wchar_t session_path[MAX_PATH];
    if(!nsp_runtime_merula_path(L"session.json",session_path,MAX_PATH))return 1;
    if(!nsp_verify_no_reparse_ancestors(session_path))return 1;
    DWORD attrs=GetFileAttributesW(session_path);
    if(attrs==INVALID_FILE_ATTRIBUTES){
        DWORD err=GetLastError();
        if(err==ERROR_FILE_NOT_FOUND || err==ERROR_PATH_NOT_FOUND)return 0;
        return 1;
    }
    if(attrs&FILE_ATTRIBUTE_REPARSE_POINT)return 1;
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
typedef int (WINAPI *NSP_FnWSAStartup)(WORD,void *);
typedef int (WINAPI *NSP_FnWSACleanup)(void);
typedef int (WINAPI *NSP_FnWSAGetLastError)(void);
typedef UINT_PTR (WINAPI *NSP_FnSocket)(int,int,int);
typedef int (WINAPI *NSP_FnIoctlSocket)(UINT_PTR,long,unsigned long *);
typedef int (WINAPI *NSP_FnConnect)(UINT_PTR,const void *,int);
typedef int (WINAPI *NSP_FnSelect)(int,NSP_FdSet *,NSP_FdSet *,NSP_FdSet *,const NSP_TimeVal *);
typedef int (WINAPI *NSP_FnGetSockOpt)(UINT_PTR,int,int,char *,int *);
typedef int (WINAPI *NSP_FnSend)(UINT_PTR,const char *,int,int);
typedef int (WINAPI *NSP_FnRecv)(UINT_PTR,char *,int,int);
typedef int (WINAPI *NSP_FnCloseSocket)(UINT_PTR);
typedef struct NSP_HttpClient {
    NSP_HttpCache cache;
    HMODULE ws2;
    int wsa_started;
    NSP_FnWSAStartup pWSAStartup;
    NSP_FnWSACleanup pWSACleanup;
    NSP_FnWSAGetLastError pWSAGetLastError;
    NSP_FnSocket pSocket;
    NSP_FnIoctlSocket pIoctlSocket;
    NSP_FnConnect pConnect;
    NSP_FnSelect pSelect;
    NSP_FnGetSockOpt pGetSockOpt;
    NSP_FnSend pSend;
    NSP_FnRecv pRecv;
    NSP_FnCloseSocket pCloseSocket;
} NSP_HttpClient;
/* Worker only. The command-line fallback has no live endpoint observation. */
static int nsp_spatial_output=NSP_SPATIAL_MISSING;
static NSP_SpatialFormat nsp_spatial_format=NSP_SPATIAL_FMT_NONE;
static NSP_HttpClient nsp_http_client;
static int nsp_http_win32_resolve_path(void *ctx,wchar_t *out,size_t cap) {
    (void)ctx;
    return nsp_runtime_merula_path(L"runtime.json",out,cap);
}
static int nsp_http_win32_read_runtime(void *ctx,const wchar_t *path,unsigned short *port,char *token,size_t token_cap) {
    (void)ctx;
    char runtime_buf[4096];
    DWORD bytes_read=0;
    if(!nsp_read_file_no_reparse(path,runtime_buf,sizeof(runtime_buf),&bytes_read))return 0;
    return nsp_parse_runtime_json(runtime_buf,port,token,token_cap);
}
static void nsp_http_win32_cleanup_transport(void *ctx) {
    NSP_HttpClient *client=(NSP_HttpClient *)ctx;
    if(client->wsa_started && client->pWSACleanup)client->pWSACleanup();
    client->wsa_started=0;
    if(client->ws2){
        FreeLibrary(client->ws2);
        client->ws2=NULL;
    }
    client->pWSAStartup=NULL;
    client->pWSACleanup=NULL;
    client->pWSAGetLastError=NULL;
    client->pSocket=NULL;
    client->pIoctlSocket=NULL;
    client->pConnect=NULL;
    client->pSelect=NULL;
    client->pGetSockOpt=NULL;
    client->pSend=NULL;
    client->pRecv=NULL;
    client->pCloseSocket=NULL;
}
static int nsp_http_win32_init_transport(void *ctx) {
    NSP_HttpClient *client=(NSP_HttpClient *)ctx;
    if(client->wsa_started)return 1;
    HMODULE ws2=LoadLibraryW(L"ws2_32.dll");
    if(!ws2)return 0;
    FARPROC proc;
    proc=GetProcAddress(ws2,"WSAStartup");memcpy(&client->pWSAStartup,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"WSACleanup");memcpy(&client->pWSACleanup,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"WSAGetLastError");memcpy(&client->pWSAGetLastError,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"socket");memcpy(&client->pSocket,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"ioctlsocket");memcpy(&client->pIoctlSocket,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"connect");memcpy(&client->pConnect,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"select");memcpy(&client->pSelect,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"getsockopt");memcpy(&client->pGetSockOpt,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"send");memcpy(&client->pSend,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"recv");memcpy(&client->pRecv,&proc,sizeof(proc));
    proc=GetProcAddress(ws2,"closesocket");memcpy(&client->pCloseSocket,&proc,sizeof(proc));
    client->ws2=ws2;
    if(!client->pWSAStartup || !client->pWSACleanup || !client->pWSAGetLastError || !client->pSocket || !client->pIoctlSocket ||
       !client->pConnect || !client->pSelect || !client->pGetSockOpt || !client->pSend || !client->pRecv || !client->pCloseSocket){
        nsp_http_win32_cleanup_transport(client);
        return 0;
    }
    unsigned char wsa_data[512];
    if(client->pWSAStartup(0x0202u,wsa_data)!=0){
        nsp_http_win32_cleanup_transport(client);
        return 0;
    }
    client->wsa_started=1;
    return 1;
}
static int nsp_http_win32_exchange(void *ctx,unsigned short port,const char *token,NSP_HttpCache *cache,size_t *total_out) {
    NSP_HttpClient *client=(NSP_HttpClient *)ctx;
    *total_out=0;
    int eof_seen=0;
    size_t total=0;
    UINT_PTR sock=client->pSocket(2,1,6);
    if(sock!=(UINT_PTR)(~(UINT_PTR)0)){
        unsigned long nonblock=1;
        int connected=0;
        if(client->pIoctlSocket(sock,(long)0x8004667Eu,&nonblock)==0){
            NSP_SockAddrIn addr;
            memset(&addr,0,sizeof(addr));
            addr.sin_family=2;
            addr.sin_port=(unsigned short)(((port&0xFFu)<<8)|((port>>8)&0xFFu));
            addr.sin_addr=0x0100007Fu;
            int rc=client->pConnect(sock,&addr,(int)sizeof(addr));
            if(rc==0){
                connected=1;
            } else {
                int err=client->pWSAGetLastError();
                if(err==10035 || err==10036){
                    NSP_FdSet wfds,efds;
                    wfds.fd_count=1;wfds.fd_array[0]=sock;
                    efds.fd_count=1;efds.fd_array[0]=sock;
                    NSP_TimeVal tv={2,0};
                    if(client->pSelect(0,NULL,&wfds,&efds,&tv)>0 && wfds.fd_count>0){
                        int so_err=-1,opt_len=(int)sizeof(so_err);
                        if(client->pGetSockOpt(sock,0xFFFF,0x1007,(char*)&so_err,&opt_len)==0 && so_err==0)connected=1;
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
                if(client->pSelect(0,NULL,&wfds,NULL,&tv)<=0){send_ok=0;break;}
                int n=client->pSend(sock,request+sent,req_len-sent,0);
                if(n<=0){send_ok=0;break;}
                sent+=n;
            }
            if(send_ok && cache->buf){
                for(;;){
                    if(total>=cache->cap-1u){
                        if(cache->cap>=NSP_HTTP_MAX_CAP){eof_seen=0;break;}
                        size_t next_cap=cache->cap*2u;
                        if(next_cap>NSP_HTTP_MAX_CAP)next_cap=NSP_HTTP_MAX_CAP;
                        if(!nsp_http_cache_grow_buf(cache,next_cap)){eof_seen=0;break;}
                    }
                    NSP_FdSet rfds;rfds.fd_count=1;rfds.fd_array[0]=sock;
                    NSP_TimeVal tv={2,0};
                    int ready=client->pSelect(0,&rfds,NULL,NULL,&tv);
                    if(ready<=0){eof_seen=0;break;}
                    int n=client->pRecv(sock,cache->buf+total,(int)(cache->cap-1u-total),0);
                    if(n<0){eof_seen=0;break;}
                    if(n==0){eof_seen=1;break;}
                    total+=(size_t)n;
                }
            }
        }
        client->pCloseSocket(sock);
    }
    if(eof_seen && total>0){
        cache->buf[total]=0;
        *total_out=total;
        return 1;
    }
    return 0;
}
static uint64_t nsp_http_win32_now_seconds(void *ctx) {
    (void)ctx;
    FILETIME ft;GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
    return now.QuadPart/10000000ULL-11644473600ULL;
}
static void nsp_http_win32_on_status_result(void *ctx,int result,const char *body) {
    (void)ctx;
    if(result==NSP_RUNNING)nsp_spatial_output=nsp_spatial_observation(body,&nsp_spatial_format);
    if(result==NSP_UNKNOWN){
        char cat[64];
        if(nsp_extract_fault_category(body,cat,sizeof(cat)))nsp_record_fault_category_ascii(cat);
    } else if(result==NSP_RUNNING || result==NSP_STOPPED){
        nsp_clear_fault_category();
    }
}
static const NSP_HttpOps nsp_http_win32_ops={
    nsp_http_win32_resolve_path,
    nsp_http_win32_read_runtime,
    nsp_http_win32_init_transport,
    nsp_http_win32_cleanup_transport,
    nsp_http_win32_exchange,
    nsp_http_win32_now_seconds,
    nsp_http_win32_on_status_result
};
static void nsp_status_http_cleanup(void) {
    nsp_http_cache_cleanup(&nsp_http_client.cache,&nsp_http_win32_ops,&nsp_http_client);
}
static int nsp_status_http(void) {
    return nsp_http_cache_poll(&nsp_http_client.cache,&nsp_http_win32_ops,&nsp_http_client);
}
static int nsp_control_process(const wchar_t *action) {
    if(!wcscmp(action,L"start") || !wcscmp(action,L"stop") || !wcscmp(action,L"shutdown") || !wcscmp(action,L"emergency-stop")){
        nsp_http_cache_clear_runtime(&nsp_http_client.cache);
    }
    /* A timed-out adapter may still be unwinding native teardown. Keep its
       handle and refuse duplicate children instead of accumulating processes. */
    if(nsp_pending_control){
        if(WaitForSingleObject(nsp_pending_control,0)==WAIT_TIMEOUT)return NSP_UNKNOWN;
        CloseHandle(nsp_pending_control);nsp_pending_control=NULL;
    }
    wchar_t program[MAX_PATH],command[4096],marker[MAX_PATH],request_id[80];
    if(!nsp_verified_program(program))return 20;
    if(!nsp_runtime_merula_path(L"hook-status.ini",marker,MAX_PATH))return 20;
    char request_id_utf8[80];
    snprintf(request_id_utf8,sizeof(request_id_utf8),"%lu-%llu",(unsigned long)GetCurrentProcessId(),(unsigned long long)GetTickCount64());
    swprintf(request_id,80,L"%hs",request_id_utf8);
    swprintf(command,4096,L"\"%ls\" %ls --owner-pid %lu --endpoint \"%ls\" --request-id %ls",program,action,GetCurrentProcessId(),profiles[0].endpoint,request_id);
    if(!nsp_append_runtime_home(command,4096))return 20;
    if(!wcscmp(action,L"start")){
        wchar_t format[80];GetPrivateProfileStringW(L"NSP",L"FrontendFormat",L"WindowsSonic",format,80,ini);
        if(wcschr(format,L'"') || wcschr(format,L' '))return NSP_UNKNOWN;
        size_t used=wcslen(command);swprintf(command+used,4096-used,L" --spatial-format %ls",format);
    }
    if((!wcscmp(action,L"start") || !wcscmp(action,L"preflight")) &&
       !nsp_append_playback(command,4096,ini))return NSP_UNKNOWN;
    wchar_t telemetry_python[MAX_PATH],verified_python[MAX_PATH];
    GetPrivateProfileStringW(L"NSP",L"Python",L"",telemetry_python,MAX_PATH,ini);
    if(telemetry_python[0]){
        if(!nsp_verify_trusted_file_w(telemetry_python,verified_python,MAX_PATH))return 20;
        size_t used=wcslen(command);
        if(used+wcslen(verified_python)+12>=4096)return 20;
        swprintf(command+used,4096-used,L" --python \"%ls\"",verified_python);
    } else if(nsp_process_is_elevated() && !wcscmp(action,L"start")){
        log_line(L"Sonic Merula start rejected: [NSP] Python must be configured when elevated",E_FAIL);
        return 20;
    }
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(!CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child))return 20;
    DWORD wait=WaitForSingleObject(child.hProcess,45000),code=20;
    if(wait==WAIT_OBJECT_0)GetExitCodeProcess(child.hProcess,&code);
    CloseHandle(child.hThread);
    if(wait!=WAIT_OBJECT_0){nsp_pending_control=child.hProcess;return 20;}
    CloseHandle(child.hProcess);
    char marker_buf[2048];
    DWORD marker_read=0;
    if(!nsp_read_file_no_reparse(marker,marker_buf,sizeof(marker_buf),&marker_read))return 20;
    int disk=20;
    uint64_t checked=0;
    char reply_id[80];
    if(!nsp_parse_hook_status_ini(marker_buf,&disk,&checked,reply_id,sizeof(reply_id)))return 20;
    if(strcmp(request_id_utf8,reply_id))return 20;
    FILETIME ft;GetSystemTimeAsFileTime(&ft);ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
    uint64_t seconds=now.QuadPart/10000000ULL-11644473600ULL;
    if(seconds<checked || seconds-checked>5ULL || disk!=(int)code)return 20;
    if(code==20){
        char cat[64]={0};
        if(nsp_parse_hook_status_ini_fault_category(marker_buf,cat,sizeof(cat)))nsp_record_fault_category_ascii(cat);
        else nsp_clear_fault_category();
    } else if(code==0 || code==10){
        nsp_clear_fault_category();
    }
    if(wcscmp(action,L"status")){wchar_t message[128];swprintf(message,128,L"Sonic Merula %ls result=%lu",action,code);log_line(message,code==20?E_FAIL:S_OK);}
    return (int)code;
}
static int nsp_poll_status(int locked) {
    nsp_spatial_output=NSP_SPATIAL_MISSING;
    nsp_spatial_format=NSP_SPATIAL_FMT_NONE;
    int has_pending=0;
    if(nsp_pending_control){
        if(WaitForSingleObject(nsp_pending_control,0)==WAIT_TIMEOUT)has_pending=1;
        else {CloseHandle(nsp_pending_control);nsp_pending_control=NULL;}
    }
    wchar_t program[MAX_PATH];
    if(!nsp_program(program))return NSP_UNKNOWN;
    if(nsp_idle_without_session(locked)){
        nsp_http_cache_clear_runtime(&nsp_http_client.cache);
        return NSP_STOPPED;
    }
    return nsp_resolve_status(locked,has_pending,nsp_session_marker_exists(),nsp_status_http,nsp_control_process);
}
static int nsp_control_dispatch(const wchar_t *action) {
    if(!wcscmp(action,L"status"))return nsp_poll_status(1);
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
