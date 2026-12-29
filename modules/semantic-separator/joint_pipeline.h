// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#pragma once
// Isolated experiment: early publication -> matched residual -> half-hop FS.
// Never opens an audio device or changes the running playback configuration.
#define NOMINMAX
#include <windows.h>
#include <avrt.h>
#include "vocal_model.h"
#include <filesystem>
#include <fstream>
#include "StemgenRT/StreamingSampleRateAdapter.h"
#include <atomic>
#include <thread>
#include <memory>
#include <fstream>
#include <iostream>
#include <chrono>
#include <algorithm>
#include <mutex>
#include "joint_planar_ring.h"
#ifndef NSP_JOINT_BLOCK
#define NSP_JOINT_BLOCK 120
#endif
using nsp_joint::HalfBlock;
using nsp_joint::OutputPlanarSlot;
using nsp_joint::PlanarSlotMask;
using nsp_joint::PlanarSlots;
using nsp_joint::RawPlanarSlot;
using nsp_joint::RingFrames;
using nsp_joint::WorkerVocalSlot;
using nsp_joint::frameTag;
using nsp_joint::slotTag;
constexpr unsigned B=NSP_JOINT_BLOCK,Q=128,PostQueueCapacity=64;
constexpr unsigned RingHeadroomFrames=PostQueueCapacity*256+4096;
static_assert(RingFrames>Q*B+RingHeadroomFrames,"Ring capacity RingFrames must exceed Q*B plus post-queue, SRC, and FreeSurround headroom");
#ifdef NSP_JOINT_LIVE
constexpr bool LiveJoint=true;
#else
constexpr bool LiveJoint=false;
#endif
using Clock=std::chrono::steady_clock;
// A preference lets Windows move the thread when the efficient core is busy.
static bool prefer_efficient_core(unsigned worker) {
 try {
  auto kernel=GetModuleHandleW(L"kernel32.dll");
  using ReadTopology=BOOL(WINAPI*)(PSYSTEM_CPU_SET_INFORMATION,ULONG,PULONG,HANDLE,ULONG);
  using ReadDefault=BOOL(WINAPI*)(HANDLE,PULONG,ULONG,PULONG);
  auto readTopology=reinterpret_cast<ReadTopology>(GetProcAddress(kernel,"GetSystemCpuSetInformation"));
  auto readDefault=reinterpret_cast<ReadDefault>(GetProcAddress(kernel,"GetProcessDefaultCpuSets"));
  if(!readTopology||!readDefault)return false;
  DWORD bytes=0;
  readTopology(nullptr,0,&bytes,GetCurrentProcess(),0);
  if(!bytes)return false;
  std::vector<unsigned char> topology(bytes);
  if(!readTopology(reinterpret_cast<PSYSTEM_CPU_SET_INFORMATION>(topology.data()),bytes,&bytes,GetCurrentProcess(),0))return false;
  GROUP_AFFINITY allowed{};
  if(!GetThreadGroupAffinity(GetCurrentThread(),&allowed))return false;
  ULONG assigned=0;
  readDefault(GetCurrentProcess(),nullptr,0,&assigned);
  if(assigned)return false;
  std::vector<PROCESSOR_NUMBER> efficient;
  unsigned lowest=256,highest=0;
  for(DWORD at=0;at<bytes;){
   const auto* row=reinterpret_cast<const SYSTEM_CPU_SET_INFORMATION*>(topology.data()+at);
   if(!row->Size||row->Size>bytes-at)return false;
   at+=row->Size;
   if(row->Type!=CpuSetInformation)continue;
   const auto& cpu=row->CpuSet;
   if(cpu.Group!=allowed.Group||!(allowed.Mask&(KAFFINITY(1)<<cpu.LogicalProcessorIndex))||
      cpu.Parked||(cpu.Allocated&&!cpu.AllocatedToTargetProcess)||cpu.RealTime)continue;
   highest=std::max(highest,unsigned(cpu.EfficiencyClass));
   if(cpu.EfficiencyClass<lowest){lowest=cpu.EfficiencyClass;efficient.clear();}
   if(cpu.EfficiencyClass==lowest)efficient.push_back({cpu.Group,cpu.LogicalProcessorIndex,0});
  }
  if(efficient.empty()||lowest==highest)return false;
  auto& preferred=efficient[worker%efficient.size()];
  return SetThreadIdealProcessorEx(GetCurrentThread(),&preferred,nullptr)!=FALSE;
 }catch(const std::bad_alloc&){return false;}
}
struct Input {std::atomic<bool> ready{false};unsigned epoch=0;uint64_t frame=0;int64_t submittedNs=0;std::array<float,B*2> pcm{};};
struct NonLiveMeta {
 std::array<int64_t,RingFrames> rawSubmittedNs{};
 std::array<int64_t,RingFrames> vocalReadyNs{};
 std::array<int64_t,RingFrames> outputReadyNs{};
 std::array<std::atomic<uint64_t>,RingFrames> rawFrameStamp{};
 std::array<std::atomic<uint64_t>,RingFrames> outputFrameStamp{};
 void recordRaw(uint64_t f,unsigned epoch,int64_t ts){rawSubmittedNs[f%RingFrames]=ts;rawFrameStamp[f%RingFrames].store(frameTag(epoch,f),std::memory_order_release);}
 bool rawMatches(uint64_t f,unsigned epoch) const {return rawFrameStamp[f%RingFrames].load(std::memory_order_acquire)==frameTag(epoch,f);}
 void recordVocal(uint64_t f,int64_t ts){vocalReadyNs[f%RingFrames]=ts;}
 void recordOutput(uint64_t f,unsigned epoch,int64_t ts){outputReadyNs[f%RingFrames]=ts;outputFrameStamp[f%RingFrames].store(frameTag(epoch,f),std::memory_order_release);}
 bool outputMatches(uint64_t f,unsigned epoch) const {return outputFrameStamp[f%RingFrames].load(std::memory_order_acquire)==frameTag(epoch,f);}
 int64_t submittedAt(uint64_t f) const {return rawSubmittedNs[f%RingFrames];}
 int64_t vocalAt(uint64_t f) const {return vocalReadyNs[f%RingFrames];}
 int64_t outputAt(uint64_t f) const {return outputReadyNs[f%RingFrames];}
};
struct EmptyMeta {
 void recordRaw(uint64_t,unsigned,int64_t){}
 bool rawMatches(uint64_t,unsigned) const {return false;}
 void recordVocal(uint64_t,int64_t){}
 void recordOutput(uint64_t,unsigned,int64_t){}
 bool outputMatches(uint64_t,unsigned) const {return false;}
 int64_t submittedAt(uint64_t) const {return 0;}
 int64_t vocalAt(uint64_t) const {return 0;}
 int64_t outputAt(uint64_t) const {return 0;}
};
struct PublishedRange {uint64_t first=0;unsigned frames=0;int64_t readyNs=0;};
struct HopTrace {uint64_t id=0,inputFirst=0;int64_t submitted=0,workerBegin=0,inferBegin=0,inferEnd=0;};
struct PublicationTrace {uint64_t first=0,hop=0;unsigned frames=0;int64_t fsBegin=0,fsEnd=0,ready=0;};
#if defined(NSP_VOCAL_SHARED_OUTPUT) && !defined(NSP_JOINT_DUAL_WORKER)
#error "NSP_VOCAL_SHARED_OUTPUT requires NSP_JOINT_DUAL_WORKER"
#endif
struct VocalJob {std::atomic<bool>ready{false};uint64_t origin=0,first=0,resyncSeq=0;unsigned epoch=0,frames=0;int64_t queuedNs=0;bool steady=false;const float*sharedL=nullptr,*sharedR=nullptr;int lease=-1;std::array<float,512>l{},r{};};
static int64_t nowNs(){return std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now().time_since_epoch()).count();}
static uint64_t cpuTicks(bool thread=false){FILETIME created{},exited{},kernel{},user{};BOOL ok=thread?GetThreadTimes(GetCurrentThread(),&created,&exited,&kernel,&user):GetProcessTimes(GetCurrentProcess(),&created,&exited,&kernel,&user);if(!ok)throw std::runtime_error("CPU accounting failed");return (uint64_t(kernel.dwHighDateTime)<<32)+kernel.dwLowDateTime+(uint64_t(user.dwHighDateTime)<<32)+user.dwLowDateTime;}
struct Metric {
 std::vector<double> samples;
 Metric(){if(!LiveJoint)samples.reserve(50000);}
 void add(double v){if(!LiveJoint)samples.push_back(v);}
 void json(const char*name){std::sort(samples.begin(),samples.end());double sum=0;for(double x:samples)sum+=x;auto p=[&](double f){return samples.empty()?0.:samples[std::min(samples.size()-1,size_t(f*samples.size()))];};std::cout<<"\""<<name<<"\":{\"count\":"<<samples.size()<<",\"mean\":"<<(samples.empty()?0.:sum/samples.size())<<",\"p50\":"<<p(.5)<<",\"p90\":"<<p(.9)<<",\"p99\":"<<p(.99)<<",\"p999\":"<<p(.999)<<",\"max\":"<<p(1)<<"}";}
};
struct Joint {
 VocalModel model;audio_plugin::StreamingSampleRateAdapter down,up;
 std::array<Input,Q> queue;std::array<RawPlanarSlot,PlanarSlots> raw;std::array<OutputPlanarSlot,PlanarSlots> result;std::array<WorkerVocalSlot,PlanarSlots> vocal;
 [[no_unique_address]] std::conditional_t<LiveJoint,EmptyMeta,NonLiveMeta> nonLive{};
 std::atomic<bool> stop{false};std::atomic<uint64_t> errors{0},drops{0},hops{0},processed{0};
 std::atomic<int64_t> totalUs{0},maxUs{0};std::atomic<double> reconstruction{0};
 std::atomic<int64_t> originNs{0};std::vector<double> readyAges;
 Metric queueUs,downUs,inferUs,upUs,residualUs,fsUs,publishUs;
 Metric separationMs,fsFutureWaitMs,fsTraceMs,publishTraceMs,totalTraceMs;
 Metric firstResidualMs,lastResidualMs,residualSpanMs,firstFsMs,fsSpanMs;
 Metric postDispatchUs;std::array<VocalJob,PostQueueCapacity>postQueue;
 Metric inPacketInferenceGapUs;
 std::atomic<bool>inferenceMmcss{false},postMmcss{false},inferenceEfficientCore{false},postEfficientCore{false};std::atomic<bool>postStop{false};std::thread postWorker;HANDLE postEvent=CreateEventW(nullptr,FALSE,FALSE,nullptr);
 std::atomic<HANDLE> resultEvent{nullptr};
 std::atomic<uint64_t>postRead{0},postHighWater{0},postDrops{0};uint64_t postWrite=0;
 std::atomic<uint64_t> handoffCopiedBytes{0};
 std::atomic<uint64_t> rawConsumedFrame{0},workerOrigin{0},postResyncSeq{0};
 bool rawInitialized=false;uint64_t rawSubmittedEnd=0;
 unsigned postEpoch=0;uint64_t postExpected=0,postExpectedHop=0,postUpIndex=0;std::mutex failureMutex;
 struct Scratch {std::array<float,512>ul{},ur{};std::array<float,1024>residual{};std::array<float,6144>decoded{},referenceDecoded{};}scratch;
 std::vector<PublishedRange> publications;uint64_t nextMatureFrame=0,postOrigin=0,postEpochOrigin=0;bool postFsAnchored=false;
 bool traceEnabled=false;uint64_t activeTraceHop=0;std::vector<HopTrace>hopTraces;std::vector<PublicationTrace>publicationTraces;
 HANDLE event=CreateEventW(nullptr,FALSE,FALSE,nullptr);std::thread worker;
 HMODULE fsModule=nullptr;void* fs=nullptr;
 using Process=int(*)(void*,const float*,float*,unsigned);
 Process fsProcess=nullptr;void(*fsReset)(void*)=nullptr;void(*fsClose)(void*)=nullptr;
 int(*fsPush)(void*,const float*,unsigned)=nullptr;int(*fsPull)(void*,float*,unsigned,uint64_t*,unsigned*)=nullptr;
 void* referenceFs=nullptr;Process referenceProcess=nullptr;void(*referenceReset)(void*)=nullptr;void(*referenceClose)(void*)=nullptr;
 uint64_t parityFrames=0;double parityMaxError=0;
 int64_t warmupUs=0;
 uint64_t inferenceCpuTicks=0,postCpuTicks=0;
 unsigned fsDelay=0;uint64_t write=0;int64_t srcDelay=0;std::string failure;
 Joint(const wchar_t*path,const wchar_t*fsPath,bool verify=false,bool trace=false):model(path),traceEnabled(trace){
#ifdef NSP_JOINT_DUAL_WORKER
  if(trace)throw std::runtime_error("Detailed trace currently targets the original single-worker path");
#endif
#ifdef NSP_EXPERIMENTAL_DIRECT48
  // Same 44.1-kHz-trained weights, deliberately evaluated at 48 kHz. This
  // isolates the timing opportunity; it is NOT a native-48 quality claim.
  srcDelay=0;
#else
  if(!down.prepare(48000,44100,2)||!up.prepare(44100,48000,2))throw std::runtime_error("SRC prepare");
  double delay=down.filterGroupDelayInputSamples()+up.filterGroupDelayOutputSamples();
  double extra=std::ceil(delay)-delay;
  if(extra>1e-8&&!up.prepare(44100,48000,2,extra))throw std::runtime_error("SRC fractional alignment");
  double alignedDelay=down.filterGroupDelayInputSamples()+up.filterGroupDelayOutputSamples();
  srcDelay=llround(alignedDelay);
  if(std::abs(alignedDelay-srcDelay)>1e-5)throw std::runtime_error("SRC alignment contract");
#endif
  fsModule=LoadLibraryExW(fsPath,nullptr,0x1100);if(!fsModule)throw std::runtime_error("FS load");
#ifdef NSP_JOINT_MATURE_FS
  auto open=(void*(*)())GetProcAddress(fsModule,"nsp_fs_mature_open");
  fsPush=(decltype(fsPush))GetProcAddress(fsModule,"nsp_fs_mature_push");fsPull=(decltype(fsPull))GetProcAddress(fsModule,"nsp_fs_mature_pull");fsReset=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_mature_reset");fsClose=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_mature_close");
  if(!open||!fsPush||!fsPull||!fsReset||!fsClose)throw std::runtime_error("Mature FS ABI unavailable");
#else
  auto open=(void*(*)())GetProcAddress(fsModule,"nsp_fs_open");
  fsProcess=(Process)GetProcAddress(fsModule,"nsp_fs_process");fsReset=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_reset");fsClose=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_close");
