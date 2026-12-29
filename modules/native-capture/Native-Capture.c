// Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
// Windows x64 direct lock-free capture into binary ring v2.
// Every struct offset and vtable identity comes from NspCaptureLayout; this
// file carries no build-specific constant.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "NspCaptureLayout.h"
#include "NspRingV2.h"
#define API __declspec(dllexport)
#define CAP NSP_RING_SLOTS
#define SOURCE_LIMIT 32
#ifdef NSP_PHASE_PROBE
#define PHASE_SAMPLES 12
#endif
#define OBJECTS NSP_RING_OBJECTS
#define BYTES NSP_RING_PAYLOAD
#define BLOCK_UNRESOLVED (-2147483647-1)
typedef int (*LinkReserve)(void*,NspPacketHeader**,void**,uint32_t*);
typedef int (*LinkCommit)(void*,uint32_t,uint32_t);
typedef int (*LinkAbort)(void*,uint32_t);
typedef struct {
 NspCaptureLayout layout;uintptr_t vt[NSP_LAYOUT_VTABLES];volatile LONG blockOffset;
 LinkReserve reserve;LinkCommit commit;LinkAbort abort;void *link;
 volatile LONG stopping,concurrent,faults,send_errors;
 volatile LONG64 backpressure_drops;
 volatile LONG64 hits,copies,total,budget_rejected,dropped,invalid,vt_miss,block_locate_miss,sent;
 uint64_t budget;
 volatile LONG thread_count,tids[16];
 volatile LONG64 blocks[SOURCE_LIMIT],sequences[SOURCE_LIMIT];
 volatile LONG block_count;
#ifdef NSP_PHASE_PROBE
 volatile LONG64 phase_origin;
 uint32_t phase_us[SOURCE_LIMIT][PHASE_SAMPLES];
 volatile LONG phase_count[SOURCE_LIMIT];
#endif
 LARGE_INTEGER hz;
 volatile LONG64 histogram[50001],callback_count,callback_sum,callback_max;
} Capture;
typedef struct {
 int has_slot;
 uint32_t ring_slot;
 uint64_t reserved_bytes;
} CaptureAttempt;
static uint64_t ns(Capture *c){LARGE_INTEGER q;QueryPerformanceCounter(&q);return (uint64_t)(q.QuadPart/c->hz.QuadPart)*1000000000ULL+(uint64_t)(q.QuadPart%c->hz.QuadPart)*1000000000ULL/(uint64_t)c->hz.QuadPart;}
static LONG acquire(volatile LONG *p){return InterlockedCompareExchange(p,0,0);}
static LONG64 acquire64(volatile LONG64 *p){return InterlockedCompareExchange64(p,0,0);}
static void atomic_max64(volatile LONG64 *dst,LONG64 val){
 LONG64 cur=acquire64(dst);
 while(val>cur){
  LONG64 prev=InterlockedCompareExchange64(dst,val,cur);
  if(prev==cur)break;
  cur=prev;
 }
}
#ifndef NSP_PHASE_PROBE
static int try_reserve_budget(Capture *c,uint64_t bytes){
 for(;;){
  LONG64 cur=acquire64(&c->total);
  if((uint64_t)cur+bytes>c->budget)return 0;
  if(InterlockedCompareExchange64(&c->total,cur+(LONG64)bytes,cur)==cur)return 1;
 }
}
static uint32_t find_source_slot(Capture *c,uintptr_t block){
 for(uint32_t i=0;i<SOURCE_LIMIT;i++){
  LONG64 cur=acquire64(&c->blocks[i]);
  if(cur==0)break;
  if((uintptr_t)cur==block)return i;
 }
 return SOURCE_LIMIT;
}
#endif
static uint32_t find_or_register_source_slot(Capture *c,uintptr_t block){
 for(uint32_t i=0;i<SOURCE_LIMIT;i++){
  LONG64 cur=acquire64(&c->blocks[i]);
  if((uintptr_t)cur==block)return i;
  if(cur==0){
   if(InterlockedCompareExchange64(&c->blocks[i],(LONG64)block,0)==0){
    InterlockedIncrement(&c->block_count);
    return i;
   }
   if((uintptr_t)acquire64(&c->blocks[i])==block)return i;
  }
 }
 return SOURCE_LIMIT;
}
#ifndef NSP_PHASE_PROBE
static void record_tid(Capture *c,uint32_t tid){
 for(uint32_t i=0;i<16;i++){
  LONG cur=acquire(&c->tids[i]);
  if((uint32_t)cur==tid)return;
  if(cur==0){
   if(InterlockedCompareExchange(&c->tids[i],(LONG)tid,0)==0){
    InterlockedIncrement(&c->thread_count);
    return;
   }
   if((uint32_t)acquire(&c->tids[i])==tid)return;
  }
 }
}
#endif
/* Locate the vtable-bearing block once per session by scanning a bounded window
   around the endpoint object. No build constant, no memory scanning elsewhere. */
