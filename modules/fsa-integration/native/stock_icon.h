// SPDX-License-Identifier: Apache-2.0
// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
#ifndef MERULA_STOCK_ICON_H
#define MERULA_STOCK_ICON_H
#include <windows.h>

/* User32 owns the shared stock image. Callers own only the scaled copy. */
static inline HICON merula_stock_icon(int width, int height) {
    HICON shared = LoadIconW(NULL, MAKEINTRESOURCEW(32512)); /* IDI_APPLICATION */
    if (!shared) return NULL;
    return (HICON)CopyImage(shared, IMAGE_ICON, width, height, 0);
}

/* Load an original Merula icon resource at the requested DPI size, falling back
   to the stock application icon only if the resource cannot be loaded. */
static inline HICON merula_load_icon(HINSTANCE instance, int resource_id, int width, int height) {
    if (instance && resource_id > 0) {
        HICON loaded = (HICON)LoadImageW(
            instance, MAKEINTRESOURCEW(resource_id), IMAGE_ICON, width, height, LR_DEFAULTCOLOR);
        if (loaded) return loaded;
    }
    return merula_stock_icon(width, height);
}
#endif
