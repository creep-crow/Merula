// SPDX-License-Identifier: Apache-2.0
#ifndef MERULA_STOCK_ICON_H
#define MERULA_STOCK_ICON_H
#include <windows.h>

/* User32 owns the shared stock image. Callers own only the scaled copy.
   The Merula build ships no FSA artwork, even in its source archive. */
static inline HICON merula_stock_icon(int width, int height) {
    HICON shared = LoadIconW(NULL, MAKEINTRESOURCEW(32512)); /* IDI_APPLICATION */
    if (!shared)
        return NULL;
    return (HICON)CopyImage(shared, IMAGE_ICON, width, height, 0);
}
#endif
