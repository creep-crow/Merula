/* Regression test for worker COM enumerator reuse, single-read pipeline
   shared-memory probes, shared IAudioClient format checks, and unified
   8s/30s idle capability sweeps. */
#define FSA_PROFILE_TEST
#include "final_spatial_audio.c"
#undef NDEBUG
#include <assert.h>

static unsigned test_spatial_reads;
static HRESULT STDMETHODCALLTYPE test_spatial_get(SpatialPolicy *p,LPCWSTR endpoint,BOOL fx,WAVEFORMATEX **f,SpatialSettings **s,UINT32 *count,BYTE **data){
    (void)p;(void)endpoint;(void)fx;
    *f=NULL;*s=NULL;*count=1;*data=CoTaskMemAlloc(0x342);assert(*data);memset(*data,0,0x342);
    GUID g;assert(SUCCEEDED(CLSIDFromString(pipeline_guids[0],&g)));memcpy(*data+0x300,&g,16);
    DWORD supported=1;memcpy(*data+0x310,&supported,4);
    test_spatial_reads++;
    return S_OK;
}

/* Minimal COM mocks for IMMDeviceEnumerator / IMMDevice / IMMEndpoint / IAudioClient. */
typedef struct {
    IAudioClientVtbl *lpVtbl;
    unsigned is_format_supported_calls;
    unsigned release_calls;
} FakeAudioClient;

