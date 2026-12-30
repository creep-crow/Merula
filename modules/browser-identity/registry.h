// Bounded local sideband contract; contains identities only, never PCM.
#pragma once
#include <atomic>
#include <stdint.h>
#include <string>
constexpr uint32_t BROWSER_IDENTITY_MAGIC=0x3149424e, BROWSER_IDENTITY_VERSION=1;
constexpr uint32_t BROWSER_IDENTITY_SHM_MAGIC=0x3249424e, BROWSER_IDENTITY_SHM_VERSION=1;
constexpr uint32_t BROWSER_IDENTITY_MAX_RECORDS=128;
struct BrowserIdentityTag {uint64_t sourceKeyHi=0,sourceKeyLo=0;uint32_t browserPid=0,tabId=0,windowId=0,generation=0;};
struct BrowserIdentityHeader {uint32_t magic,version,count,recordSize;uint64_t publishedQpcNs,reserved;};
struct BrowserIdentityRecord {uint32_t hostPid,sourcePid;uint64_t sourceStarted,queue,mapping,control,validatedQpcNs;BrowserIdentityTag tag;uint64_t browserStarted,reserved;};
static_assert(sizeof(BrowserIdentityTag)==32&&sizeof(BrowserIdentityHeader)==32&&sizeof(BrowserIdentityRecord)==96,"browser identity ABI");
struct alignas(64) BrowserIdentityShmHeader {
 uint32_t magic;
 uint32_t version;
 uint32_t maxRecords;
 uint32_t recordSize;
 std::atomic<uint64_t> seqlock;
 std::atomic<uint64_t> bindingSequence;
 std::atomic<uint64_t> publishedQpcNs;
 std::atomic<uint32_t> count;
 uint32_t writerPid;
 uint64_t reserved[2];
};
struct BrowserIdentityShm {
 BrowserIdentityShmHeader header;
 BrowserIdentityRecord records[BROWSER_IDENTITY_MAX_RECORDS];
};
static_assert(std::atomic<uint64_t>::is_always_lock_free&&std::atomic<uint32_t>::is_always_lock_free,"browser identity shm atomics must be lock-free");
static_assert(sizeof(BrowserIdentityShmHeader)==64,"browser identity shm header ABI");
static_assert(sizeof(BrowserIdentityShm)==64+BROWSER_IDENTITY_MAX_RECORDS*sizeof(BrowserIdentityRecord),"browser identity shm ABI");

inline std::wstring browser_identity_shm_name(const wchar_t* identityFile) {
 if (!identityFile || !*identityFile) return {};
 std::wstring canonical;
#if defined(_WIN32) && defined(MAX_PATH)
 const DWORD needed = GetFullPathNameW(identityFile, 0, nullptr, nullptr);
 if (needed > 1) {
  canonical.resize(needed);
  const DWORD written = GetFullPathNameW(identityFile, needed, canonical.data(), nullptr);
  if (written > 0 && written < needed) canonical.resize(written);
  else canonical = identityFile;
 } else {
  canonical = identityFile;
 }
#else
 canonical = identityFile;
#endif
 if (canonical.size() >= 4 && canonical[0] == L'\\' && canonical[1] == L'\\' &&
     canonical[2] == L'?' && canonical[3] == L'\\') {
  canonical.erase(0, 4);
 }
 for (wchar_t& ch : canonical) {
  if (ch == L'/') ch = L'\\';
  else if (ch >= L'A' && ch <= L'Z') ch = static_cast<wchar_t>(ch - L'A' + L'a');
 }
 while (canonical.size() > 3 && canonical.back() == L'\\') canonical.pop_back();
 uint64_t h = 14695981039346656037ULL;
 for (wchar_t ch : canonical) {
  const uint16_t u = static_cast<uint16_t>(ch);
  h ^= static_cast<uint8_t>(u & 0xffu);
  h *= 1099511628211ULL;
  h ^= static_cast<uint8_t>((u >> 8) & 0xffu);
  h *= 1099511628211ULL;
 }
 static constexpr wchar_t kHex[] = L"0123456789abcdef";
 std::wstring name = L"Local\\MerulaBrowserIdentity-";
 name.reserve(name.size() + 16);
 for (int shift = 60; shift >= 0; shift -= 4) {
  name.push_back(kHex[(h >> shift) & 0xfu]);
 }
 return name;
}
