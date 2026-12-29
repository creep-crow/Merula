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
static int nsp_hex_val(char ch) {
    if(ch>='0' && ch<='9')return ch-'0';
    if(ch>='a' && ch<='f')return 10+(ch-'a');
    if(ch>='A' && ch<='F')return 10+(ch-'A');
    return -1;
}
static int nsp_append_utf8_ex(char *out,size_t out_cap,size_t *n_io,uint32_t cp,int allow_nul) {
    size_t n=*n_io;
    if((!allow_nul && cp==0) || cp>0x10FFFFu || (cp>=0xD800u && cp<=0xDFFFu))return 0;
    if(cp<=0x7Fu){
        if(n+1>=out_cap)return 0;
        out[n++]=(char)cp;
    } else if(cp<=0x7FFu){
        if(n+2>=out_cap)return 0;
        out[n++]=(char)(0xC0u|(cp>>6));
        out[n++]=(char)(0x80u|(cp&0x3Fu));
    } else if(cp<=0xFFFFu){
        if(n+3>=out_cap)return 0;
        out[n++]=(char)(0xE0u|(cp>>12));
        out[n++]=(char)(0x80u|((cp>>6)&0x3Fu));
        out[n++]=(char)(0x80u|(cp&0x3Fu));
    } else {
        if(n+4>=out_cap)return 0;
        out[n++]=(char)(0xF0u|(cp>>18));
        out[n++]=(char)(0x80u|((cp>>12)&0x3Fu));
        out[n++]=(char)(0x80u|((cp>>6)&0x3Fu));
        out[n++]=(char)(0x80u|(cp&0x3Fu));
    }
    *n_io=n;
    return 1;
}
static int nsp_json_decode_char_ex(const char **cursor,char out_utf8[5],size_t *out_len,int allow_nul) {
    const char *p=*cursor;
    unsigned char ch=(unsigned char)*p;
    if(ch<0x20)return 0;
    if(ch!='\\'){
        out_utf8[0]=(char)ch;
        *out_len=1;
        *cursor=p+1;
        return 1;
    }
    p++;
    char esc=*p;
    if(!esc)return 0;
    char decoded=0;
    switch(esc){
        case '"': decoded='"'; p++; break;
        case '\\': decoded='\\'; p++; break;
        case '/': decoded='/'; p++; break;
        case 'b': decoded='\b'; p++; break;
        case 'f': decoded='\f'; p++; break;
        case 'n': decoded='\n'; p++; break;
        case 'r': decoded='\r'; p++; break;
        case 't': decoded='\t'; p++; break;
        case 'u': {
            int d0=nsp_hex_val(p[1]);
            if(d0<0)return 0;
            int d1=nsp_hex_val(p[2]);
            if(d1<0)return 0;
            int d2=nsp_hex_val(p[3]);
            if(d2<0)return 0;
            int d3=nsp_hex_val(p[4]);
            if(d3<0)return 0;
            uint32_t cp=((uint32_t)d0<<12)|((uint32_t)d1<<8)|((uint32_t)d2<<4)|(uint32_t)d3;
            p+=5;
            if(cp>=0xD800u && cp<=0xDBFFu){
                if(p[0]!='\\' || p[1]!='u')return 0;
                int l0=nsp_hex_val(p[2]);
                if(l0<0)return 0;
                int l1=nsp_hex_val(p[3]);
                if(l1<0)return 0;
                int l2=nsp_hex_val(p[4]);
                if(l2<0)return 0;
                int l3=nsp_hex_val(p[5]);
                if(l3<0)return 0;
                uint32_t lo=((uint32_t)l0<<12)|((uint32_t)l1<<8)|((uint32_t)l2<<4)|(uint32_t)l3;
                if(lo<0xDC00u || lo>0xDFFFu)return 0;
                cp=0x10000u+((cp-0xD800u)<<10)+(lo-0xDC00u);
                p+=6;
            }
            size_t n=0;
            if(!nsp_append_utf8_ex(out_utf8,5,&n,cp,allow_nul))return 0;
            *out_len=n;
            *cursor=p;
            return 1;
        }
        default:
            return 0;
    }
    out_utf8[0]=decoded;
    *out_len=1;
    *cursor=p;
    return 1;
}
static int nsp_json_match_key(const char *p,const char *key,size_t key_len,int *matched_out) {
    if(!p || *p!='"' || !matched_out)return 0;
    p++;
    size_t pos=0;
    int eq=1;
    while(*p && *p!='"'){
        char utf8[5];
        size_t ulen=0;
        if(!nsp_json_decode_char_ex(&p,utf8,&ulen,1))return 0;
        if(eq){
            if(pos+ulen<=key_len && !memcmp(key+pos,utf8,ulen))pos+=ulen;
            else eq=0;
        }
    }
    if(*p!='"')return 0;
    *matched_out=(eq && pos==key_len);
    return 1;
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
            const char *end=nsp_json_skip_string(p);
            if(!end)return NULL;
            const char *after=nsp_json_skip_ws(end);
            if(depth==1 && *after==':'){
                int key_match=0;
                if(!nsp_json_match_key(p,key,key_len,&key_match))return NULL;
                p=nsp_json_skip_ws(after+1);
                if(key_match)return p;
                continue;
            }
            p=after;
            continue;
        }
        p++;
    }
    return NULL;
}
static int nsp_str_has_non_ws(const char *s) {
    if(!s)return 0;
    while(*s){
        if(*s!=' ' && *s!='\t' && *s!='\r' && *s!='\n')return 1;
        s++;
    }
    return 0;
}
static int nsp_json_find_string(const char *json,const char *key,char *out,size_t out_cap) {
    if(!out || out_cap<2)return 0;
    const char *p=nsp_json_find_value(json,key);
    if(!p || *p!='"')return 0;
    p++;
    size_t n=0;
    while(*p && *p!='"'){
        char utf8[5];
        size_t ulen=0;
        if(!nsp_json_decode_char_ex(&p,utf8,&ulen,0))return 0;
        if(n+ulen>=out_cap)return 0;
        memcpy(out+n,utf8,ulen);
        n+=ulen;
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
static const char *nsp_json_skip_ws_end(const char *p,const char *end) {
    while(p<end && (*p==' ' || *p=='\t' || *p=='\r' || *p=='\n'))p++;
    return p;
}
static int nsp_json_decode_char_end(const char **cursor,const char *end,char out_utf8[5],size_t *out_len) {
    const char *p=*cursor;
    if(p>=end)return 0;
    unsigned char ch=(unsigned char)*p;
    if(ch<0x20)return 0;
    if(ch!='\\'){
        out_utf8[0]=(char)ch;
        *out_len=1;
        *cursor=p+1;
        return 1;
    }
    p++;
    if(p>=end)return 0;
    char esc=*p;
    char decoded=0;
    switch(esc){
        case '"': decoded='"'; p++; break;
        case '\\': decoded='\\'; p++; break;
        case '/': decoded='/'; p++; break;
        case 'b': decoded='\b'; p++; break;
        case 'f': decoded='\f'; p++; break;
        case 'n': decoded='\n'; p++; break;
        case 'r': decoded='\r'; p++; break;
        case 't': decoded='\t'; p++; break;
        case 'u': {
            if((size_t)(end-p)<5)return 0;
            int d0=nsp_hex_val(p[1]);
            int d1=nsp_hex_val(p[2]);
            int d2=nsp_hex_val(p[3]);
            int d3=nsp_hex_val(p[4]);
            if(d0<0 || d1<0 || d2<0 || d3<0)return 0;
            uint32_t cp=((uint32_t)d0<<12)|((uint32_t)d1<<8)|((uint32_t)d2<<4)|(uint32_t)d3;
            p+=5;
            if(cp>=0xD800u && cp<=0xDBFFu){
                if((size_t)(end-p)<6 || p[0]!='\\' || p[1]!='u')return 0;
                int l0=nsp_hex_val(p[2]);
                int l1=nsp_hex_val(p[3]);
                int l2=nsp_hex_val(p[4]);
                int l3=nsp_hex_val(p[5]);
                if(l0<0 || l1<0 || l2<0 || l3<0)return 0;
                uint32_t lo=((uint32_t)l0<<12)|((uint32_t)l1<<8)|((uint32_t)l2<<4)|(uint32_t)l3;
                if(lo<0xDC00u || lo>0xDFFFu)return 0;
                cp=0x10000u+((cp-0xD800u)<<10)+(lo-0xDC00u);
                p+=6;
            }
            size_t n=0;
            if(!nsp_append_utf8_ex(out_utf8,5,&n,cp,1))return 0;
            *out_len=n;
            *cursor=p;
            return 1;
        }
        default:
            return 0;
    }
    out_utf8[0]=decoded;
    *out_len=1;
    *cursor=p;
    return 1;
}
static int nsp_json_decode_string_alloc(const char **cursor,const char *end,char **out_buf,size_t *out_len) {
    const char *p=*cursor;
    if(p>=end || *p!='"')return 0;
    p++;
    size_t cap=32,len=0;
    char *buf=(char *)malloc(cap);
    if(!buf)return 0;
    while(p<end){
        if(*p=='"'){
            *cursor=p+1;
            *out_buf=buf;
            *out_len=len;
            return 1;
        }
        char utf8[5];
        size_t ulen=0;
        if(!nsp_json_decode_char_end(&p,end,utf8,&ulen)){free(buf);return 0;}
        if(len+ulen>cap){
            size_t next_cap=cap*2u;
            while(next_cap<len+ulen){
                if(next_cap>SIZE_MAX/2u){free(buf);return 0;}
                next_cap*=2u;
            }
            char *next=(char *)realloc(buf,next_cap);
            if(!next){free(buf);return 0;}
            buf=next;
            cap=next_cap;
        }
        memcpy(buf+len,utf8,ulen);
        len+=ulen;
    }
    free(buf);
    return 0;
}
static int nsp_json_validate_string(const char **cursor,const char *end) {
    const char *p=*cursor;
    if(p>=end || *p!='"')return 0;
    p++;
    while(p<end){
        if(*p=='"'){*cursor=p+1;return 1;}
        char utf8[5];
        size_t ulen=0;
        if(!nsp_json_decode_char_end(&p,end,utf8,&ulen))return 0;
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
static uint64_t nsp_fnv1a_64(const char *data,size_t len) {
    uint64_t h=14695981039346656037ULL;
    for(size_t i=0;i<len;i++){
        h^=(unsigned char)data[i];
        h*=1099511628211ULL;
    }
    return h;
}
typedef struct {
    char *data;
    size_t len;
    uint64_t hash;
} NspJsonKeySlot;
static int nsp_json_key_table_insert(NspJsonKeySlot **slots_io,size_t *cap_io,size_t *count_io,char *kdata,size_t klen) {
    size_t cap=*cap_io,count=*count_io;
    NspJsonKeySlot *slots=*slots_io;
    if(cap==0 || (count+1u)*4u>cap*3u){
        size_t next_cap=cap?cap*2u:16u;
        if(next_cap<cap || next_cap>SIZE_MAX/sizeof(NspJsonKeySlot))return -1;
        NspJsonKeySlot *next=(NspJsonKeySlot *)calloc(next_cap,sizeof(NspJsonKeySlot));
        if(!next)return -1;
        size_t mask=next_cap-1u;
        for(size_t i=0;i<cap;i++){
            if(!slots[i].data)continue;
            size_t idx=(size_t)(slots[i].hash&mask);
            while(next[idx].data)idx=(idx+1u)&mask;
            next[idx]=slots[i];
        }
        free(slots);
        slots=next;
        cap=next_cap;
        *slots_io=slots;
        *cap_io=cap;
    }
    uint64_t h=nsp_fnv1a_64(kdata,klen);
    size_t mask=cap-1u;
    size_t idx=(size_t)(h&mask);
    while(slots[idx].data){
        if(slots[idx].hash==h && slots[idx].len==klen && (klen==0 || !memcmp(slots[idx].data,kdata,klen)))return 0;
        idx=(idx+1u)&mask;
    }
    slots[idx].data=kdata;
    slots[idx].len=klen;
    slots[idx].hash=h;
    *count_io=count+1u;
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
        NspJsonKeySlot *slots=NULL;
        size_t key_count=0,key_cap=0;
        int ok=0;
        for(;;){
            char *kdata=NULL;
            size_t klen=0;
            if(!nsp_json_decode_string_alloc(&p,end,&kdata,&klen))break;
            int ins=nsp_json_key_table_insert(&slots,&key_cap,&key_count,kdata,klen);
            if(ins<=0){free(kdata);break;}
            p=nsp_json_skip_ws_end(p,end);
            if(p>=end || *p!=':')break;
            p++;
            if(!nsp_json_validate_value(&p,end,depth+1))break;
            p=nsp_json_skip_ws_end(p,end);
            if(p>=end)break;
            if(*p=='}'){*cursor=p+1;ok=1;break;}
            if(*p!=',')break;
            p=nsp_json_skip_ws_end(p+1,end);
        }
        for(size_t i=0;i<key_cap;i++)free(slots[i].data);
        free(slots);
        return ok;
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
    if(!body || len<2 || memchr(body,'\0',len)!=NULL)return 0;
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
static int nsp_spatial_observation(const char *body) {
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
    int active=!strcmp(format,"WindowsSonic") || !strcmp(format,"DolbyAtmosForHeadphones") || !strcmp(format,"DTSHeadphoneX") ||
        !strcmp(format,"DolbyAtmosForSpeakers") || !strcmp(format,"DolbyAtmosForHomeTheater") ||
        !strcmp(format,"DTSXUltra") || !strcmp(format,"DTSXForHomeTheater");
    if((!active && strcmp(format,"off")) || risk!=(active && shared))return NSP_SPATIAL_MISSING;
    return risk?NSP_SPATIAL_WARNING:NSP_SPATIAL_CLEAR;
}
static int nsp_playback_json_output_ready(const char *json,size_t len) {
    if(json && len>=3 && (unsigned char)json[0]==0xEF && (unsigned char)json[1]==0xBB && (unsigned char)json[2]==0xBF){
        json+=3;
        len-=3;
    }
    if(!nsp_json_validate_object(json,len))return 0;
    char backend[32]="asio";
    const char *backend_val=nsp_json_find_value(json,"outputBackend");
    if(backend_val){
        if(!nsp_json_find_string(json,"outputBackend",backend,sizeof(backend)))return 0;
    }
    if(!strcmp(backend,"asio")){
        char driver[4096];
        if(!nsp_json_find_string(json,"driver",driver,sizeof(driver)))return 0;
        return !strncmp(driver,"asio:",5) && nsp_str_has_non_ws(driver+5);
    }
    if(!strcmp(backend,"wasapi")){
        const char *wasapi_val=nsp_json_find_value(json,"wasapi");
        if(!wasapi_val || *wasapi_val!='{')return 0;
        char endpoint_id[512];
        return nsp_json_find_string(wasapi_val,"endpointId",endpoint_id,sizeof(endpoint_id)) &&
               nsp_str_has_non_ws(endpoint_id);
    }
    if(!strcmp(backend,"aoip")){
        const char *aoip_val=nsp_json_find_value(json,"aoip");
        if(!aoip_val || *aoip_val!='{')return 0;
        char interface_ip[128],mac[64];
        return nsp_json_find_string(aoip_val,"interfaceIp",interface_ip,sizeof(interface_ip)) &&
               nsp_str_has_non_ws(interface_ip) &&
               nsp_json_find_string(aoip_val,"mac",mac,sizeof(mac)) &&
               nsp_str_has_non_ws(mac);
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
#ifdef _WIN32
#include "nsp_playback.h"
static LONG nsp_requested;
static LONG nsp_ui_locked;
static LONG nsp_ui_command_lock;
static LONG nsp_next_mode=-1;
static HANDLE nsp_emergency_process;
static HANDLE nsp_pending_control;
static void nsp_latch_ui_command_lock(void) {
    if(InterlockedExchange(&nsp_ui_locked,1)==0)
        InterlockedExchange(&nsp_ui_command_lock,1);
}
static void nsp_set_ui_lock_persistent(int locked) {
    InterlockedExchange(&nsp_ui_command_lock,0);
    InterlockedExchange(&nsp_ui_locked,locked?1:0);
}
static int nsp_has_pending_control(void) {
    if(!nsp_pending_control)return 0;
    if(WaitForSingleObject(nsp_pending_control,0)==WAIT_TIMEOUT)return 1;
    CloseHandle(nsp_pending_control);nsp_pending_control=NULL;
    return 0;
}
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
/* Worker only. The command-line fallback has no live endpoint observation. */
static int nsp_spatial_output=NSP_SPATIAL_MISSING;
static int nsp_status_http(void) {
    wchar_t runtime_path[MAX_PATH];
    if(!nsp_runtime_merula_path(L"runtime.json",runtime_path,MAX_PATH))return NSP_UNKNOWN;
    char runtime_buf[4096];
    DWORD bytes_read=0;
    if(!nsp_read_file_no_reparse(runtime_path,runtime_buf,sizeof(runtime_buf),&bytes_read))return NSP_UNKNOWN;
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
                size_t cap=16384u;
                const size_t max_cap=262144u;
                char *response=(char *)malloc(cap);
                size_t total=0;
                int eof_seen=0;
                if(response){
                    for(;;){
                        if(total>=cap-1u){
                            if(cap>=max_cap){eof_seen=0;break;}
                            size_t next_cap=cap*2u;
                            if(next_cap>max_cap)next_cap=max_cap;
                            char *grown=(char *)realloc(response,next_cap);
                            if(!grown){eof_seen=0;break;}
                            response=grown;
                            cap=next_cap;
                        }
                        NSP_FdSet rfds;rfds.fd_count=1;rfds.fd_array[0]=sock;
                        NSP_TimeVal tv={2,0};
                        int ready=pSelect(0,&rfds,NULL,NULL,&tv);
                        if(ready<=0){eof_seen=0;break;}
                        int n=pRecv(sock,response+total,(int)(cap-1u-total),0);
                        if(n<0){eof_seen=0;break;}
                        if(n==0){eof_seen=1;break;}
                        total+=(size_t)n;
                    }
                    if(eof_seen && total>0){
                        response[total]=0;
                        const char *body=NULL;
                        size_t body_len=0;
                        if(nsp_http_status_ok_body(response,total,&body,&body_len)){
                            FILETIME ft;GetSystemTimeAsFileTime(&ft);
                            ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
                            uint64_t seconds=now.QuadPart/10000000ULL-11644473600ULL;
                            result=nsp_map_status_response(body,body_len,seconds);
                            if(result==NSP_RUNNING)nsp_spatial_output=nsp_spatial_observation(body);
                            if(result==NSP_UNKNOWN){
                                char cat[64];
                                if(nsp_extract_fault_category(body,cat,sizeof(cat)))nsp_record_fault_category_ascii(cat);
                            } else if(result==NSP_RUNNING || result==NSP_STOPPED){
                                nsp_clear_fault_category();
                            }
                        }
                    }
                    free(response);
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
    wchar_t program[MAX_PATH],command[4096],marker[MAX_PATH],request_id[80];
    if(!nsp_verified_program(program)){nsp_record_fault_category_ascii("installation_incomplete");return 20;}
    if(!nsp_runtime_merula_path(L"hook-status.ini",marker,MAX_PATH)){nsp_record_fault_category_ascii("installation_incomplete");return 20;}
    char request_id_utf8[80];
    snprintf(request_id_utf8,sizeof(request_id_utf8),"%lu-%llu",(unsigned long)GetCurrentProcessId(),(unsigned long long)GetTickCount64());
    swprintf(request_id,80,L"%hs",request_id_utf8);
    swprintf(command,4096,L"\"%ls\" %ls --owner-pid %lu --endpoint \"%ls\" --request-id %ls",program,action,GetCurrentProcessId(),profiles[0].endpoint,request_id);
    if(!nsp_append_runtime_home(command,4096)){nsp_record_fault_category_ascii("installation_incomplete");return 20;}
    if(!wcscmp(action,L"start")){
        wchar_t format[80];GetPrivateProfileStringW(L"NSP",L"FrontendFormat",L"WindowsSonic",format,80,ini);
        if(wcschr(format,L'"') || wcschr(format,L' ')){nsp_record_fault_category_ascii("config_invalid");return NSP_UNKNOWN;}
        size_t used=wcslen(command);swprintf(command+used,4096-used,L" --spatial-format %ls",format);
    }
    if((!wcscmp(action,L"start") || !wcscmp(action,L"preflight")) &&
       !nsp_append_playback(command,4096,ini)){nsp_record_fault_category_ascii("config_invalid");return NSP_UNKNOWN;}
    wchar_t telemetry_python[MAX_PATH],verified_python[MAX_PATH];
    GetPrivateProfileStringW(L"NSP",L"Python",L"",telemetry_python,MAX_PATH,ini);
    if(telemetry_python[0]){
        NSP_TrustResult py_trust=nsp_verify_trusted_file_status_w(telemetry_python,verified_python,MAX_PATH);
        if(py_trust!=NSP_TRUST_OK){
            DWORD err=GetLastError();
            log_line(py_trust==NSP_TRUST_UNTRUSTED_ACL?L"Sonic Merula rejected untrusted [NSP] Python":L"Sonic Merula rejected invalid [NSP] Python path",
                     py_trust==NSP_TRUST_UNTRUSTED_ACL?E_ACCESSDENIED:(err?HRESULT_FROM_WIN32(err):E_INVALIDARG));
            nsp_record_fault_category_ascii("config_invalid");
            return 20;
        }
        size_t used=wcslen(command);
        if(used+wcslen(verified_python)+12>=4096){nsp_record_fault_category_ascii("config_invalid");return 20;}
        swprintf(command+used,4096-used,L" --python \"%ls\"",verified_python);
    } else if(nsp_process_is_elevated() && !wcscmp(action,L"start")){
        log_line(L"Sonic Merula start rejected: [NSP] Python must be configured when elevated",E_ACCESSDENIED);
        nsp_record_fault_category_ascii("config_invalid");
        return 20;
    }
    STARTUPINFOW startup={.cb=sizeof(startup)};PROCESS_INFORMATION child={0};
    if(!CreateProcessW(program,command,NULL,NULL,FALSE,CREATE_NO_WINDOW,NULL,NULL,&startup,&child)){
        DWORD err=GetLastError();
        log_line(L"Sonic Merula control process launch failed",err?HRESULT_FROM_WIN32(err):E_FAIL);
        nsp_record_fault_category_ascii("launch_failed");
        return 20;
    }
    DWORD wait=WaitForSingleObject(child.hProcess,45000),code=20;
    if(wait==WAIT_OBJECT_0)GetExitCodeProcess(child.hProcess,&code);
    CloseHandle(child.hThread);
    if(wait!=WAIT_OBJECT_0){
        nsp_pending_control=child.hProcess;
        nsp_record_fault_category_ascii((!wcscmp(action,L"stop") || !wcscmp(action,L"emergency-stop") || !wcscmp(action,L"shutdown"))?"stop_timeout":"launch_failed");
        return 20;
    }
    CloseHandle(child.hProcess);
    char marker_buf[2048];
    DWORD marker_read=0;
    if(!nsp_read_file_no_reparse(marker,marker_buf,sizeof(marker_buf),&marker_read)){nsp_record_fault_category_ascii("launch_failed");return 20;}
    int disk=20;
    uint64_t checked=0;
    char reply_id[80];
    if(!nsp_parse_hook_status_ini(marker_buf,&disk,&checked,reply_id,sizeof(reply_id))){nsp_record_fault_category_ascii("launch_failed");return 20;}
    if(strcmp(request_id_utf8,reply_id)){nsp_record_fault_category_ascii("launch_failed");return 20;}
    FILETIME ft;GetSystemTimeAsFileTime(&ft);ULARGE_INTEGER now;now.LowPart=ft.dwLowDateTime;now.HighPart=ft.dwHighDateTime;
    uint64_t seconds=now.QuadPart/10000000ULL-11644473600ULL;
    if(seconds<checked || seconds-checked>5ULL || disk!=(int)code){nsp_record_fault_category_ascii("launch_failed");return 20;}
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
    int has_pending=nsp_has_pending_control();
    wchar_t program[MAX_PATH];
    if(!nsp_program(program))return NSP_UNKNOWN;
    if(nsp_idle_without_session(locked))return NSP_STOPPED;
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
