#pragma once
#include "vocal_model_openvino_common.h"
#include <array>
#include <vector>
#include <string>
#include <algorithm>
#include <stdexcept>
#include <cmath>
// Compile against an explicit execution device. The scheduler owns fallback.
class VocalModel {
#ifdef NSP_JOINT_CPU
 static constexpr const char* device="CPU";
 static constexpr const wchar_t* cacheName=L"cpu-cache";
 static constexpr bool exclusiveDevice=false;
#elif defined(NSP_JOINT_GPU)
 static constexpr const char* device="GPU";
 static constexpr const wchar_t* cacheName=L"gpu-cache";
 static constexpr bool exclusiveDevice=false;
#else
 static constexpr const char* device="NPU";
 static constexpr const wchar_t* cacheName=L"npu-cache";
 static constexpr bool exclusiveDevice=true;
#endif
 nsp_vocal_openvino::CompiledModel ov{};
 std::array<ov_infer_request_t*,2> requests{};
 std::array<std::array<ov_tensor_t*,nsp_vocal_openvino::IoCount>,2> in{},out{};
 std::array<std::array<std::vector<float>,nsp_vocal_openvino::IoCount-1>,2> states;
 std::array<float,256> audio{},separated{};unsigned bank=0;
 static void check(ov_status_e status){nsp_vocal_openvino::check(status,backend());}
 void release(){for(auto p:requests)if(p)ov_infer_request_free(p);for(auto& b:in)for(auto p:b)if(p)ov_tensor_free(p);for(auto& b:out)for(auto p:b)if(p)ov_tensor_free(p);nsp_vocal_openvino::release(ov);}
public:
 static const char* backend(){
#ifdef NSP_JOINT_CPU
  return "CPU-OpenVINO";
#elif defined(NSP_JOINT_GPU)
  return "GPU-OpenVINO";
#else
  return "NPU-OpenVINO";
#endif
 }
 explicit VocalModel(const wchar_t* path){try{
  ov=nsp_vocal_openvino::loadAndCompile(path,{device,cacheName,backend(),exclusiveDevice});
  const auto& names=nsp_vocal_openvino::InputNames;
  const auto& shapes=nsp_vocal_openvino::InputShapes;
  const auto& outputAudioShape=nsp_vocal_openvino::OutputAudioShape;
  for(unsigned b=0;b<2;++b)for(size_t i=1;i<nsp_vocal_openvino::IoCount;++i){size_t n=1;for(auto d:shapes[i])n*=d;states[b][i-1].resize(n);}
  for(unsigned b=0;b<2;++b){check(ov_compiled_model_create_infer_request(ov.compiled,&requests[b]));for(size_t i=0;i<nsp_vocal_openvino::IoCount;++i){
    ov_shape_t shape{int64_t(shapes[i].size()),const_cast<int64_t*>(shapes[i].data())};
    check(ov_tensor_create_from_host_ptr(F32,shape,i?states[b][i-1].data():audio.data(),&in[b][i]));
    const auto& output_shape=i?shapes[i]:outputAudioShape;ov_shape_t os{int64_t(output_shape.size()),const_cast<int64_t*>(output_shape.data())};
    check(ov_tensor_create_from_host_ptr(F32,os,i?states[1-b][i-1].data():separated.data(),&out[b][i]));
    check(ov_infer_request_set_tensor(requests[b],names[i],in[b][i]));std::string output_name=i?"next_"+std::string(names[i]):nsp_vocal_openvino::OutputAudioName;check(ov_infer_request_set_tensor(requests[b],output_name.c_str(),out[b][i]));
  }}
 }catch(...){release();throw;}}
 ~VocalModel(){release();}
 void reset(){for(auto& b:states)for(auto& v:b)std::fill(v.begin(),v.end(),0.f);bank=0;}
 const float* process(const float* input){std::copy_n(input,256,audio.begin());if(!std::all_of(audio.begin(),audio.end(),[](float x){return std::isfinite(x);}))throw std::runtime_error("Nonfinite NPU input audio");check(ov_infer_request_infer(requests[bank]));if(!std::all_of(separated.begin(),separated.end(),[](float x){return std::isfinite(x);}))throw std::runtime_error("Nonfinite NPU vocal output");bank=1-bank;return separated.data();}

};
