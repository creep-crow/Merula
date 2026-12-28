#pragma once
#include "../browser-identity/registry.h"
#include <array>
#include <atomic>
#include <cstring>
#include <map>
#include <string>
#include <thread>
#include <vector>
struct BrowserIdentityReader {
 static constexpr size_t kMaxRecords=128;
 static constexpr uint32_t kSnapshotSlots=4;
 static constexpr uint32_t kSlotBits=2;
 static constexpr uint64_t kSlotMask=(1ULL<<kSlotBits)-1;
 static constexpr uint32_t kWriterBit=0x80000000u;
 static constexpr uint32_t kReaderMask=0x7fffffffu;
 static constexpr int kMaxClaimAttempts=8;
 static_assert((1u<<kSlotBits)==kSnapshotSlots,"kSnapshotSlots must match kSlotBits");
 struct Snapshot {
  std::array<BrowserIdentityRecord,kMaxRecords> records{};
  uint64_t generation=0;
  uint32_t count=0;
  mutable std::atomic<uint32_t> state{0};
 };
 struct SnapshotLease {
  const BrowserIdentityReader* owner=nullptr;
  uint32_t slotIndex=kSnapshotSlots;
  const Snapshot* snapshot=nullptr;
  SnapshotLease()=default;
  SnapshotLease(const BrowserIdentityReader* o,uint32_t idx,const Snapshot* s):owner(o),slotIndex(idx),snapshot(s){}
  SnapshotLease(const SnapshotLease&)=delete;
  SnapshotLease& operator=(const SnapshotLease&)=delete;
  SnapshotLease(SnapshotLease&& other) noexcept : owner(other.owner),slotIndex(other.slotIndex),snapshot(other.snapshot){
   other.owner=nullptr;other.slotIndex=kSnapshotSlots;other.snapshot=nullptr;
  }
  SnapshotLease& operator=(SnapshotLease&& other) noexcept {
   if(this!=&other){reset();owner=other.owner;slotIndex=other.slotIndex;snapshot=other.snapshot;other.owner=nullptr;other.slotIndex=kSnapshotSlots;other.snapshot=nullptr;}
   return *this;
  }
  explicit operator bool() const {return snapshot!=nullptr;}
  void reset(){
   if(owner&&slotIndex<kSnapshotSlots)owner->snapshots[slotIndex].state.fetch_sub(1,std::memory_order_release);
   owner=nullptr;slotIndex=kSnapshotSlots;snapshot=nullptr;
  }
  ~SnapshotLease(){reset();}
 };
 std::wstring path;uint64_t leaseNs=500000000;std::thread worker;HANDLE stop=CreateEventW(nullptr,TRUE,FALSE,nullptr);
 std::array<Snapshot,kSnapshotSlots> snapshots{};
 std::atomic<uint64_t> published{0};
 uint32_t lastWrittenSlot=kSnapshotSlots-1;
 std::atomic<bool> started{false};
 std::atomic<uint64_t> updates{0},rejected{0};
 static uint64_t birth(HANDLE p){FILETIME c,e,k,u;if(!GetProcessTimes(p,&c,&e,&k,&u))return 0;ULARGE_INTEGER n;n.LowPart=c.dwLowDateTime;n.HighPart=c.dwHighDateTime;return n.QuadPart;}
 bool active() const {return started.load(std::memory_order_acquire);}
 uint64_t snapshot_generation() const {return published.load(std::memory_order_acquire)>>kSlotBits;}
 bool publish_snapshot(const BrowserIdentityRecord* items,uint32_t count){
  if(count>kMaxRecords)count=static_cast<uint32_t>(kMaxRecords);
  const uint64_t currentPub=published.load(std::memory_order_relaxed);
  const uint32_t activeIdx=currentPub?static_cast<uint32_t>(currentPub&kSlotMask):kSnapshotSlots;
  uint32_t chosen=kSnapshotSlots;
  for(uint32_t offset=1;offset<=kSnapshotSlots;++offset){
   const uint32_t idx=(lastWrittenSlot+offset)%kSnapshotSlots;
   if(idx==activeIdx)continue;
   uint32_t expected=0;
   if(snapshots[idx].state.compare_exchange_strong(expected,kWriterBit,std::memory_order_acq_rel,std::memory_order_relaxed)){
    chosen=idx;break;
   }
  }
  if(chosen==kSnapshotSlots&&activeIdx<kSnapshotSlots){
   uint32_t expected=0;
   if(snapshots[activeIdx].state.compare_exchange_strong(expected,kWriterBit,std::memory_order_acq_rel,std::memory_order_relaxed)){
    chosen=activeIdx;
   }
  }
  if(chosen==kSnapshotSlots)return false;
  const uint64_t nextGen=(currentPub>>kSlotBits)+1;
  auto& slot=snapshots[chosen];
  if(count&&items)memcpy(slot.records.data(),items,count*sizeof(BrowserIdentityRecord));
  slot.count=count;
  slot.generation=nextGen;
  slot.state.store(0,std::memory_order_release);
  lastWrittenSlot=chosen;
  published.store((nextGen<<kSlotBits)|chosen,std::memory_order_release);
  return true;
 }
 SnapshotLease acquire_snapshot() const {
  if(!started.load(std::memory_order_acquire))return {};
  for(int attempt=0;attempt<kMaxClaimAttempts;++attempt){
   const uint64_t pub=published.load(std::memory_order_acquire);
   if(!pub)return {};
   const uint32_t idx=static_cast<uint32_t>(pub&kSlotMask);
   auto& slot=snapshots[idx];
   uint32_t s=slot.state.load(std::memory_order_relaxed);
   if((s&kWriterBit)!=0||(s&kReaderMask)==kReaderMask)continue;
   if(slot.state.compare_exchange_weak(s,s+1,std::memory_order_acquire,std::memory_order_relaxed)){
    return SnapshotLease(this,idx,&slot);
   }
  }
  return {};
 }
 bool start(const wchar_t*file,uint32_t leaseMs){if(worker.joinable()||!file||!*file||leaseMs<100||leaseMs>5000)return false;path=file;leaseNs=(uint64_t)leaseMs*1000000;started.store(true,std::memory_order_release);worker=std::thread([this]{run();});return true;}
 void run(){
  std::vector<BYTE> data(32+128*96);
  std::map<uint32_t,std::pair<HANDLE,uint64_t>> processes;
  std::array<BrowserIdentityRecord,kMaxRecords> cachedRecords{};
  std::array<BrowserIdentityRecord,kMaxRecords> lastPublished{};
  std::array<BrowserIdentityRecord,kMaxRecords> next{};
  uint32_t cachedCount=0,lastPublishedCount=0;
  uint64_t cachedPublishedQpcNs=0;
  bool hasFileMeta=false;
  BY_HANDLE_FILE_INFORMATION lastFileInfo{};
  uint64_t lastFileSize=0;
  while(WaitForSingleObject(stop,0)!=WAIT_OBJECT_0){
   HANDLE file=CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,nullptr,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,nullptr);
   if(file==INVALID_HANDLE_VALUE){
    hasFileMeta=false;cachedCount=0;cachedPublishedQpcNs=0;
   }else{
    BY_HANDLE_FILE_INFORMATION fileInfo{};
    const bool haveInfo=GetFileInformationByHandle(file,&fileInfo)!=0;
    if(haveInfo&&(fileInfo.dwFileAttributes&FILE_ATTRIBUTE_DIRECTORY)!=0){
     CloseHandle(file);
     hasFileMeta=false;cachedCount=0;cachedPublishedQpcNs=0;
    }else{
     const uint64_t fileSize=haveInfo?((static_cast<uint64_t>(fileInfo.nFileSizeHigh)<<32)|fileInfo.nFileSizeLow):0;
     const bool metaUnchanged=haveInfo&&hasFileMeta&&
      fileInfo.dwVolumeSerialNumber==lastFileInfo.dwVolumeSerialNumber&&
      fileInfo.nFileIndexHigh==lastFileInfo.nFileIndexHigh&&
      fileInfo.nFileIndexLow==lastFileInfo.nFileIndexLow&&
      fileInfo.ftLastWriteTime.dwLowDateTime==lastFileInfo.ftLastWriteTime.dwLowDateTime&&
      fileInfo.ftLastWriteTime.dwHighDateTime==lastFileInfo.ftLastWriteTime.dwHighDateTime&&
      fileSize==lastFileSize;
     if(metaUnchanged){
      CloseHandle(file);
     }else{
      DWORD size=GetFileSize(file,nullptr),got=0;
      const bool sizeValid=size>=32&&size<=data.size();
      const bool readOk=sizeValid&&ReadFile(file,data.data(),size,&got,nullptr)&&got==size;
      CloseHandle(file);
      if(readOk){
       auto* h=reinterpret_cast<const BrowserIdentityHeader*>(data.data());
       const uint64_t now=pcm_qpc_ns();
       if(h->magic==BROWSER_IDENTITY_MAGIC&&h->version==BROWSER_IDENTITY_VERSION&&h->count<=kMaxRecords&&
          h->recordSize==sizeof(BrowserIdentityRecord)&&size==32+h->count*sizeof(BrowserIdentityRecord)&&
          h->publishedQpcNs<=now&&now-h->publishedQpcNs<=leaseNs){
        auto* r=reinterpret_cast<const BrowserIdentityRecord*>(data.data()+32);
        cachedCount=0;
        for(uint32_t i=0;i<h->count;i++){
         const auto& v=r[i];
         if(!v.sourcePid||!v.tag.tabId||!v.tag.generation||!v.tag.browserPid||(!v.tag.sourceKeyHi&&!v.tag.sourceKeyLo)||
            v.validatedQpcNs>now||now-v.validatedQpcNs>leaseNs)continue;
         if(cachedCount<kMaxRecords)cachedRecords[cachedCount++]=v;
        }
        cachedPublishedQpcNs=h->publishedQpcNs;
        if(haveInfo&&fileSize==size){hasFileMeta=true;lastFileInfo=fileInfo;lastFileSize=fileSize;}
        else hasFileMeta=false;
        updates++;
       }else{
        hasFileMeta=false;cachedCount=0;cachedPublishedQpcNs=0;rejected++;
       }
      }else{
       hasFileMeta=false;cachedCount=0;cachedPublishedQpcNs=0;rejected++;
      }
     }
    }
   }
   uint32_t nextCount=0;
   if(cachedCount>0){
    const uint64_t now=pcm_qpc_ns();
    if(cachedPublishedQpcNs<=now&&now-cachedPublishedQpcNs<=leaseNs){
     for(uint32_t i=0;i<cachedCount;i++){
      const auto& v=cachedRecords[i];
      if(v.validatedQpcNs>now||now-v.validatedQpcNs>leaseNs)continue;
      auto it=processes.find(v.sourcePid);
      if(it==processes.end()||WaitForSingleObject(it->second.first,0)==WAIT_OBJECT_0){
       if(it!=processes.end()){CloseHandle(it->second.first);processes.erase(it);}
       HANDLE p=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION|SYNCHRONIZE,FALSE,v.sourcePid);
       if(p)it=processes.emplace(v.sourcePid,std::make_pair(p,birth(p))).first;
       else continue;
      }
      if(it->second.second==v.sourceStarted&&nextCount<kMaxRecords)next[nextCount++]=v;
     }
    }else{
     cachedCount=0;cachedPublishedQpcNs=0;
    }
   }
   const bool changed=nextCount!=lastPublishedCount||
    (nextCount>0&&memcmp(next.data(),lastPublished.data(),nextCount*sizeof(BrowserIdentityRecord))!=0);
   if(changed&&publish_snapshot(next.data(),nextCount)){
    if(nextCount>0)memcpy(lastPublished.data(),next.data(),nextCount*sizeof(BrowserIdentityRecord));
    lastPublishedCount=nextCount;
   }
   WaitForSingleObject(stop,50);
  }
  for(auto& [pid,p]:processes)CloseHandle(p.first);
 }
 BrowserIdentityTag lookup_at(uint32_t host,uint32_t source,uint64_t queue,uint64_t mapping,uint64_t control,uint64_t now,uint64_t& validatedQpcNs,uint64_t& snapshotGen) const {
  validatedQpcNs=0;snapshotGen=0;
  auto lease=acquire_snapshot();
  if(!lease)return BrowserIdentityTag{};
  const auto& slot=*lease.snapshot;
  const uint32_t count=slot.count<=kMaxRecords?slot.count:0;
  BrowserIdentityTag result{};uint64_t matchedValidated=0;unsigned matches=0;
  for(uint32_t i=0;i<count;++i){
   const auto& r=slot.records[i];
   if(r.hostPid==host&&r.sourcePid==source&&r.queue==queue&&r.mapping==mapping&&r.control==control&&r.validatedQpcNs<=now&&now-r.validatedQpcNs<=leaseNs){
    result=r.tag;matchedValidated=r.validatedQpcNs;matches++;
   }
  }
  snapshotGen=slot.generation;
  if(matches==1){validatedQpcNs=matchedValidated;return result;}
  return BrowserIdentityTag{};
 }
 BrowserIdentityTag lookup(uint32_t host,uint32_t source,uint64_t queue,uint64_t mapping,uint64_t control) const {
  if(!started.load(std::memory_order_acquire))return BrowserIdentityTag{};
  uint64_t validatedQpcNs=0,snapshotGen=0;
  return lookup_at(host,source,queue,mapping,control,pcm_qpc_ns(),validatedQpcNs,snapshotGen);
 }
 ~BrowserIdentityReader(){SetEvent(stop);if(worker.joinable())worker.join();CloseHandle(stop);}
};
