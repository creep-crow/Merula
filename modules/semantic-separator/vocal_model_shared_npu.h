#pragma once
#include "vocal_model_openvino_common.h"
#include <array>
#include <atomic>
#include <vector>
#include <string>
#include <algorithm>
#include <stdexcept>
#include <cmath>
// Experimental NPU-context-owned tensors. Only the inference owner touches
// recurrent state; output leases may be read on a second CPU thread.
class VocalModel {
 struct Buffer {ov_tensor_t*tensor=nullptr;float*data=nullptr;size_t length=0;};
 static constexpr unsigned Slots=64;
 static constexpr const char*errorPrefix="NPU shared tensor";
 nsp_vocal_openvino::CompiledModel ov{};ov_remote_context_t*context=nullptr;
 std::array<ov_infer_request_t*,2>requests{};std::array<std::array<Buffer,nsp_vocal_openvino::IoCount-1>,2>states;
 Buffer audio;std::array<Buffer,Slots>outputs;std::array<std::atomic<bool>,Slots>busy{};
 unsigned bank=0,next=0;int automatic=-1;std::array<unsigned,2>boundOutput{0,0};uint64_t rebindingCount=0;
 bool suppressAfterReset=false;
 std::atomic<uint64_t> nonfiniteHops{0};
 static void check(ov_status_e code){nsp_vocal_openvino::check(code,errorPrefix);}
 void allocate(Buffer&b,const std::vector<int64_t>&shape){ov_shape_t s{int64_t(shape.size()),const_cast<int64_t*>(shape.data())};check(ov_remote_context_create_host_tensor(context,F32,s,&b.tensor));void*p=nullptr;check(ov_tensor_data(b.tensor,&p));if(!p)throw std::runtime_error("NPU host tensor has no CPU address");b.data=static_cast<float*>(p);b.length=1;for(auto d:shape)b.length*=d;std::fill_n(b.data,b.length,0.f);}
 void cleanup(){for(auto*r:requests)if(r)ov_infer_request_free(r);for(auto&b:outputs)if(b.tensor)ov_tensor_free(b.tensor);for(auto&group:states)for(auto&b:group)if(b.tensor)ov_tensor_free(b.tensor);if(audio.tensor)ov_tensor_free(audio.tensor);if(context)ov_remote_context_free(context);nsp_vocal_openvino::release(ov);}
public:
 static const char*backend(){return "NPU-OpenVINO-context-host-tensors";}
 explicit VocalModel(const wchar_t*path){try{
  ov=nsp_vocal_openvino::loadAndCompile(path,{"NPU",L"npu-cache",errorPrefix,true});
  check(ov_compiled_model_get_context(ov.compiled,&context));
  const auto& names=nsp_vocal_openvino::InputNames;
  const auto& shapes=nsp_vocal_openvino::InputShapes;
  allocate(audio,shapes[0]);for(auto&group:states)for(size_t i=0;i<nsp_vocal_openvino::IoCount-1;i++)allocate(group[i],shapes[i+1]);for(auto&b:outputs)allocate(b,nsp_vocal_openvino::OutputAudioShape);
  for(unsigned b=0;b<2;b++){check(ov_compiled_model_create_infer_request(ov.compiled,&requests[b]));check(ov_infer_request_set_tensor(requests[b],names[0],audio.tensor));check(ov_infer_request_set_tensor(requests[b],nsp_vocal_openvino::OutputAudioName,outputs[0].tensor));for(size_t i=1;i<nsp_vocal_openvino::IoCount;i++){check(ov_infer_request_set_tensor(requests[b],names[i],states[b][i-1].tensor));std::string output="next_"+std::string(names[i]);check(ov_infer_request_set_tensor(requests[b],output.c_str(),states[1-b][i-1].tensor));}}
 }catch(...){cleanup();throw;}}
 ~VocalModel(){cleanup();}
 void reset(){if(automatic>=0){busy[automatic].store(false,std::memory_order_release);automatic=-1;}for(auto&group:states)for(auto&b:group)std::fill_n(b.data,b.length,0.f);bank=0;suppressAfterReset=false;}
 const float*process(const float*input){
  if(automatic>=0){busy[automatic].store(false,std::memory_order_release);automatic=-1;}
  unsigned slot=Slots;bool free=false;
  // Keep each request's normal output address stable. The remaining slots
  // absorb a delayed CPU reader without overwriting an outstanding lease.
  if(busy[bank].compare_exchange_strong(free,true,std::memory_order_acq_rel))slot=bank;
  else for(unsigned i=0;i<Slots;i++){unsigned at=(next+i)%Slots;bool expected=false;if(busy[at].compare_exchange_strong(expected,true,std::memory_order_acq_rel)){slot=at;next=(at+1)%Slots;break;}}if(slot==Slots)throw std::runtime_error("NPU shared output leases exhausted");
  try{
   if(!std::all_of(input,input+256,[](float f){return std::isfinite(f);}))throw std::runtime_error("Nonfinite shared NPU input");
   std::copy_n(input,256,audio.data);
   if(boundOutput[bank]!=slot){check(ov_infer_request_set_tensor(requests[bank],"separated_chunk",outputs[slot].tensor));boundOutput[bank]=slot;rebindingCount++;}
   check(ov_infer_request_infer(requests[bank]));
   auto*separated=outputs[slot].data;
   if(!std::all_of(separated,separated+256,[](float f){return std::isfinite(f);})){
    nonfiniteHops.fetch_add(1,std::memory_order_relaxed);
    reset();
    suppressAfterReset=true;
    // Zero vocal contribution keeps the full, same-frame PCM in the FS residual.
    std::fill_n(separated,256,0.f);
   }else{
    // The first output after clearing history cannot describe the preceding hop.
    if(suppressAfterReset)std::fill_n(separated,256,0.f);
    suppressAfterReset=false;
    bank=1-bank;
   }
   automatic=int(slot);return separated;
  }
  catch(...){busy[slot].store(false,std::memory_order_release);throw;}
 }
 unsigned leaseLastOutput(){if(automatic<0)throw std::runtime_error("No automatic output lease");unsigned slot=automatic;automatic=-1;return slot;}
 void releaseOutput(unsigned slot){if(slot>=Slots)throw std::runtime_error("Invalid output lease");busy[slot].store(false,std::memory_order_release);}
 uint64_t outputRebindings()const{return rebindingCount;}
 uint64_t nonfiniteOutputHops()const{return nonfiniteHops.load(std::memory_order_relaxed);}
};
