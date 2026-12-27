#pragma once
#include <windows.h>
#include <openvino/c/openvino.h>
#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace nsp_vocal_openvino {

inline constexpr size_t IoCount = 5;
inline constexpr const char* OutputAudioName = "separated_chunk";
inline constexpr std::array<const char*, IoCount> InputNames = {
 "audio_chunk",
 "vocals_audio_history",
 "vocals_local_hidden",
 "vocals_global_hidden",
 "vocals_spectral_numerator_tail",
};
inline const std::array<std::vector<int64_t>, IoCount> InputShapes = {
 std::vector<int64_t>{1, 2, 128},
 std::vector<int64_t>{1, 2, 896},
 std::vector<int64_t>{2, 20, 96},
 std::vector<int64_t>{2, 1, 192},
 std::vector<int64_t>{1, 1, 2, 128},
};
inline const std::vector<int64_t> OutputAudioShape = {1, 1, 2, 128};

struct CompiledModel {
 ov_core_t* core = nullptr;
 ov_model_t* model = nullptr;
 ov_compiled_model_t* compiled = nullptr;
};

struct SetupOptions {
 const char* device = "NPU";
 const wchar_t* cacheName = L"npu-cache";
 const char* errorPrefix = "OpenVINO";
 bool exclusiveDevice = true;
};

inline void release(CompiledModel& cm) noexcept {
 if (cm.compiled) {
  ov_compiled_model_free(cm.compiled);
  cm.compiled = nullptr;
 }
 if (cm.model) {
  ov_model_free(cm.model);
  cm.model = nullptr;
 }
 if (cm.core) {
  ov_core_free(cm.core);
  cm.core = nullptr;
 }
}

inline std::string utf8(const std::wstring& s) {
 if (s.empty()) return {};
 const int n = WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), nullptr, 0, nullptr, nullptr);
 if (n <= 0) return {};
 std::string result(size_t(n), '\0');
 WideCharToMultiByte(CP_UTF8, 0, s.data(), int(s.size()), result.data(), n, nullptr, nullptr);
 return result;
}

inline void check(ov_status_e status, const char* prefix) {
 if (status != OK) {
  const char* msg = ov_get_last_err_msg();
  throw std::runtime_error(std::string(prefix) + ": " + (msg ? msg : ov_get_error_info(status)));
 }
}

inline CompiledModel loadAndCompile(const wchar_t* path, const SetupOptions& options) {
 if (!path) throw std::runtime_error(std::string(options.errorPrefix) + " model path is null");
 CompiledModel out{};
 try {
  check(ov_core_create(&out.core), options.errorPrefix);
  check(ov_core_read_model(out.core, utf8(path).c_str(), nullptr, &out.model), options.errorPrefix);
  HMODULE owner = nullptr;
  if (!GetModuleHandleExW(
       GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
       reinterpret_cast<LPCWSTR>(&loadAndCompile),
       &owner)) {
   throw std::runtime_error(std::string(options.errorPrefix) + " module location");
  }
  wchar_t location[32768]{};
  const DWORD count = GetModuleFileNameW(owner, location, 32768);
  if (!count || count >= 32768) {
   throw std::runtime_error(std::string(options.errorPrefix) + " module location");
  }
  const auto cache = std::filesystem::path(location).parent_path() / options.cacheName;
  std::filesystem::create_directories(cache);
  check(
   ov_core_compile_model(
    out.core,
    out.model,
    options.device,
    4,
    &out.compiled,
    "PERFORMANCE_HINT",
    "LATENCY",
    "CACHE_DIR",
    utf8(cache.wstring()).c_str()),
   options.errorPrefix);
  char* devices = nullptr;
  check(ov_compiled_model_get_property(out.compiled, "EXECUTION_DEVICES", &devices), options.errorPrefix);
  const std::string actual = devices ? devices : "";
  if (devices) ov_free(devices);
  if (actual.find(options.device) == std::string::npos) {
   throw std::runtime_error(std::string(options.errorPrefix) + " execution device mismatch: " + actual);
  }
  if (options.exclusiveDevice) {
   for (const char* other : {"CPU", "GPU", "NPU"}) {
    if (std::string_view(other) != options.device && actual.find(other) != std::string::npos) {
     throw std::runtime_error(std::string(options.errorPrefix) + " execution device mismatch: " + actual);
    }
   }
  }
  size_t ni = 0, no = 0;
  check(ov_model_inputs_size(out.model, &ni), options.errorPrefix);
  check(ov_model_outputs_size(out.model, &no), options.errorPrefix);
  if (ni != IoCount || no != IoCount) {
   throw std::runtime_error(std::string(options.errorPrefix) + " vocal IO count");
  }
  for (size_t i = 0; i < IoCount; ++i) {
   ov_output_const_port_t* port = nullptr;
   check(ov_model_const_input_by_name(out.model, InputNames[i], &port), options.errorPrefix);
   ov_shape_t actualShape{};
   const ov_status_e code = ov_const_port_get_shape(port, &actualShape);
   ov_output_const_port_free(port);
   check(code, options.errorPrefix);
   const bool matches =
    actualShape.rank == int64_t(InputShapes[i].size()) &&
    actualShape.dims != nullptr &&
    std::equal(InputShapes[i].begin(), InputShapes[i].end(), actualShape.dims);
   ov_shape_free(&actualShape);
   if (!matches) {
    throw std::runtime_error(std::string(options.errorPrefix) + " vocal input shape");
   }
  }
  return out;
 } catch (...) {
  release(out);
  throw;
 }
}

}  // namespace nsp_vocal_openvino
