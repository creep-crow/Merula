// SPDX-License-Identifier: GPL-3.0-only
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#include "asio_output_c.h"
#include "asio_backend.h"
#include "audio_platform.h"
#include "audio_scheduling.h"
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstring>
#include <limits>
#include <new>
#include <vector>
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
static std::atomic<std::uint32_t> ownerScheduling{0};
extern "C" __declspec(dllexport) std::uint32_t nsp_test_owner_mmcss(){return ownerScheduling.load();}
#endif

struct nsp_asio_context {
    // Apartment-registered ASIO drivers (including DVS) expose a private IASIO
    // interface without a COM marshaler. Activate directly on the owner STA.
    spatial::ComApartment apartment{COINIT_APARTMENTTHREADED};
    DWORD thread{GetCurrentThreadId()};
    spatial::InterleavedPcmQueue queue;
    spatial::AsioRenderer device;
    spatial::WinHandle wakeEvent{CreateEventW(nullptr, FALSE, FALSE, nullptr)};
    std::unique_ptr<spatial::AudioScheduling> scheduling;
    bool primed{}, complete{}, faulted{}, stopped{};
    explicit nsp_asio_context(const spatial::AsioDeviceConfig& config, bool clockSync)
        : queue(config.sourceChannels), device(config) {
        if (!wakeEvent.IsValid()) throw std::runtime_error("Failed to create ASIO wake event");
        device.EnableClockSync(clockSync);
    }
};
namespace {
SRWLOCK activeHandlesLock = SRWLOCK_INIT;
std::vector<nsp_asio_context*> activeHandles;
struct SrwSharedLock {
    SRWLOCK& lock;
    explicit SrwSharedLock(SRWLOCK& value) noexcept : lock(value) { AcquireSRWLockShared(&lock); }
    ~SrwSharedLock() noexcept { ReleaseSRWLockShared(&lock); }
    SrwSharedLock(const SrwSharedLock&) = delete;
    SrwSharedLock& operator=(const SrwSharedLock&) = delete;
};
struct SrwExclusiveLock {
    SRWLOCK& lock;
    explicit SrwExclusiveLock(SRWLOCK& value) noexcept : lock(value) { AcquireSRWLockExclusive(&lock); }
    ~SrwExclusiveLock() noexcept { ReleaseSRWLockExclusive(&lock); }
    SrwExclusiveLock(const SrwExclusiveLock&) = delete;
    SrwExclusiveLock& operator=(const SrwExclusiveLock&) = delete;
};
thread_local char errorText[1024]{};
int32_t Fail(int32_t code, const char* message) noexcept {
    const auto size=std::min(std::strlen(message),sizeof(errorText)-1);
    std::memcpy(errorText,message,size);errorText[size]=0;return code;
}
template<class F> int32_t Guard(F&& action) noexcept {
    errorText[0]=0;
    try { return action(); }
    catch(const std::bad_alloc&) { return Fail(NSP_ASIO_NO_MEMORY,"ASIO module allocation failed"); }
    catch(const spatial::AsioRateUnsupported& e) { return Fail(NSP_ASIO_RATE_UNSUPPORTED,e.what()); }
    catch(const std::exception& e) { return Fail(NSP_ASIO_DEVICE_ERROR,e.what()); }
    catch(...) { return Fail(NSP_ASIO_DEVICE_ERROR,"Unknown ASIO module failure"); }
}
int32_t Check(nsp_asio_handle h, bool allowFault=false) noexcept {
    if(!h)return Fail(NSP_ASIO_INVALID,"Null ASIO handle");
    if(h->thread!=GetCurrentThreadId())return Fail(NSP_ASIO_STATE,"ASIO handle used on a different thread");
    if(!allowFault&&(h->faulted||h->stopped))return Fail(NSP_ASIO_STATE,"ASIO session is faulted or stopped");
    return NSP_ASIO_OK;
}
template<class F> int32_t DeviceCall(nsp_asio_handle h,F&& action) {
    // Driver failures latch. Only observation and shutdown remain available.
    try { action();return NSP_ASIO_OK; }
    catch(...) { h->device.MuteAfterFault();h->faulted=true;throw; }
}
std::wstring DriverId(const char* text) {
    if(!text)throw std::invalid_argument("Null ASIO driver id");
    std::size_t length=0;while(length<4096&&text[length])++length;
    if(!length||length==4096)throw std::invalid_argument("Invalid ASIO driver id length");
    const int count=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,text,static_cast<int>(length),nullptr,0);
    if(!count)throw std::invalid_argument("Invalid UTF-8 ASIO driver id");
    std::wstring value(count,L'\0');
    if(MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,text,static_cast<int>(length),value.data(),count)!=count)
        throw std::invalid_argument("Invalid UTF-8 ASIO driver id");
    return value;
}
}
uint32_t nsp_asio_abi_version(void){return NSP_ASIO_ABI_VERSION;}
int32_t nsp_asio_open(const nsp_asio_config* c,nsp_asio_handle* out){
    return Guard([&]() -> int32_t {
        if(!out)return Fail(NSP_ASIO_INVALID,"Null output handle");
        if(*out)return Fail(NSP_ASIO_STATE,"Output handle must be null");
        *out=nullptr;
        if(!c||c->struct_size!=sizeof(*c)||c->abi_version!=NSP_ASIO_ABI_VERSION||
           !c->source_channels||c->source_channels>32||!c->output_channels||c->output_channels>32||
           !c->source_channel_indices||!c->driver_id_utf8||(c->flags&~(NSP_ASIO_CLOCK_SYNC|NSP_ASIO_REOPEN_ON_RESET|NSP_ASIO_BINAURAL_RATE|NSP_ASIO_LOW_LATENCY_JIT))||
           c->device_buffer_frames<0||!std::isfinite(c->device_sample_rate)||
           (c->device_sample_rate!=0&&(c->device_sample_rate<8000||c->device_sample_rate>384000)))
            return Fail(NSP_ASIO_INVALID,"Invalid ASIO config size, version or fields");
        spatial::AsioDeviceConfig config;
        config.binauralRate=(c->flags&NSP_ASIO_BINAURAL_RATE)!=0;
        if(config.binauralRate && (c->source_channels!=2 || c->output_channels!=2 ||
                                   !spatial::IsBinauralAsioRate(c->device_sample_rate)))
            return Fail(NSP_ASIO_INVALID,"Binaural ASIO requires stereo at a supported device rate");
        try { config.endpointFilter=DriverId(c->driver_id_utf8); }
        catch(const std::invalid_argument& e){return Fail(NSP_ASIO_INVALID,e.what());}
        if(!spatial::IsAsioEndpoint(config.endpointFilter))return Fail(NSP_ASIO_INVALID,"Expected asio: driver id");
        config.name=L"NSP ASIO";config.sourceChannels=c->source_channels;
        for(uint32_t i=0;i<c->output_channels;++i){
            if(c->source_channel_indices[i]>=c->source_channels)return Fail(NSP_ASIO_INVALID,"Invalid source channel");
            config.sourceChannelIndices.push_back(c->source_channel_indices[i]);
            if(c->physical_channels){
                if(c->physical_channels[i]<0||c->physical_channels[i]>255||
                   std::find(config.physicalChannels.begin(),config.physicalChannels.end(),c->physical_channels[i])!=config.physicalChannels.end())
                    return Fail(NSP_ASIO_INVALID,"Invalid or duplicate physical channel");
                config.physicalChannels.push_back(c->physical_channels[i]);
            }
        }
        config.asioBufferFrames=c->device_buffer_frames;config.asioSampleRate=c->device_sample_rate;
        config.reopenOnReset=(c->flags&NSP_ASIO_REOPEN_ON_RESET)!=0;
        config.lowLatencyJit=(c->flags&NSP_ASIO_LOW_LATENCY_JIT)!=0;
        auto ctx = std::make_unique<nsp_asio_context>(config, (c->flags & NSP_ASIO_CLOCK_SYNC) != 0);
        {
            SrwExclusiveLock guard(activeHandlesLock);
            activeHandles.push_back(ctx.get());
        }
        *out = ctx.release();
        return NSP_ASIO_OK;
    });
}
int32_t nsp_asio_start(nsp_asio_handle h){return Guard([&]{
    if(auto e=Check(h))return e;
    return DeviceCall(h,[&]{
        if(!h->device.IsStarted()) {
            auto scheduling=std::make_unique<spatial::AudioScheduling>();
            h->device.Start();
#ifdef NSP_ASIO_NETWORK_RETURN_TEST
            ownerScheduling=(scheduling->Enabled()?1u:0u)|(scheduling->PrioritySet()?2u:0u)|(scheduling->TimerEnabled()?4u:0u);
#endif
            h->scheduling=std::move(scheduling);
        }
    });
});}
int32_t nsp_asio_submit(nsp_asio_handle h,uint64_t first,const float* samples,uint32_t frames){return Guard([&]() -> int32_t {
    if(auto e=Check(h))return e;
    if(h->complete)return Fail(NSP_ASIO_STATE,"Input already complete");
    if(!samples||!frames||frames>192000||first!=h->queue.EndFrame()||first>UINT64_MAX-frames)
        return Fail(NSP_ASIO_INVALID,"Invalid PCM length or non-contiguous frame index");
    const auto count=static_cast<std::size_t>(frames)*h->queue.Channels();
    if(!std::all_of(samples,samples+count,[](float v){return std::isfinite(v);}))
        return Fail(NSP_ASIO_INVALID,"Nonfinite PCM input");
    return DeviceCall(h,[&]{h->queue.AppendFloat(samples,frames,true);});
});}
int32_t nsp_asio_prime(nsp_asio_handle h){return Guard([&]() -> int32_t {
    if(auto e=Check(h))return e;
    if(h->primed||!h->queue.EndFrame())return Fail(NSP_ASIO_STATE,"Prime requires PCM and an unprimed session");
    return DeviceCall(h,[&]{h->device.Prime(h->queue);h->primed=true;});
});}
int32_t nsp_asio_service(nsp_asio_handle h){return nsp_asio_service_wait(h,0);}
int32_t nsp_asio_service_wait(nsp_asio_handle h,uint32_t timeout_ms){return Guard([&]{
    if(auto e=Check(h))return e;
    if(timeout_ms>1000)return Fail(NSP_ASIO_INVALID,"ASIO callback wait must be between 0 and 1000 ms");
    if(!h->device.IsStarted())return Fail(NSP_ASIO_STATE,"Start device before service");
    return DeviceCall(h,[&]{h->device.Service(h->queue,h->primed&&!h->complete,timeout_ms,h->wakeEvent.Get());h->device.DiscardConsumed(h->queue);});
});}
int32_t nsp_asio_signal_wake(nsp_asio_handle h){return Guard([&]() -> int32_t {
    if(!h)return Fail(NSP_ASIO_INVALID,"Null ASIO handle");
    SrwSharedLock guard(activeHandlesLock);
    const auto it=std::find(activeHandles.begin(),activeHandles.end(),h);
    if(it==activeHandles.end()||!h->wakeEvent.IsValid())
        return Fail(NSP_ASIO_STATE,"ASIO handle is closed or invalid");
    if(!SetEvent(h->wakeEvent.Get()))
        return Fail(NSP_ASIO_DEVICE_ERROR,"Failed to signal ASIO wake event");
    return NSP_ASIO_OK;
});}
int32_t nsp_asio_finish_input(nsp_asio_handle h){return Guard([&]{
    if(auto e=Check(h))return e;
    h->device.SetInputComplete();h->complete=true;return int32_t(NSP_ASIO_OK);
});}
int32_t nsp_asio_hold(nsp_asio_handle h,uint32_t enabled){return Guard([&]() -> int32_t {
    if(auto e=Check(h))return e;
    if(enabled>1||!h->primed)return Fail(NSP_ASIO_STATE,"Hold requires primed playback and a boolean value");
    return DeviceCall(h,[&]{h->device.Hold(enabled!=0);});
});}
int32_t nsp_asio_get_stats(nsp_asio_handle h,nsp_asio_stats* out){return Guard([&]() -> int32_t {
    if(auto e=Check(h,true))return e;
    if(!out||out->struct_size!=sizeof(*out))return Fail(NSP_ASIO_INVALID,"Invalid stats size");
    const auto s=h->device.ScalarStats();
    nsp_asio_stats result{};result.struct_size=sizeof(result);result.abi_version=NSP_ASIO_ABI_VERSION;
    result.started=h->device.IsStarted();result.primed=h->primed;result.input_complete=h->complete;
    result.faulted=h->faulted;result.stopped=h->stopped;result.drained=h->device.IsDrained(h->queue);
    result.submitted_frames=h->queue.EndFrame();result.buffered_source_frames=h->device.BufferedFrames(h->queue);
    result.required_write_frame=h->device.RequiredWriteFrame();result.callbacks=s.callbacks;result.starvation_frames=s.starvationFrames;
    if(!h->faulted&&!h->device.FormatPending()){
        result.device_buffer_frames=s.bufferFrames;
        result.device_sample_rate=s.sampleRate;
    }
    result.minimum_prime_frames=h->device.MaximumBufferFrames();
    result.source_frame=s.sourceFrame;*out=result;return NSP_ASIO_OK;
});}
int32_t nsp_asio_get_device_frames(nsp_asio_handle h,uint64_t* frames,double* seconds,
                                   uint32_t* lookahead){return Guard([&]() -> int32_t {
    if(auto e=Check(h,true))return e;
    if(!frames||!seconds||!lookahead)return Fail(NSP_ASIO_INVALID,"Device frames, duration and lookahead required");
    *frames=h->device.DeviceFrames(*seconds);
    *lookahead=h->faulted||h->device.FormatPending()?0:h->device.ResamplerLookaheadSourceFrames();
    return NSP_ASIO_OK;
});}
int32_t nsp_asio_stop(nsp_asio_handle h){return Guard([&]{
    if(auto e=Check(h,true))return e;
    return DeviceCall(h,[&]{
        struct StopGuard {
            nsp_asio_handle handle;
            ~StopGuard() noexcept { handle->stopped=true; handle->scheduling.reset(); }
        } cleanup{h};
        h->device.Stop();
    });
});}
int32_t nsp_asio_close(nsp_asio_handle* h){return Guard([&]() -> int32_t {
    if(!h)return Fail(NSP_ASIO_INVALID,"Null handle pointer");
    if(!*h)return NSP_ASIO_OK;
    if(auto e=Check(*h,true))return e;
    if((*h)->device.IsStarted()&&!(*h)->faulted&&!(*h)->stopped)return Fail(NSP_ASIO_STATE,"Stop device before close");
    {
        SrwExclusiveLock guard(activeHandlesLock);
        activeHandles.erase(std::remove(activeHandles.begin(), activeHandles.end(), *h), activeHandles.end());
    }
    delete *h;*h=nullptr;return NSP_ASIO_OK;
});}
#ifdef SPATIAL_AUDIO_ASIO_TESTING
extern "C" uint32_t nsp_asio_test_has_scheduling(nsp_asio_handle h){return h&&h->scheduling?1u:0u;}
extern "C" uint64_t nsp_asio_test_fill_count(nsp_asio_handle h){return h?h->device.TestFillCount():0u;}
#endif
uint32_t nsp_asio_last_error(char* out,uint32_t capacity){
    const auto length=std::strlen(errorText);
    if(out&&capacity){const auto count=std::min(length,static_cast<std::size_t>(capacity-1));std::memcpy(out,errorText,count);out[count]=0;}
    return static_cast<uint32_t>(length+1);
}
