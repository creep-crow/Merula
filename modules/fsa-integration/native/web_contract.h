// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef NSP_FSA_WEB_CONTRACT_H
#define NSP_FSA_WEB_CONTRACT_H
#include <windows.h>
/* Read-only management observations. No pointers, audio buffers or commands.
   One writer (FSA worker), readers retry a bounded seqlock snapshot. */
#define FSA_WEB_MAPPING L"Local\\Merula-FSA-Web-v1"
#define FSA_WEB_MAGIC 0x46535731u
#define FSA_WEB_CONTROL_PIPE_PREFIX L"\\\\.\\pipe\\Merula-FSA-Control-v1-"
#define FSA_WEB_CTRL_START 1
#define FSA_WEB_CTRL_STOP 2
#define FSA_WEB_CTRL_RESTART 3
#define FSA_WEB_CTRL_RELOAD_RULES 4
#define FSA_WEB_CTRL_LANG_EN 5
#define FSA_WEB_CTRL_LANG_ZH 6
typedef struct FSA_WebSnapshot {
    LONG sequence;
    DWORD magic,version,size,pid;
    LONG mode,available,locked,starting,nspCode;
    ULONGLONG observedMs;
    WCHAR endpoint[1024];
    WCHAR status[128];
} FSA_WebSnapshot;
#endif