static int32_t locate_block(Capture *c,uint8_t *endpoint){
 for(int32_t off=c->layout.blockSearchStart;off<=c->layout.blockSearchEnd;off+=(int32_t)c->layout.blockSearchStep){
  uintptr_t value=*(uintptr_t*)(endpoint+off);
  for(uint32_t i=0;i<c->layout.vtableCount;i++)if(value==c->vt[i])return off;
 }
 return BLOCK_UNRESOLVED;
}
static void capture_inner(Capture *c,uint8_t *endpoint,uint64_t start,CaptureAttempt *attempt){
 int32_t off=(int32_t)acquire(&c->blockOffset);
 if(off==BLOCK_UNRESOLVED){
  int32_t found=locate_block(c,endpoint);
  if(found==BLOCK_UNRESOLVED){InterlockedIncrement64(&c->block_locate_miss);return;}
  InterlockedExchange(&c->blockOffset,found);
  off=found;
 }
 uint8_t *b=endpoint+off;
 uintptr_t vt=*(uintptr_t*)b;uint32_t i;int matched=0;
 for(i=0;i<c->layout.vtableCount;i++)if(vt==c->vt[i]){matched=1;break;}
 if(!matched){
  InterlockedIncrement64(&c->vt_miss);
  int32_t found=locate_block(c,endpoint);
  if(found==BLOCK_UNRESOLVED){InterlockedIncrement64(&c->block_locate_miss);return;}
  InterlockedExchange(&c->blockOffset,found);
  b=endpoint+found;
 }
 uint32_t count=*(uint32_t*)(b+c->layout.countOffset),index=*(uint32_t*)(b+c->layout.indexOffset);
 if(b[c->layout.flagOffset]!=1||count<1||count>OBJECTS||index>c->layout.maxBufferIndex){InterlockedIncrement64(&c->invalid);return;}
 uint8_t *desc=*(uint8_t**)(b+c->layout.descPtrOffset);
 if(!desc){InterlockedIncrement64(&c->invalid);return;}
 uint32_t stride=*(uint32_t*)(desc+c->layout.descStrideOffset);
 if(*(uint32_t*)(desc+c->layout.descPropSizeOffset)!=32||stride<4||stride>16384||stride%4){InterlockedIncrement64(&c->invalid);return;}
#ifdef NSP_PHASE_PROBE
 (void)attempt;
 if(count!=12)return;
 uint32_t lane=find_or_register_source_slot(c,(uintptr_t)b);
 if(lane==SOURCE_LIMIT){InterlockedIncrement64(&c->invalid);return;}
 LONG64 origin=acquire64(&c->phase_origin);
 if(origin==0){
  InterlockedCompareExchange64(&c->phase_origin,(LONG64)start,0);
  origin=acquire64(&c->phase_origin);
 }
 uint64_t delta_us=start>=(uint64_t)origin?(start-(uint64_t)origin)/1000:0;
 if(delta_us>=1000000 && delta_us<2000000){
  LONG sample_idx=InterlockedIncrement(&c->phase_count[lane])-1;
  if(sample_idx>=0 && sample_idx<PHASE_SAMPLES)c->phase_us[lane][sample_idx]=(uint32_t)delta_us;
  else InterlockedExchange(&c->phase_count[lane],PHASE_SAMPLES);
 }
 InterlockedIncrement64(&c->sequences[lane]);
 return;
#else
 uint8_t *props=*(uint8_t**)(desc+c->layout.propsBase+index*c->layout.propStride);
 uint8_t *pcm=*(uint8_t**)(desc+c->layout.pcmBase+index*c->layout.propStride);
 if(!props||!pcm){InterlockedIncrement64(&c->invalid);return;}
 uint32_t frames[OBJECTS];uint32_t bytes=count*32;uint32_t uniform=0;
 for(uint32_t k=0;k<count;k++){uint32_t f=*(uint32_t*)(props+k*32+c->layout.frameCountOffset);if(f>4096||f*4>stride){InterlockedIncrement64(&c->invalid);return;}frames[k]=f;if(k==0)uniform=f;else if(f!=uniform)uniform=0;bytes+=f*4;}
 if(!try_reserve_budget(c,bytes)){
  uint32_t slot=find_source_slot(c,(uintptr_t)b);
  if(slot<SOURCE_LIMIT)InterlockedIncrement64(&c->sequences[slot]);
  InterlockedIncrement64(&c->budget_rejected);
  return;
 }
 attempt->reserved_bytes=bytes;
 NspPacketHeader *hdr=NULL;void *dst_void=NULL;uint32_t ring_slot=0;
 int rrc=c->reserve(c->link,&hdr,&dst_void,&ring_slot);
 if(rrc!=0){
  InterlockedExchangeAdd64(&c->total,-(LONG64)bytes);
  attempt->reserved_bytes=0;
  if(rrc==-2){
   uint32_t slot=find_source_slot(c,(uintptr_t)b);
   if(slot<SOURCE_LIMIT)InterlockedIncrement64(&c->sequences[slot]);
   InterlockedIncrement64(&c->dropped);
  }else{
   InterlockedIncrement(&c->send_errors);
  }
  return;
 }
 attempt->has_slot=1;
 attempt->ring_slot=ring_slot;
 uint8_t *dst=(uint8_t*)dst_void;
 uint64_t capture_ns=ns(c);
 memcpy(dst,props,count*32);
 uint32_t offset=count*32;
 if(uniform&&uniform*4==stride){
  memcpy(dst+offset,pcm,(size_t)count*stride);
 }else{
  for(uint32_t k=0;k<count;k++){memcpy(dst+offset,pcm+k*stride,frames[k]*4);offset+=frames[k]*4;}
 }
 if(b[c->layout.flagOffset]!=1||*(uint32_t*)(b+c->layout.indexOffset)!=index){
  attempt->has_slot=0;
  if(c->abort(c->link,ring_slot)!=0)InterlockedIncrement(&c->send_errors);
  InterlockedExchangeAdd64(&c->total,-(LONG64)bytes);
  attempt->reserved_bytes=0;
  InterlockedIncrement64(&c->invalid);
  return;
 }
 uint32_t slot=find_or_register_source_slot(c,(uintptr_t)b);
 if(slot==SOURCE_LIMIT){
  attempt->has_slot=0;
  if(c->abort(c->link,ring_slot)!=0)InterlockedIncrement(&c->send_errors);
  InterlockedExchangeAdd64(&c->total,-(LONG64)bytes);
  attempt->reserved_bytes=0;
  InterlockedIncrement64(&c->invalid);
  return;
 }
 uint64_t done_ns=ns(c);
 if(done_ns<capture_ns)done_ns=capture_ns;
 uint32_t tid=GetCurrentThreadId();
 record_tid(c,tid);
 uint64_t seq=(uint64_t)(InterlockedIncrement64(&c->sequences[slot])-1);
 uint64_t ordinal=(uint64_t)(InterlockedIncrement64(&c->copies)-1);
 hdr->block=(uint64_t)(uintptr_t)b;
 hdr->sequence=seq;
 hdr->ordinal=ordinal;
 hdr->capture_qpc_ns=capture_ns;
 hdr->callback_start_qpc_ns=start;
 hdr->copy_done_qpc_ns=done_ns;
 hdr->buffer_index=index;
 hdr->count=count;
 hdr->stride=stride;
 hdr->thread_id=tid;
 hdr->frames_uniform=uniform;
 memcpy(hdr->frames,frames,count*sizeof(uint32_t));
 hdr->reserved0=0;
 uint64_t send_ns=ns(c);
 if(send_ns<done_ns)send_ns=done_ns;
 hdr->send_qpc_ns=send_ns;
 attempt->has_slot=0;
 attempt->reserved_bytes=0;
 int crc=c->commit(c->link,ring_slot,bytes);
 if(crc==0)InterlockedIncrement64(&c->sent);
 else InterlockedIncrement(&c->send_errors);
#endif
}
API void nsp_capture_packet(Capture *c,void *endpoint){
 if(!c||acquire(&c->stopping))return;
 uint64_t start=ns(c);
 InterlockedIncrement64(&c->hits);
 CaptureAttempt attempt={0,0,0};
 __try {capture_inner(c,(uint8_t*)endpoint,start,&attempt);} __except(EXCEPTION_EXECUTE_HANDLER){
  if(attempt.has_slot){
   if(c->abort(c->link,attempt.ring_slot)!=0)InterlockedIncrement(&c->send_errors);
   attempt.has_slot=0;
  }
  if(attempt.reserved_bytes){
   InterlockedExchangeAdd64(&c->total,-(LONG64)attempt.reserved_bytes);
   attempt.reserved_bytes=0;
  }
  InterlockedIncrement(&c->faults);
 }
 uint64_t elapsed=ns(c)-start;
 InterlockedIncrement64(&c->callback_count);
 InterlockedExchangeAdd64(&c->callback_sum,(LONG64)elapsed);
 atomic_max64(&c->callback_max,(LONG64)elapsed);
 uint64_t bin=elapsed/1000>50000?50000:elapsed/1000;
 InterlockedIncrement64(&c->histogram[bin]);
}
API Capture *nsp_capture_create(const NspCaptureLayout *layout,void *image_base,void *reserve,void *commit,void *abort_fn,void *link,uint64_t budget){
 if(!nsp_layout_usable(layout))return NULL;
#ifndef NSP_PHASE_PROBE
 if(!reserve||!commit||!abort_fn||!link)return NULL;
#endif
 Capture *c=HeapAlloc(GetProcessHeap(),HEAP_ZERO_MEMORY,sizeof(Capture));if(!c)return NULL;
 memcpy(&c->layout,layout,sizeof(*layout));
 for(uint32_t i=0;i<layout->vtableCount;i++)c->vt[i]=(uintptr_t)image_base+(uintptr_t)layout->vtableRva[i];
 c->blockOffset=BLOCK_UNRESOLVED;
 c->reserve=(LinkReserve)reserve;c->commit=(LinkCommit)commit;c->abort=(LinkAbort)abort_fn;
 c->link=link;c->budget=budget;QueryPerformanceFrequency(&c->hz);
 return c;
}
// Caller closes native callback gate and waits for active callbacks before stop.
API int nsp_capture_stop(Capture *c){if(!c)return -1;InterlockedExchange(&c->stopping,1);return 0;}
#ifndef NSP_PHASE_PROBE
static double percentile(Capture *c,unsigned q){
 uint64_t count=(uint64_t)acquire64(&c->callback_count);
 uint64_t total=0;
 for(int i=0;i<=50000;i++){total+=(uint64_t)acquire64(&c->histogram[i]);if(total*100>=count*q)return i/1000.0;}
 return 50;
}
#endif
API int nsp_capture_report(Capture *c,char *out,uint32_t cap){
 if(!c||!out||cap<8192)return -1;
 uint32_t bcount=(uint32_t)acquire(&c->block_count);
 if(bcount>SOURCE_LIMIT)bcount=SOURCE_LIMIT;
#ifdef NSP_PHASE_PROBE
 int used=snprintf(out,cap,"{\"diagnostic\":\"phase-only\",\"sent\":0,\"sendErrors\":0,\"hits\":%llu,\"invalidDescriptors\":%llu,\"faults\":%ld,\"concurrentRejected\":%ld,\"sources\":[",(unsigned long long)acquire64(&c->hits),(unsigned long long)acquire64(&c->invalid),(long)acquire(&c->faults),(long)acquire(&c->concurrent));
 for(uint32_t i=0;i<bcount;i++){
  uint32_t pcount=(uint32_t)acquire(&c->phase_count[i]);
  if(pcount>PHASE_SAMPLES)pcount=PHASE_SAMPLES;
  used+=snprintf(out+used,cap-(uint32_t)used,"%s{\"block\":\"0x%llx\",\"callbacks\":%llu,\"qpcOffsetUs\":[",i?",":"",(unsigned long long)acquire64(&c->blocks[i]),(unsigned long long)acquire64(&c->sequences[i]));
  for(uint32_t j=0;j<pcount;j++)
   used+=snprintf(out+used,cap-(uint32_t)used,"%s%u",j?",":"",c->phase_us[i][j]);
  used+=snprintf(out+used,cap-(uint32_t)used,"]}");
 }
 used+=snprintf(out+used,cap-(uint32_t)used,"]}");
 return used;
#else
 uint64_t cb_count=(uint64_t)acquire64(&c->callback_count);
 uint64_t cb_sum=(uint64_t)acquire64(&c->callback_sum);
 uint64_t cb_max=(uint64_t)acquire64(&c->callback_max);
 uint32_t tcount=(uint32_t)acquire(&c->thread_count);
 if(tcount>16)tcount=16;
 int n=snprintf(out,cap,"{\"hits\":%llu,\"copies\":%llu,\"sent\":%llu,\"queueDropped\":%llu,\"backpressureDrops\":%lld,\"queueHighWater\":%u,\"queueRemaining\":%u,\"totalBytes\":%llu,\"budgetRejected\":%llu,\"invalidDescriptors\":%llu,\"vtableMiss\":%llu,\"blockLocateMiss\":%llu,\"blockOffset\":%d,\"concurrentRejected\":%ld,\"faults\":%ld,\"sendErrors\":%ld,\"schedulerStats\":{\"backend\":\"direct-lock-free-v2\",\"threadId\":%lu,\"workerStopped\":true,\"notifications\":%llu},\"callbackMs\":{\"count\":%llu,\"mean\":%.9f,\"p50\":%.3f,\"p95\":%.3f,\"p99\":%.3f,\"max\":%.9f,\"overflow\":%llu},\"producerThreadIds\":[",(unsigned long long)acquire64(&c->hits),(unsigned long long)acquire64(&c->copies),(unsigned long long)acquire64(&c->sent),(unsigned long long)acquire64(&c->dropped),(long long)acquire64(&c->backpressure_drops),0u,0u,(unsigned long long)acquire64(&c->total),(unsigned long long)acquire64(&c->budget_rejected),(unsigned long long)acquire64(&c->invalid),(unsigned long long)acquire64(&c->vt_miss),(unsigned long long)acquire64(&c->block_locate_miss),(int)acquire(&c->blockOffset),(long)acquire(&c->concurrent),(long)acquire(&c->faults),(long)acquire(&c->send_errors),0UL,0ULL,(unsigned long long)cb_count,cb_count?(double)cb_sum/(double)cb_count/1e6:0.0,percentile(c,50),percentile(c,95),percentile(c,99),(double)cb_max/1e6,(unsigned long long)acquire64(&c->histogram[50000]));
 for(uint32_t i=0;i<tcount;i++)n+=snprintf(out+n,cap-(uint32_t)n,"%s%u",i?",":"",(unsigned)acquire(&c->tids[i]));
 n+=snprintf(out+n,cap-(uint32_t)n,"],\"workerCpuSeconds\":%.8f,\"workerTimesOk\":%d,\"workerTimesError\":%lu,\"workerCycles\":%llu,\"mmcss\":{\"registered\":%d,\"prioritySet\":%d,\"reverted\":%d,\"error\":%lu},\"blocks\":{",0.0,0,0UL,0ULL,0,0,0,0UL);
 for(uint32_t i=0;i<bcount;i++)n+=snprintf(out+n,cap-(uint32_t)n,"%s\"0x%llx\":%llu",i?",":"",(unsigned long long)acquire64(&c->blocks[i]),(unsigned long long)acquire64(&c->sequences[i]));
 n+=snprintf(out+n,cap-(uint32_t)n,"}}");
 return n;
#endif
}
API void nsp_capture_destroy(Capture *c){if(c)HeapFree(GetProcessHeap(),0,c);}
