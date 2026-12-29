// Windows x64 lock-free MPSC binary ring v2 transport. Audio capture never waits for space.
// Slot ownership transitions: 0=FREE -> 2=WRITING -> 1=READY | 3=SKIPPED -> 0=FREE.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <sddl.h>
#include <stdint.h>
#include <string.h>
#include "NspRingV2.h"
#define API __declspec(dllexport)
#define CAP NSP_RING_SLOTS
#define PAYLOAD NSP_RING_PAYLOAD
#define MAGIC NSP_RING_MAGIC
typedef NspRingSlot Slot;
typedef NspRing Ring;
typedef struct { HANDLE mapping,event; Ring *ring; uint32_t next; } Link;
static DWORD open_error;
API uint32_t nsp_link_open_error(void){return open_error;}
API void nsp_link_close(Link *p) {
 if(!p)return;if(p->ring)UnmapViewOfFile(p->ring);if(p->event)CloseHandle(p->event);if(p->mapping)CloseHandle(p->mapping);HeapFree(GetProcessHeap(),0,p);
}
API Link *nsp_link_open(const wchar_t *name,const wchar_t *event_name,int create) {
 open_error=0;
 Link *p=HeapAlloc(GetProcessHeap(),HEAP_ZERO_MEMORY,sizeof(Link));if(!p)return NULL;
 PSECURITY_DESCRIPTOR sd=NULL; SECURITY_ATTRIBUTES sa={sizeof(sa),NULL,FALSE};
 if(create) {
  // Explicit creator SID, SYSTEM and LocalService; never Everyone.
  HANDLE token=NULL;BYTE user[256];DWORD needed=0;LPWSTR sid=NULL;wchar_t acl[256];
  if(!OpenProcessToken(GetCurrentProcess(),TOKEN_QUERY,&token))goto fail;
  BOOL ok=GetTokenInformation(token,TokenUser,user,sizeof(user),&needed);CloseHandle(token);if(!ok)goto fail;
  if(!ConvertSidToStringSidW(((TOKEN_USER*)user)->User.Sid,&sid))goto fail;
  if(lstrlenW(sid)>180){LocalFree(sid);goto fail;}
  lstrcpyW(acl,L"D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;");lstrcatW(acl,sid);lstrcatW(acl,L")");LocalFree(sid);
  if(!ConvertStringSecurityDescriptorToSecurityDescriptorW(acl,SDDL_REVISION_1,&sd,NULL))goto fail;
  sa.lpSecurityDescriptor=sd;
  p->mapping=CreateFileMappingW(INVALID_HANDLE_VALUE,&sa,PAGE_READWRITE,0,sizeof(Ring),name);
  if(!p->mapping || GetLastError()==ERROR_ALREADY_EXISTS)goto fail;
  p->event=CreateEventW(&sa,FALSE,FALSE,event_name);
  if(!p->event || GetLastError()==ERROR_ALREADY_EXISTS)goto fail;
 } else {
  p->mapping=OpenFileMappingW(FILE_MAP_READ|FILE_MAP_WRITE,FALSE,name);
  if(!p->mapping){open_error=GetLastError();goto fail;}
  p->event=OpenEventW(EVENT_MODIFY_STATE|SYNCHRONIZE,FALSE,event_name);
 }
 if(sd){LocalFree(sd);sd=NULL;}
 if(!p->mapping||!p->event)goto fail;
 p->ring=MapViewOfFile(p->mapping,FILE_MAP_READ|FILE_MAP_WRITE,0,0,sizeof(Ring));if(!p->ring)goto fail;
 if(create){memset(p->ring,0,sizeof(Ring));p->ring->version=NSP_RING_VERSION;p->ring->capacity=CAP;p->ring->slot_bytes=sizeof(Slot);p->ring->magic=MAGIC;}
 if(p->ring->magic!=MAGIC||p->ring->version!=NSP_RING_VERSION||p->ring->capacity!=CAP||p->ring->slot_bytes!=sizeof(Slot)){open_error=ERROR_REVISION_MISMATCH;goto fail;}
 return p;
fail: if(!open_error)open_error=GetLastError();if(sd)LocalFree(sd);nsp_link_close(p);return NULL;
}
API int nsp_link_reserve(Link *p,NspPacketHeader **header_out,void **data_out,uint32_t *slot_out) {
 if(!p||!header_out||!data_out||!slot_out)return -1;
 Ring *r=p->ring;
 for(;;) {
  uint32_t w=(uint32_t)InterlockedCompareExchange(&r->write_index,0,0);
  uint32_t rd=(uint32_t)InterlockedCompareExchange(&r->read_index,0,0);
  if((uint32_t)(w-rd)>=CAP)return -2;
  if(InterlockedCompareExchange(&r->write_index,(LONG)(w+1),(LONG)w)==(LONG)w) {
   uint32_t idx=w%CAP;
   Slot *s=&r->slots[idx];
   InterlockedExchange(&s->ready,NSP_SLOT_WRITING);
   *header_out=&s->header;
   *data_out=s->data;
   *slot_out=idx;
   return 0;
  }
  YieldProcessor();
 }
}
API int nsp_link_commit(Link *p,uint32_t slot,uint32_t nd) {
 if(!p||slot>=CAP||!nd||nd>PAYLOAD)return -1;
 Slot *s=&p->ring->slots[slot];
 s->nd=nd;
 InterlockedExchange(&s->ready,NSP_SLOT_READY);
 if(InterlockedCompareExchange(&p->ring->consumer_waiting,0,0)!=0) {
  return SetEvent(p->event)?0:-3;
 }
 return 0;
}
API int nsp_link_abort(Link *p,uint32_t slot) {
 if(!p||slot>=CAP)return -1;
 Slot *s=&p->ring->slots[slot];
 s->nd=0;
 InterlockedExchange(&s->ready,NSP_SLOT_SKIPPED);
 if(InterlockedCompareExchange(&p->ring->consumer_waiting,0,0)!=0) {
  return SetEvent(p->event)?0:-3;
 }
 return 0;
}
API int nsp_link_send(Link *p,const char *header,uint32_t nh,const void *data,uint32_t nd) {
 if(!p||!header||!data||nh!=sizeof(NspPacketHeader)||!nd||nd>PAYLOAD)return -1;
 NspPacketHeader *hdr=NULL;void *dst=NULL;uint32_t slot=0;
 int rc=nsp_link_reserve(p,&hdr,&dst,&slot);
 if(rc!=0)return rc;
 memcpy(hdr,header,sizeof(NspPacketHeader));
 memcpy(dst,data,nd);
 return nsp_link_commit(p,slot,nd);
}
API int nsp_link_read(Link *p,char *header,uint32_t hc,void *data,uint32_t dc,uint32_t *sizes) {
 if(!p||!header||!data||!sizes)return -1;
 Ring *r=p->ring;
 for(;;) {
  uint32_t idx=p->next%CAP;
  Slot *s=&r->slots[idx];
  LONG st=InterlockedCompareExchange(&s->ready,0,0);
  if(st==NSP_SLOT_SKIPPED) {
   InterlockedExchange(&s->ready,NSP_SLOT_FREE);
   p->next++;
   InterlockedExchange(&r->read_index,(LONG)p->next);
   continue;
  }
  if(st!=NSP_SLOT_READY)return 0;
  if(hc<sizeof(NspPacketHeader)||!s->nd||s->nd>dc||s->nd>PAYLOAD)return -2;
  memcpy(header,&s->header,sizeof(NspPacketHeader));
  memcpy(data,s->data,s->nd);
  sizes[0]=(uint32_t)sizeof(NspPacketHeader);
  sizes[1]=s->nd;
  InterlockedExchange(&s->ready,NSP_SLOT_FREE);
  p->next++;
  InterlockedExchange(&r->read_index,(LONG)p->next);
  return 1;
 }
}
API int nsp_link_wait(Link *p,uint32_t timeout) {
 if(!p)return -1;
 Ring *r=p->ring;
 InterlockedExchange(&r->consumer_waiting,1);
 LONG st=InterlockedCompareExchange(&r->slots[p->next%CAP].ready,0,0);
 if(st==NSP_SLOT_READY||st==NSP_SLOT_SKIPPED) {
  InterlockedExchange(&r->consumer_waiting,0);
  return 1;
 }
 DWORD res=WaitForSingleObject(p->event,timeout);
 InterlockedExchange(&r->consumer_waiting,0);
 return res==WAIT_OBJECT_0?1:(res==WAIT_TIMEOUT?0:-1);
}
API int nsp_link_wake(Link *p) { return p&&SetEvent(p->event); }