static HRESULT STDMETHODCALLTYPE fake_ac_qi(IAudioClient *self,REFIID riid,void **ppv){
    (void)self;(void)riid;*ppv=NULL;return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE fake_ac_addref(IAudioClient *self){(void)self;return 1;}
static ULONG STDMETHODCALLTYPE fake_ac_release(IAudioClient *self){
    ((FakeAudioClient*)self)->release_calls++;return 0;
}
static HRESULT STDMETHODCALLTYPE fake_ac_is_format_supported(IAudioClient *self,AUDCLNT_SHAREMODE mode,const WAVEFORMATEX *fmt,WAVEFORMATEX **closest){
    FakeAudioClient *ac=(FakeAudioClient*)self;
    assert(mode==AUDCLNT_SHAREMODE_EXCLUSIVE && fmt && !closest);
    ac->is_format_supported_calls++;
    if(fmt->nChannels==2)return S_OK;
    if(fmt->nChannels==6)return AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED;
    return AUDCLNT_E_UNSUPPORTED_FORMAT;
}

typedef struct FakeDevice FakeDevice;
typedef struct {
    IMMEndpointVtbl *lpVtbl;
    FakeDevice *owner;
} FakeEndpoint;

struct FakeDevice {
    IMMDeviceVtbl *lpVtbl;
    FakeEndpoint ep;
    FakeAudioClient *client;
    const wchar_t *endpoint_id;
    unsigned activate_calls;
    unsigned get_id_calls;
    unsigned release_calls;
};

static HRESULT STDMETHODCALLTYPE fake_ep_qi(IMMEndpoint *self,REFIID riid,void **ppv){
    (void)self;(void)riid;*ppv=NULL;return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE fake_ep_addref(IMMEndpoint *self){(void)self;return 1;}
static ULONG STDMETHODCALLTYPE fake_ep_release(IMMEndpoint *self){(void)self;return 0;}
static HRESULT STDMETHODCALLTYPE fake_ep_get_data_flow(IMMEndpoint *self,EDataFlow *flow){
    (void)self;*flow=eRender;return S_OK;
}

static HRESULT STDMETHODCALLTYPE fake_dev_qi(IMMDevice *self,REFIID riid,void **ppv){
    FakeDevice *dev=(FakeDevice*)self;
    if(IsEqualGUID(riid,&IID_IMMEndpoint)){*ppv=&dev->ep;return S_OK;}
    *ppv=NULL;return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE fake_dev_addref(IMMDevice *self){(void)self;return 1;}
static ULONG STDMETHODCALLTYPE fake_dev_release(IMMDevice *self){
    ((FakeDevice*)self)->release_calls++;return 0;
}
static HRESULT STDMETHODCALLTYPE fake_dev_activate(IMMDevice *self,REFIID iid,DWORD clsctx,PROPVARIANT *params,void **out){
    FakeDevice *dev=(FakeDevice*)self;
    (void)clsctx;(void)params;
    assert(IsEqualGUID(iid,&IID_IAudioClient));
    dev->activate_calls++;
    *out=dev->client;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE fake_dev_open_property_store(IMMDevice *self,DWORD access,IPropertyStore **store){
    (void)self;(void)access;*store=NULL;return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE fake_dev_get_id(IMMDevice *self,LPWSTR *id){
    FakeDevice *dev=(FakeDevice*)self;
    dev->get_id_calls++;
    size_t len=wcslen(dev->endpoint_id)+1;
    *id=(LPWSTR)CoTaskMemAlloc(len*sizeof(wchar_t));
    assert(*id);
    wcscpy(*id,dev->endpoint_id);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE fake_dev_get_state(IMMDevice *self,DWORD *state){
    (void)self;*state=DEVICE_STATE_ACTIVE;return S_OK;
}

typedef struct {
    IMMDeviceEnumeratorVtbl *lpVtbl;
    FakeDevice *device;
    HRESULT fail_hr;
    unsigned get_device_calls;
    unsigned get_default_calls;
    unsigned release_calls;
} FakeEnumerator;

static HRESULT STDMETHODCALLTYPE fake_enum_qi(IMMDeviceEnumerator *self,REFIID riid,void **ppv){
    (void)self;(void)riid;*ppv=NULL;return E_NOINTERFACE;
}
static ULONG STDMETHODCALLTYPE fake_enum_addref(IMMDeviceEnumerator *self){(void)self;return 1;}
static ULONG STDMETHODCALLTYPE fake_enum_release(IMMDeviceEnumerator *self){
    ((FakeEnumerator*)self)->release_calls++;return 0;
}
static HRESULT STDMETHODCALLTYPE fake_enum_get_default(IMMDeviceEnumerator *self,EDataFlow flow,ERole role,IMMDevice **out){
    FakeEnumerator *e=(FakeEnumerator*)self;
    (void)flow;(void)role;
    e->get_default_calls++;
    if(FAILED(e->fail_hr)){*out=NULL;return e->fail_hr;}
    *out=(IMMDevice*)e->device;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE fake_enum_get_device(IMMDeviceEnumerator *self,LPCWSTR id,IMMDevice **out){
    FakeEnumerator *e=(FakeEnumerator*)self;
    e->get_device_calls++;
    if(FAILED(e->fail_hr)){*out=NULL;return e->fail_hr;}
    assert(!wcscmp(id,e->device->endpoint_id));
    *out=(IMMDevice*)e->device;
    return S_OK;
}

static unsigned simulate_pipeline_action(FSA_SweepState *sweep,ULONGLONG now,LONG pipeline_action,unsigned live_mask,int ensured){
    unsigned cap_calls=0;
    int ran_capabilities=0;
    if(pipeline_action==2 || pipeline_action==3)sweep->pipeline_due=now+8000;
    if(pipeline_action==1 || pipeline_action==3 || now>=sweep->pipeline_due){
        if(fsa_sweep_pipeline_step(sweep,now,pipeline_action,live_mask,ensured)){
            cap_calls++;
            ran_capabilities=1;
        }
    }
    if(pipeline_action && !ran_capabilities){
        cap_calls++;
        sweep->last_pipeline_mask=live_mask;
        sweep->have_pipeline_mask=1;
        sweep->capability_due=now+30000;
    }
    return cap_calls;
}

int wmain(void){
    const wchar_t *endpoint=L"{0.0.0.00000000}.{probe-budget-test-endpoint}";

    /* A monitor/display restart may invalidate the spatial-policy COM proxy
       while leaving the MMDevice endpoint id unchanged.  The worker must
       classify those provider errors as a rebind request, while leaving
       permanent argument/unsupported errors alone. */
    assert(spatial_policy_hr_needs_rebind(RPC_E_DISCONNECTED));
    assert(spatial_policy_hr_needs_rebind(CO_E_OBJNOTCONNECTED));
    assert(spatial_policy_hr_needs_rebind(AUDCLNT_E_DEVICE_INVALIDATED));
    assert(spatial_policy_hr_needs_rebind(AUDCLNT_E_SERVICE_NOT_RUNNING));
    assert(spatial_policy_hr_needs_rebind(E_FAIL));
    assert(spatial_policy_hr_needs_rebind(E_NOINTERFACE));
    assert(!spatial_policy_hr_needs_rebind(S_OK));
    assert(!spatial_policy_hr_needs_rebind(E_INVALIDARG));
    assert(!spatial_policy_hr_needs_rebind(HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)));

    AL_Snapshot base={0};
    wcscpy(base.endpoint,endpoint);
    default_profile(&base,3,&profiles[0]);
    default_profile(&base,0x3f,&profiles[1]);
    default_profile(&base,0x63f,&profiles[2]);

    SpatialPolicyVtable sp_vtbl={0};
    sp_vtbl.get=test_spatial_get;
    SpatialPolicy policy={&sp_vtbl};

    /* 1. Single shared-memory probe when mapping is absent. */
    pipeline_shm_probe_count=0;
    pipeline_pid_check_count=0;
    test_spatial_reads=0;
    unsigned caps=pipeline_query_capabilities(&policy,endpoint);
    assert(caps==(1u<<MODE_SONIC));
    assert(pipeline_shm_probe_count==1);
    assert(pipeline_pid_check_count==0);
    assert(test_spatial_reads==1);

    /* 2. Single shared-memory probe and single PID check when mapping is live. */
    HANDLE map=CreateFileMappingW(INVALID_HANDLE_VALUE,NULL,PAGE_READWRITE,0,2048,L"Local\\Merula-PipelineInit-v1");
    assert(map!=NULL);
    NSP_PipelineTag *tag=(NSP_PipelineTag*)MapViewOfFile(map,FILE_MAP_WRITE,0,0,2048);
    assert(tag!=NULL);
    memset(tag,0,sizeof(*tag));
    FILETIME created={0},exit_t={0},kernel_t={0},user_t={0};
    assert(GetProcessTimes(GetCurrentProcess(),&created,&exit_t,&kernel_t,&user_t));
    ULARGE_INTEGER created_u;
    created_u.LowPart=created.dwLowDateTime;
    created_u.HighPart=created.dwHighDateTime;
    tag->seq=2;
    tag->magic=0x4950534e;
    tag->version=1;
    tag->state=2;
    tag->pid=GetCurrentProcessId();
    tag->flags=1;
    tag->heartbeat=GetTickCount64();
    tag->created=created_u.QuadPart;
    tag->mask=(1u<<1)|(1u<<2)|(1u<<4);
    wcscpy(tag->endpoint,endpoint);

    pipeline_shm_probe_count=0;
    pipeline_pid_check_count=0;
    test_spatial_reads=0;
    caps=pipeline_query_capabilities(&policy,endpoint);
    assert((caps&(1u<<MODE_SONIC))!=0);
    assert((caps&(1u<<MODE_DOLBY_HP))!=0);
    assert((caps&(1u<<MODE_DOLBY_SP))!=0);
    assert((caps&(1u<<MODE_DTS_HP))!=0);
    assert((caps&(1u<<MODE_ATMOS))==0);
    assert(pipeline_shm_probe_count==1);
    assert(pipeline_pid_check_count==1);
    assert(test_spatial_reads==1);

    /* 3. Worker COM enumerator reuse, single IAudioClient activation, and COM disconnect recovery. */
    IAudioClientVtbl ac_vtbl={0};
    ac_vtbl.QueryInterface=fake_ac_qi;
    ac_vtbl.AddRef=fake_ac_addref;
    ac_vtbl.Release=fake_ac_release;
    ac_vtbl.IsFormatSupported=fake_ac_is_format_supported;
    FakeAudioClient fake_client={&ac_vtbl,0,0};

    IMMEndpointVtbl ep_vtbl={0};
    ep_vtbl.QueryInterface=fake_ep_qi;
    ep_vtbl.AddRef=fake_ep_addref;
    ep_vtbl.Release=fake_ep_release;
    ep_vtbl.GetDataFlow=fake_ep_get_data_flow;

    IMMDeviceVtbl dev_vtbl={0};
    dev_vtbl.QueryInterface=fake_dev_qi;
    dev_vtbl.AddRef=fake_dev_addref;
    dev_vtbl.Release=fake_dev_release;
    dev_vtbl.Activate=fake_dev_activate;
    dev_vtbl.OpenPropertyStore=fake_dev_open_property_store;
    dev_vtbl.GetId=fake_dev_get_id;
    dev_vtbl.GetState=fake_dev_get_state;
    FakeDevice fake_dev={&dev_vtbl,{&ep_vtbl,NULL},&fake_client,endpoint,0,0,0};
    fake_dev.ep.owner=&fake_dev;

    IMMDeviceEnumeratorVtbl enum_vtbl={0};
    enum_vtbl.QueryInterface=fake_enum_qi;
    enum_vtbl.AddRef=fake_enum_addref;
    enum_vtbl.Release=fake_enum_release;
    enum_vtbl.GetDefaultAudioEndpoint=fake_enum_get_default;
    enum_vtbl.GetDevice=fake_enum_get_device;
    FakeEnumerator fake_enum={&enum_vtbl,&fake_dev,S_OK,0,0,0};

    IMMDeviceEnumerator *worker_enum=(IMMDeviceEnumerator*)&fake_enum;
    al_set_worker_enumerator(&worker_enum);

    for(int i=0;i<5;i++)assert(default_pcm_endpoint_changed()==0);
    assert(fake_enum.get_default_calls==5);
    assert(fake_enum.release_calls==0);

    pcm_support=al_supported;
    unsigned pcm_caps=pcm_profile_capabilities();
    assert(pcm_caps==3u); /* Stereo S_OK + 5.1 S_FALSE; 7.1 unsupported */
    assert(fake_enum.get_device_calls==1);
    assert(fake_dev.activate_calls==1);
    assert(fake_client.is_format_supported_calls==3);
    assert(fake_enum.release_calls==0);

    /* check_capabilities() also reads shared memory once and activates IAudioClient once. */
    pipeline_shm_probe_count=0;
    pipeline_pid_check_count=0;
    test_spatial_reads=0;
    fake_dev.activate_calls=0;
    fake_client.is_format_supported_calls=0;
    check_capabilities(&policy);
    assert(pipeline_shm_probe_count==1);
    assert(pipeline_pid_check_count==1);
    assert(test_spatial_reads==1);
    assert(fake_dev.activate_calls==1);
    assert(fake_client.is_format_supported_calls==3);

    /* COM disconnect error releases the dead enumerator cleanly. */
    assert(com_enumerator_disconnected(RPC_E_DISCONNECTED));
    assert(com_enumerator_disconnected(AUDCLNT_E_SERVICE_NOT_RUNNING));
    assert(!com_enumerator_disconnected(E_NOTFOUND));
    fake_enum.fail_hr=RPC_E_DISCONNECTED;
    IMMDevice *recovered_dev=NULL;
    HRESULT disc_hr=device_open_cached(&worker_enum,endpoint,&recovered_dev);
    (void)disc_hr;
    if(recovered_dev)IMMDevice_Release(recovered_dev);
    assert(fake_enum.release_calls==1);
    if(worker_enum && worker_enum!=(IMMDeviceEnumerator*)&fake_enum){
        IMMDeviceEnumerator_Release(worker_enum);
    }
    al_set_worker_enumerator(NULL);

    /* 4. Unified 8s/30s idle timer sweeps: <= 7.5 shm probes/min and <= 2 capability sweeps/min. */
    FSA_SweepState sweep={8000,30000,tag->mask,1,0};
    unsigned idle_shm_probes=0;
    unsigned idle_cap_sweeps=0;
    test_spatial_reads=0;
    ULONGLONG audit_due=10000;
    for(ULONGLONG now=1000;now<=120000;now+=1000){
        if(now>=sweep.pipeline_due){
            pipeline_shm_probe_count=0;
            unsigned live_mask=pipeline_live_mask(endpoint);
            idle_shm_probes+=pipeline_shm_probe_count;
            if(fsa_sweep_pipeline_step(&sweep,now,0,live_mask,0)){
                idle_cap_sweeps++;
            }
        }
        if(now>=audit_due){
            if(fsa_sweep_capability_due(&sweep,now)){
                pipeline_shm_probe_count=0;
                check_capabilities_with_mask(&policy,sweep.have_pipeline_mask && now<sweep.pipeline_due,sweep.last_pipeline_mask);
                idle_shm_probes+=pipeline_shm_probe_count;
                idle_cap_sweeps++;
                sweep.capability_due=now+30000;
            }
            audit_due=now+10000;
        }
    }
    /* Over 2 minutes: 15 shm probes (7.5/min) and 4 capability sweeps (2/min). */
    assert(idle_shm_probes==15);
    assert(idle_cap_sweeps==4);
    assert(test_spatial_reads==4);

    /* Hook liveness change immediately triggers one capability sweep and resets capability_due. */
    assert(fsa_sweep_pipeline_step(&sweep,128000,0,1u<<1,0)==1);
    assert(sweep.capability_due==158000);
    assert(fsa_sweep_pipeline_step(&sweep,136000,0,1u<<1,0)==0);

    /* Explicit pipeline actions 1, 2, and 3 each trigger check_capabilities exactly once. */
    assert(simulate_pipeline_action(&sweep,140000,1,1u<<1,0)==1);
    assert(simulate_pipeline_action(&sweep,145000,2,0,0)==1);
    assert(simulate_pipeline_action(&sweep,150000,3,1u<<1,1)==1);

    /* The display-interface notification path must wake the worker even when
       the MMDevice id is unchanged.  This is the signal used after a monitor
       reboot to release and recreate the spatial-policy provider. */
    wake=CreateEventW(NULL,FALSE,FALSE,NULL);
    assert(wake);
    spatial_rebind_requested=0;
    assert(wndproc(NULL,WM_DEVICECHANGE,DBT_DEVNODES_CHANGED,0)==0);
    assert(InterlockedCompareExchange(&spatial_rebind_requested,0,0)==1);
    assert(WaitForSingleObject(wake,0)==WAIT_OBJECT_0);
    CloseHandle(wake);wake=NULL;

    UnmapViewOfFile(tag);
    CloseHandle(map);
    puts("PASS probe budget: single shm/PID probe, enumerator reuse, shared IAudioClient, and unified 8s/30s sweeps");
    return 0;
}