#endif
  fsDelay=((unsigned(*)())GetProcAddress(fsModule,"nsp_fs_delay"))();fs=open();if(!fs)throw std::runtime_error("FS init");
  if(verify){
#ifdef NSP_JOINT_MATURE_FS
   auto refOpen=(void*(*)())GetProcAddress(fsModule,"nsp_fs_open");referenceProcess=(Process)GetProcAddress(fsModule,"nsp_fs_process");referenceReset=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_reset");referenceClose=(void(*)(void*))GetProcAddress(fsModule,"nsp_fs_close");referenceFs=refOpen();if(!referenceFs)throw std::runtime_error("Reference FS init");
#else
   throw std::runtime_error("Parity verification requires mature publication build");
#endif
  }
  // Exercise device/runtime allocations before the source clock starts. Reset
  // all recurrent states afterward; warmup samples never enter source audio.
  std::array<float,256> warm{};auto warmBegin=nowNs();for(unsigned i=0;i<4;i++)model.process(warm.data());model.reset();warmupUs=(nowNs()-warmBegin)/1000;
  readyAges.reserve(40000);publications.reserve(100000);if(trace){hopTraces.reserve(50000);publicationTraces.reserve(100000);}
#ifdef NSP_JOINT_DUAL_WORKER
  postWorker=std::thread([this]{runPost();});
