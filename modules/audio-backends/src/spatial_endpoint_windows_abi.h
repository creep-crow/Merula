// SPDX-License-Identifier: Apache-2.0
#pragma once

#include <windows.h>
#include <eventtoken.h>
#include <roapi.h>

#include <optional>
#include <string>

namespace spatial::endpoint_abi {

// llvm-mingw lacks the Windows.Media.Audio projections. The order of these
// vtables and the two IIDs follow UniversalApiContract v7 in Windows SDK
// 10.0.26100.0 winrt/windows.media.audio.h. Unused slots are never invoked.
constexpr IID kConfigStatics = {0x3ec37f7b, 0x936d, 0x4e04,
                                {0x97, 0x28, 0x28, 0x27, 0xd9, 0xf7, 0x58, 0xc4}};
constexpr IID kChanged = {0x34cb725d, 0xd620, 0x5c8d,
                          {0x97, 0xf6, 0xa3, 0xeb, 0xdf, 0xf1, 0xf9, 0x64}};

struct DeviceConfiguration;
struct ConfigurationChanged : IUnknown {
  virtual HRESULT STDMETHODCALLTYPE Invoke(DeviceConfiguration*, IInspectable*) = 0;
};
struct DeviceConfiguration : IInspectable {
  virtual HRESULT STDMETHODCALLTYPE get_DeviceId(HSTRING*) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_IsSpatialAudioSupported(boolean*) = 0;
  virtual HRESULT STDMETHODCALLTYPE IsSpatialAudioFormatSupported(HSTRING, boolean*) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_ActiveSpatialAudioFormat(HSTRING*) = 0;
  virtual HRESULT STDMETHODCALLTYPE get_DefaultSpatialAudioFormat(HSTRING*) = 0;
  virtual HRESULT STDMETHODCALLTYPE UnusedSetDefault(HSTRING, IInspectable**) = 0;
  virtual HRESULT STDMETHODCALLTYPE add_ConfigurationChanged(ConfigurationChanged*, EventRegistrationToken*) = 0;
  virtual HRESULT STDMETHODCALLTYPE remove_ConfigurationChanged(EventRegistrationToken) = 0;
};
struct ConfigurationStatics : IInspectable {
  virtual HRESULT STDMETHODCALLTYPE GetForDeviceId(HSTRING, DeviceConfiguration**) = 0;
};

#ifdef NSP_SPATIAL_ENDPOINT_TEST
// The offline fixture implements both functions. No device API is called.
HRESULT WINAPI testFactory(HSTRING classId, REFIID id, void** factory);
std::optional<UINT32> testObjectCount(const std::wstring& endpoint);
#endif

}  // namespace spatial::endpoint_abi