#endif
  worker=std::thread([this]{run();});
 }
 void advanceRawConsumed(uint64_t frame){
  uint64_t cur=rawConsumedFrame.load(std::memory_order_relaxed);
  while(frame>cur&&!rawConsumedFrame.compare_exchange_weak(cur,frame,std::memory_order_release,std::memory_order_relaxed)){}
 }
 struct OutputCheck {
  bool ok=true;
  bool allPresent=true;
  int64_t latestReadyNs=0;
  uint64_t missingFrames=0;
  uint64_t nonfiniteSamples=0;
 };
 bool readOutputRange(uint64_t source,unsigned frames,unsigned epoch,float*out) const {
  return nsp_joint::readOutputRangeSlots(result,source,frames,epoch,out);
 }
 OutputCheck checkOutputRange(uint64_t source,unsigned frames,unsigned epoch,int64_t deadlineNs) const {
  OutputCheck out{};
  unsigned done=0;
  while(done<frames){
   const uint64_t cur=source+done;
   const uint64_t slotIdx=cur/HalfBlock;
   const unsigned slotOff=unsigned(cur%HalfBlock);
   const unsigned chunk=std::min(frames-done,HalfBlock-slotOff);
   const auto& slot=result[slotIdx&PlanarSlotMask];
   const uint64_t expectedSlot=slotTag(epoch,slotIdx);
   if(slot.stamp.load(std::memory_order_acquire)==expectedSlot){
    std::array<float,12*HalfBlock> local{};
    const int64_t slotReady=slot.readyNs;
    for(unsigned c=0;c<12;c++)std::memcpy(local.data()+size_t(c)*HalfBlock,slot.pcm[c]+slotOff,chunk*sizeof(float));
    std::atomic_thread_fence(std::memory_order_acquire);
    if(slot.stamp.load(std::memory_order_relaxed)==expectedSlot){
     if constexpr (!LiveJoint){
      for(unsigned i=0;i<chunk;i++){
       const int64_t ready=nonLive.outputAt(cur+i);
       out.latestReadyNs=std::max(out.latestReadyNs,ready);
       if(ready>deadlineNs)out.ok=false;
      }
     }else{
      out.latestReadyNs=std::max(out.latestReadyNs,slotReady);
      if(slotReady>deadlineNs)out.ok=false;
     }
     for(unsigned c=0;c<12;c++)
      for(unsigned i=0;i<chunk;i++)
       if(!std::isfinite(local[size_t(c)*HalfBlock+i]))out.nonfiniteSamples++;
     done+=chunk;
     continue;
    }
   }
   if constexpr (!LiveJoint){
    for(unsigned i=0;i<chunk;i++){
     const uint64_t f=cur+i;
     if(!nonLive.outputMatches(f,epoch)){
      out.ok=false;out.allPresent=false;out.missingFrames++;continue;
     }
     const int64_t ready=nonLive.outputAt(f);
     out.latestReadyNs=std::max(out.latestReadyNs,ready);
     if(ready>deadlineNs)out.ok=false;
     for(unsigned c=0;c<12;c++)
      if(!std::isfinite(slot.pcm[c][slotOff+i]))out.nonfiniteSamples++;
    }
   }else{
    out.ok=false;out.allPresent=false;out.missingFrames+=chunk;
   }
   done+=chunk;
  }
  return out;
 }
 void publish(int64_t first,const float*decoded,unsigned count,unsigned epoch,int64_t fsBegin,int64_t ready){
  unsigned skipped=first<(int64_t)postOrigin?(unsigned)std::min<int64_t>(count,(int64_t)postOrigin-first):0;
  if(skipped>=count)return;
  const uint64_t startFrame=(uint64_t)(first+skipped);
  const unsigned activeCount=count-skipped;
  if constexpr (LiveJoint){
   if(!traceEnabled&&activeCount==HalfBlock&&(startFrame%HalfBlock)==0){
    const uint64_t slotIdx=startFrame/HalfBlock;
    if(!nsp_joint::publishOutputSlotAligned(raw,vocal,result,slotIdx,epoch,decoded,count,skipped))
     throw std::runtime_error("vocal timestamp mismatch");
    if((startFrame/B)!=((startFrame+HalfBlock)/B)){
     if(auto ev=resultEvent.load(std::memory_order_acquire))SetEvent(ev);
    }
    if(!referenceFs)advanceRawConsumed((uint64_t)(first+count));
    return;
   }
  }
  unsigned done=0;
  while(done<activeCount){
   const uint64_t cur=startFrame+done;
   const uint64_t slotIdx=cur/HalfBlock;
   const unsigned slotOff=unsigned(cur%HalfBlock);
   const unsigned chunk=std::min(activeCount-done,HalfBlock-slotOff);
   const auto& rSlot=raw[slotIdx&PlanarSlotMask];
   if constexpr (LiveJoint||(B%HalfBlock==0)){
    if(rSlot.stamp.load(std::memory_order_acquire)!=slotTag(epoch,slotIdx))
     throw std::runtime_error("vocal timestamp mismatch");
   }else{
    if(rSlot.stamp.load(std::memory_order_acquire)!=slotTag(epoch,slotIdx)){
     for(unsigned i=0;i<chunk;i++){
      if(!nonLive.rawMatches(cur+i,epoch))
       throw std::runtime_error("vocal timestamp mismatch");
     }
    }
   }
   const auto& vSlot=vocal[slotIdx&PlanarSlotMask];
   auto& oSlot=result[slotIdx&PlanarSlotMask];
   if(slotOff==0){
    oSlot.stamp.store(0,std::memory_order_relaxed);
    std::atomic_thread_fence(std::memory_order_release);
   }
   const float* dec0=decoded+skipped+done;
   const float* dec1=decoded+count+skipped+done;
   for(unsigned i=0;i<chunk;i++){
    oSlot.pcm[0][slotOff+i]=dec0[i]+vSlot.v[slotOff+i];
    oSlot.pcm[1][slotOff+i]=dec1[i]+vSlot.w[slotOff+i];
   }
   for(unsigned c=2;c<12;c++){
    std::memcpy(oSlot.pcm[c]+slotOff,decoded+size_t(c)*count+skipped+done,chunk*sizeof(float));
   }
   done+=chunk;
  }
  const int64_t published=nowNs();
  done=0;
  while(done<activeCount){
   const uint64_t cur=startFrame+done;
   const uint64_t slotIdx=cur/HalfBlock;
   const unsigned slotOff=unsigned(cur%HalfBlock);
   const unsigned chunk=std::min(activeCount-done,HalfBlock-slotOff);
   auto& oSlot=result[slotIdx&PlanarSlotMask];
   if constexpr (!LiveJoint){
    std::atomic_thread_fence(std::memory_order_release);
    for(unsigned i=0;i<chunk;i++){
     nonLive.recordOutput(cur+i,epoch,published);
    }
   }
   if(slotOff+chunk==HalfBlock){
    oSlot.readyNs=published;
    oSlot.stamp.store(slotTag(epoch,slotIdx),std::memory_order_release);
   }
   done+=chunk;
  }
  uint64_t rangeFirst=startFrame;
  for(unsigned i=skipped;i<count;i++){
   const uint64_t source=(uint64_t)(first+i);
   // Split trace intervals on consumer boundaries: a request ending at 239
   // must not be charged for publication of later samples 240..255.
   if constexpr (!LiveJoint){
    if((source+1)%240==0||i+1==count){auto frames=(unsigned)(source+1-rangeFirst);publications.push_back({rangeFirst,frames,published});if(traceEnabled)publicationTraces.push_back({rangeFirst,activeTraceHop,frames,fsBegin,ready,published});rangeFirst=source+1;}
    if(source>=48000&&source%B==0)firstFsMs.add((published-nonLive.submittedAt(source))*1e-6);
    if(source%B==B-1){
     readyAges.push_back((published-originNs.load(std::memory_order_relaxed))*1e-6-(source+1)*1000./48000.);
     if(source>=48000){auto arrival=nonLive.submittedAt(source),vready=nonLive.vocalAt(source);separationMs.add((vready-arrival)*1e-6);fsFutureWaitMs.add((fsBegin-vready)*1e-6);fsTraceMs.add((ready-fsBegin)*1e-6);publishTraceMs.add((published-ready)*1e-6);totalTraceMs.add((published-arrival)*1e-6);fsSpanMs.add((published-nonLive.outputAt(source-B+1))*1e-6);}
    }
   }else{
    if((source+1)%240==0||i+1==count){auto frames=(unsigned)(source+1-rangeFirst);publicationTraces.push_back({rangeFirst,activeTraceHop,frames,fsBegin,ready,published});rangeFirst=source+1;}
    if(source%B==B-1){if(auto ev=resultEvent.load(std::memory_order_acquire))SetEvent(ev);}
   }
  }
  if(!referenceFs)advanceRawConsumed((uint64_t)(first+count));
 }
 void writeTrace(const std::filesystem::path&folder){if(!traceEnabled)return;std::filesystem::create_directories(folder);std::ofstream hopFile(folder/"hops.csv"),pubFile(folder/"publications.csv");if(!hopFile||!pubFile)throw std::runtime_error("Cannot write timing trace");auto origin=originNs.load();
  hopFile<<"hop,inputFirst,inputFrames,submittedNs,workerBeginNs,inferBeginNs,inferEndNs\n";for(const auto&h:hopTraces)hopFile<<h.id<<','<<h.inputFirst<<','<<B<<','<<h.submitted-origin<<','<<h.workerBegin-origin<<','<<h.inferBegin-origin<<','<<h.inferEnd-origin<<'\n';
  pubFile<<"first,frames,hop,fsBeginNs,fsEndNs,readyNs\n";for(const auto&p:publicationTraces)pubFile<<p.first<<','<<p.frames<<','<<p.hop<<','<<p.fsBegin-origin<<','<<p.fsEnd-origin<<','<<p.ready-origin<<'\n';
 }
 void finishWorkers(){stop=true;SetEvent(event);if(worker.joinable())worker.join();postStop=true;SetEvent(postEvent);if(postWorker.joinable())postWorker.join();}
 ~Joint(){finishWorkers();if(auto ready=resultEvent.load())CloseHandle(ready);if(referenceFs)referenceClose(referenceFs);if(fs)fsClose(fs);if(fsModule)FreeLibrary(fsModule);CloseHandle(event);CloseHandle(postEvent);}
 void recordFailure(const std::exception&e){std::lock_guard<std::mutex>lock(failureMutex);failure=e.what();errors++;}
 void enqueueVocal(uint64_t origin,uint64_t firstUp,const float*l,const float*r,unsigned frames,unsigned epoch,bool steady){
  if(frames>512)throw std::runtime_error("Vocal handoff capacity");auto&job=postQueue[postWrite%postQueue.size()];if(job.ready.load(std::memory_order_acquire)){postDrops++;throw std::runtime_error("Vocal handoff queue full");}
  job.origin=origin;job.first=firstUp;job.frames=frames;job.epoch=epoch;job.steady=steady;job.sharedL=job.sharedR=nullptr;job.lease=-1;std::copy_n(l,frames,job.l.begin());std::copy_n(r,frames,job.r.begin());handoffCopiedBytes+=frames*2*sizeof(float);job.queuedNs=nowNs();job.ready.store(true,std::memory_order_release);postWrite++;
  auto depth=postWrite-postRead.load(std::memory_order_acquire),old=postHighWater.load();while(depth>old&&!postHighWater.compare_exchange_weak(old,depth)){}SetEvent(postEvent);
 }
#ifdef NSP_VOCAL_SHARED_OUTPUT
 void enqueueSharedVocal(uint64_t origin,uint64_t hopIndex,const float*pcm,unsigned epoch,bool steady,uint64_t resyncSeq){unsigned lease=model.leaseLastOutput();auto&job=postQueue[postWrite%postQueue.size()];if(job.ready.load(std::memory_order_acquire)){model.releaseOutput(lease);postDrops++;throw std::runtime_error("Shared output handoff queue full");}
  job.origin=origin;job.first=hopIndex;job.resyncSeq=resyncSeq;job.frames=128;job.epoch=epoch;job.steady=steady;job.sharedL=pcm;job.sharedR=pcm+128;job.lease=int(lease);job.queuedNs=nowNs();job.ready.store(true,std::memory_order_release);postWrite++;
  auto depth=postWrite-postRead.load(std::memory_order_acquire),old=postHighWater.load();while(depth>old&&!postHighWater.compare_exchange_weak(old,depth)){}SetEvent(postEvent);
 }
#endif
 void runPost(){SetThreadDescription(GetCurrentThread(),L"NSp residual FS pipeline");if(LiveJoint)postEfficientCore=prefer_efficient_core(1);DWORD index=0;HANDLE task=AvSetMmThreadCharacteristicsW(L"Pro Audio",&index);postMmcss=task!=nullptr;if(task)AvSetMmThreadPriority(task,AVRT_PRIORITY_NORMAL);
  auto cpuBegin=cpuTicks(true);
  uint64_t read=0;
#ifdef NSP_VOCAL_SHARED_OUTPUT
  uint64_t activeResyncSeq=0;
#endif
  while(true){const uint64_t safeOrigin=workerOrigin.load(std::memory_order_acquire);auto&job=postQueue[read%postQueue.size()];if(!job.ready.load(std::memory_order_acquire)){advanceRawConsumed(safeOrigin);if(postStop.load())break;WaitForSingleObject(postEvent,5);continue;}
#ifdef NSP_VOCAL_SHARED_OUTPUT
   if(job.sharedL&&job.resyncSeq<activeResyncSeq){
    // Discard stale shared jobs queued before run() re-anchored for this resync.
   }else
#endif
   try{if(job.steady)postDispatchUs.add((nowNs()-job.queuedNs)*1e-3);
#ifdef NSP_VOCAL_SHARED_OUTPUT
    if(job.sharedL){
     if(postEpoch!=job.epoch||postEpochOrigin!=job.origin||postExpectedHop!=job.first){
      up.reset();fsReset(fs);if(referenceFs)referenceReset(referenceFs);
      postEpochOrigin=postOrigin=nextMatureFrame=job.origin;postFsAnchored=false;postEpoch=job.epoch;postUpIndex=0;postExpected=0;postExpectedHop=job.first;
      advanceRawConsumed(job.origin);
     }
     postExpectedHop=job.first+1;
#ifdef NSP_EXPERIMENTAL_DIRECT48
     consumeVocal(job.origin,postUpIndex,job.sharedL,job.sharedR,job.frames,job.epoch,job.steady);
     postUpIndex+=job.frames;
#else
     const float*vi[]={job.sharedL,job.sharedR};float*vo[]={scratch.ul.data(),scratch.ur.data()};auto upBegin=nowNs();
     auto u=up.process(vi,job.frames,vo,scratch.ul.size());
     if(job.steady)upUs.add((nowNs()-upBegin)*1e-3);
     if(!u.ok)throw std::runtime_error("upsample contract");
     consumeVocal(job.origin,postUpIndex,scratch.ul.data(),scratch.ur.data(),(unsigned)u.outputProduced,job.epoch,job.steady);
     postUpIndex+=u.outputProduced;
#endif
    }else
#endif
    consumeVocal(job.origin,job.first,job.l.data(),job.r.data(),job.frames,job.epoch,job.steady);
   }catch(const std::exception&e){
    recordFailure(e);
    // The current job may have advanced FS only partway. Reset on the next job.
    postEpoch=0;
#ifdef NSP_VOCAL_SHARED_OUTPUT
    if(job.sharedL)activeResyncSeq=postResyncSeq.fetch_add(1,std::memory_order_acq_rel)+1;
#endif
   }
#ifdef NSP_VOCAL_SHARED_OUTPUT
   if(job.lease>=0){model.releaseOutput((unsigned)job.lease);job.lease=-1;}
#endif
   job.ready.store(false,std::memory_order_release);postRead.store(++read,std::memory_order_release);
  }postCpuTicks=cpuTicks(true)-cpuBegin;if(task)AvRevertMmThreadCharacteristics(task);
 }
 void submitUnaligned(const float*pcm,uint64_t frame,unsigned epoch,int64_t submittedNs){
  unsigned done=0;
  while(done<B){
   const uint64_t cur=frame+done;
   const uint64_t slotIdx=cur/HalfBlock;
   const unsigned slotOff=unsigned(cur%HalfBlock);
   const unsigned chunk=std::min(B-done,HalfBlock-slotOff);
   auto& slot=raw[slotIdx&PlanarSlotMask];
   if(slotOff==0){
    slot.stamp.store(0,std::memory_order_relaxed);
    std::atomic_thread_fence(std::memory_order_release);
    slot.submittedNs=submittedNs;
   }
   std::memcpy(slot.l+slotOff,pcm+done,chunk*sizeof(float));
   std::memcpy(slot.r+slotOff,pcm+B+done,chunk*sizeof(float));
   if constexpr (!LiveJoint){
    std::atomic_thread_fence(std::memory_order_release);
    for(unsigned i=0;i<chunk;i++){
     nonLive.recordRaw(cur+i,epoch,submittedNs);
    }
   }
   if(slotOff+chunk==HalfBlock){
    slot.stamp.store(slotTag(epoch,slotIdx),std::memory_order_release);
   }
   done+=chunk;
  }
 }
 bool submit(const float*pcm,uint64_t frame,unsigned epoch){auto& s=queue[write%Q];if(s.ready.load(std::memory_order_acquire)){drops++;return false;}
  if(!rawInitialized){rawConsumedFrame.store(frame,std::memory_order_release);rawInitialized=true;}
  const uint64_t consumed=rawConsumedFrame.load(std::memory_order_acquire);
  if(!nsp_joint::rawBackpressureAllows(frame,B,consumed,rawSubmittedEnd)){drops++;return false;}
  s.submittedNs=nowNs();
  if constexpr (B%HalfBlock==0){
   if((frame%HalfBlock)==0){
    for(unsigned off=0;off<B;off+=HalfBlock){
     const uint64_t slotIdx=(frame+off)/HalfBlock;
     nsp_joint::writeRawSlotAligned(raw,slotIdx,epoch,s.submittedNs,pcm+off,pcm+B+off);
     if constexpr (!LiveJoint){
      for(unsigned i=0;i<HalfBlock;i++){
       nonLive.recordRaw(frame+off+i,epoch,s.submittedNs);
      }
     }
    }
   }else{
    submitUnaligned(pcm,frame,epoch,s.submittedNs);
   }
  }else{
   submitUnaligned(pcm,frame,epoch,s.submittedNs);
  }
  rawSubmittedEnd=frame+B;
  s.frame=frame;s.epoch=epoch;std::copy_n(pcm,2*B,s.pcm.begin());s.ready.store(true,std::memory_order_release);write++;SetEvent(event);return true;
 }
 void consumeVocal(uint64_t epochOrigin,uint64_t firstUp,const float*ul,const float*ur,unsigned samples,unsigned epoch,bool steady){
  if(postEpoch!=epoch||postEpochOrigin!=epochOrigin||postExpected!=firstUp){fsReset(fs);if(referenceFs)referenceReset(referenceFs);postEpochOrigin=epochOrigin;postFsAnchored=false;postEpoch=epoch;}postExpected=firstUp+samples;
  auto&residual=scratch.residual;auto&decoded=scratch.decoded;auto&referenceDecoded=scratch.referenceDecoded;
  auto residualBegin=nowNs();
  unsigned startIdx=0;
  if((int64_t)firstUp<srcDelay){
   const int64_t skip=srcDelay-(int64_t)firstUp;
   if(skip>=(int64_t)samples)return;
   startIdx=(unsigned)skip;
  }
  const unsigned count=samples-startIdx;
  const uint64_t first=epochOrigin+(uint64_t)((int64_t)(firstUp+startIdx)-srcDelay);
  [[maybe_unused]] double batchReconstruction=0;
  unsigned done=0;
  while(done<count){
   const uint64_t cur=first+done;
   const uint64_t slotIdx=cur/HalfBlock;
   const unsigned slotOff=unsigned(cur%HalfBlock);
   const unsigned chunk=std::min(count-done,HalfBlock-slotOff);
   const auto& rSlot=raw[slotIdx&PlanarSlotMask];
   if constexpr (LiveJoint||(B%HalfBlock==0)){
    if(rSlot.stamp.load(std::memory_order_acquire)!=slotTag(epoch,slotIdx))
     throw std::runtime_error("raw timestamp mismatch");
   }else{
    if(rSlot.stamp.load(std::memory_order_acquire)!=slotTag(epoch,slotIdx)){
     for(unsigned i=0;i<chunk;i++){
      if(!nonLive.rawMatches(cur+i,epoch))
       throw std::runtime_error("raw timestamp mismatch");
     }
    }
   }
   auto& vSlot=vocal[slotIdx&PlanarSlotMask];
   const float* ulSrc=ul+startIdx+done;
   const float* urSrc=ur+startIdx+done;
   const float* rlSrc=rSlot.l+slotOff;
   const float* rrSrc=rSlot.r+slotOff;
   std::memcpy(vSlot.v+slotOff,ulSrc,chunk*sizeof(float));
   std::memcpy(vSlot.w+slotOff,urSrc,chunk*sizeof(float));
   float* resL=residual.data()+done;
   float* resR=residual.data()+512+done;
   for(unsigned i=0;i<chunk;i++){
    const float x=rlSrc[i],y=rrSrc[i];
    const float a=x-ulSrc[i],b=y-urSrc[i];
    resL[i]=a;
    resR[i]=b;
    if constexpr (!LiveJoint){
     const double err=std::max(std::abs(double(a+ulSrc[i])-x),std::abs(double(b+urSrc[i])-y));
     batchReconstruction=std::max(batchReconstruction,err);
    }
   }
   done+=chunk;
  }
  std::copy_n(residual.data()+512,count,residual.data()+count);
  if constexpr (!LiveJoint){auto prior=reconstruction.load(std::memory_order_relaxed);while(batchReconstruction>prior&&!reconstruction.compare_exchange_weak(prior,batchReconstruction,std::memory_order_relaxed,std::memory_order_relaxed)){}}
  if(!postFsAnchored){postOrigin=first;nextMatureFrame=first;postFsAnchored=true;advanceRawConsumed(first);}
  auto residualDone=nowNs();if(steady)residualUs.add((residualDone-residualBegin)*1e-3);
  if constexpr (!LiveJoint){
   for(unsigned i=0;i<count;i++){
    const uint64_t frame=first+i;
    nonLive.recordVocal(frame,residualDone);
    if(frame>=48000){
     const double age=(residualDone-nonLive.submittedAt(frame))*1e-6;
     if(frame%B==0)firstResidualMs.add(age);
     if(frame%B==B-1){
      lastResidualMs.add(age);
      residualSpanMs.add((residualDone-nonLive.vocalAt(frame-B+1))*1e-6);
     }
    }
   }
  }
  auto fsBegin=nowNs();
#ifdef NSP_JOINT_MATURE_FS
  if(fsPush(fs,residual.data(),count)!=0)throw std::runtime_error("Mature FS push failed");
  int64_t ready=nowNs();if(steady)fsUs.add((ready-fsBegin)*1e-3);
  while(true){uint64_t source=0;unsigned frames=0;int pulled=fsPull(fs,decoded.data(),512,&source,&frames);if(pulled<0)throw std::runtime_error("Mature FS pull failed");if(!pulled)break;
   source+=postOrigin;if(source!=nextMatureFrame||frames!=fsDelay/2)throw std::runtime_error("Mature source interval contract");nextMatureFrame+=frames;
   publish((int64_t)source,decoded.data(),frames,epoch,fsBegin,ready);
  }
#else
  if(fsProcess(fs,residual.data(),decoded.data(),count)!=1)throw std::runtime_error("FS contract");
  int64_t ready=nowNs();if(steady)fsUs.add((ready-fsBegin)*1e-3);
  publish((int64_t)first-fsDelay,decoded.data(),count,epoch,fsBegin,ready);
#endif
  if(steady)publishUs.add((nowNs()-ready)*1e-3);
  if(referenceFs){
   if(referenceProcess(referenceFs,residual.data(),referenceDecoded.data(),count)!=1)throw std::runtime_error("Reference FS contract");
   uint64_t refConsumed=0;
   for(unsigned i=0;i<count;i++){
    const int64_t source=(int64_t)first+i-fsDelay;
    if(source<(int64_t)postOrigin)continue;
    const uint64_t srcU=(uint64_t)source;
    const uint64_t slotIdx=srcU/HalfBlock;
    const unsigned slotOff=unsigned(srcU%HalfBlock);
    const auto& vSlot=vocal[slotIdx&PlanarSlotMask];
    const auto& oSlot=result[slotIdx&PlanarSlotMask];
    bool publishedOk=(oSlot.stamp.load(std::memory_order_acquire)==slotTag(epoch,slotIdx));
    if constexpr (!LiveJoint){
     if(!publishedOk)publishedOk=nonLive.outputMatches(srcU,epoch);
    }
    if(!publishedOk)throw std::runtime_error("Reference source not yet published");
    for(unsigned c=0;c<12;c++){
     const float expected=referenceDecoded[size_t(c)*count+i]+(c==0?vSlot.v[slotOff]:(c==1?vSlot.w[slotOff]:0.f));
     parityMaxError=std::max(parityMaxError,std::abs(double(expected)-oSlot.pcm[c][slotOff]));
    }
    parityFrames++;refConsumed=srcU+1;
   }
   if(refConsumed)advanceRawConsumed(refConsumed);
  }
 }
 void run(){SetThreadDescription(GetCurrentThread(),L"NSp joint inference");if(LiveJoint)inferenceEfficientCore=prefer_efficient_core(0);DWORD index=0;HANDLE task=AvSetMmThreadCharacteristicsW(L"Audio",&index);inferenceMmcss=task!=nullptr;if(task)AvSetMmThreadPriority(task,AVRT_PRIORITY_HIGH);
  auto cpuBegin=cpuTicks(true);
  uint64_t read=0,epochOrigin=0,upIndex=0,hopIndex=0,expected=0;unsigned epoch=0,fill=0;bool valid=false;
#ifdef NSP_VOCAL_SHARED_OUTPUT
  uint64_t seenResyncSeq=0;
#endif
  std::array<float,512>dl{},dr{},ul{},ur{};std::array<float,256>chunk{};
  while(!stop){auto&s=queue[read%Q];if(!s.ready.load(std::memory_order_acquire)){WaitForSingleObject(event,5);continue;}
   const auto workerBegin=nowNs();
   const bool steady=s.frame>=48000;if(steady)queueUs.add((nowNs()-s.submittedNs)*1e-3);
   try{
#ifdef NSP_VOCAL_SHARED_OUTPUT
    const uint64_t reqResync=postResyncSeq.load(std::memory_order_acquire);
    const bool resyncNeeded=reqResync!=seenResyncSeq;
#else
    constexpr bool resyncNeeded=false;
#endif
    if(epoch!=s.epoch||expected!=s.frame||resyncNeeded){epoch=s.epoch;epochOrigin=s.frame;
#ifdef NSP_VOCAL_SHARED_OUTPUT
     seenResyncSeq=reqResync;
#endif
     model.reset();down.reset();
#ifndef NSP_VOCAL_SHARED_OUTPUT
     up.reset();
#endif
     upIndex=0;hopIndex=0;fill=0;valid=false;
     workerOrigin.store(epochOrigin,std::memory_order_release);
#ifdef NSP_JOINT_DUAL_WORKER
     SetEvent(postEvent);
#else
     advanceRawConsumed(epochOrigin);
#endif
    }
    expected=s.frame+B;const float*in[]={s.pcm.data(),s.pcm.data()+B};float*out[]={dl.data(),dr.data()};auto downBegin=nowNs();
#ifdef NSP_EXPERIMENTAL_DIRECT48
    std::copy_n(in[0],B,dl.data());std::copy_n(in[1],B,dr.data());audio_plugin::StreamingSampleRateAdapter::ProcessResult d{B,B,true};
#else
    auto d=down.process(in,B,out,512);
#endif
    if(steady)downUs.add((nowNs()-downBegin)*1e-3);if(!d.ok||d.inputConsumed!=B)throw std::runtime_error("downsample contract");
    int64_t previousHopEnd=0;
    for(unsigned f=0;f<d.outputProduced;f++){
     chunk[fill]=dl[f];chunk[128+fill]=dr[f];if(++fill<128)continue;fill=0;
     auto begin=Clock::now();if(steady&&previousHopEnd)inPacketInferenceGapUs.add((std::chrono::duration_cast<std::chrono::nanoseconds>(begin.time_since_epoch()).count()-previousHopEnd)*1e-3);const float*v=model.process(chunk.data());auto hopEnd=Clock::now();previousHopEnd=std::chrono::duration_cast<std::chrono::nanoseconds>(hopEnd.time_since_epoch()).count();auto us=std::chrono::duration_cast<std::chrono::microseconds>(hopEnd-begin).count();hops++;totalUs+=us;auto old=maxUs.load();while(us>old&&!maxUs.compare_exchange_weak(old,us)){}
     if(steady)inferUs.add(us);
     if(traceEnabled){activeTraceHop=hops.load();hopTraces.push_back({activeTraceHop,s.frame,s.submittedNs,workerBegin,std::chrono::duration_cast<std::chrono::nanoseconds>(begin.time_since_epoch()).count(),previousHopEnd});}
     if(!valid){valid=true;continue;}
#ifdef NSP_VOCAL_SHARED_OUTPUT
     enqueueSharedVocal(epochOrigin,hopIndex,v,epoch,steady,seenResyncSeq);hopIndex++;continue;
#endif
     const float*vi[]={v,v+128};float*vo[]={ul.data(),ur.data()};auto upBegin=nowNs();
#ifdef NSP_EXPERIMENTAL_DIRECT48
     std::copy_n(v,128,ul.data());std::copy_n(v+128,128,ur.data());audio_plugin::StreamingSampleRateAdapter::ProcessResult u{128,128,true};
#else
     auto u=up.process(vi,128,vo,512);
#endif
     if(steady)upUs.add((nowNs()-upBegin)*1e-3);if(!u.ok)throw std::runtime_error("upsample contract");
#ifdef NSP_JOINT_DUAL_WORKER
     enqueueVocal(epochOrigin,upIndex,ul.data(),ur.data(),(unsigned)u.outputProduced,epoch,steady);
#else
     consumeVocal(epochOrigin,upIndex,ul.data(),ur.data(),(unsigned)u.outputProduced,epoch,steady);
#endif
     upIndex+=u.outputProduced;
    }
   }catch(const std::exception&e){
    recordFailure(e);
    // A failed hop loses part of this packet. Re-anchor the vocal cursor to
    // the next packet instead of publishing every later result too far back.
    epoch=0;
    workerOrigin.store(s.frame+B,std::memory_order_release);
#ifdef NSP_JOINT_DUAL_WORKER
    SetEvent(postEvent);
#else
    advanceRawConsumed(s.frame+B);
#endif
   }
   processed++;s.ready.store(false,std::memory_order_release);read++;
  }inferenceCpuTicks=cpuTicks(true)-cpuBegin;if(task)AvRevertMmThreadCharacteristics(task);
 }
};
