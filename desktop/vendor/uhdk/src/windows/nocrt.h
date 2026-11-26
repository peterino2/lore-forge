/* C runtime replacements for the Win32 backend. A shared UHDK build links no C
 * runtime, so the backend allocates from the process heap and uses these loops
 * instead of the corresponding <stdlib.h>/<wchar.h> functions. The z_ prefix
 * keeps static consumers' own C runtime symbols untouched. memcpy, memset and
 * strlen remain available: compiler_rt provides them without a C runtime. */
#ifndef UHDK_WINDOWS_NOCRT_H
#define UHDK_WINDOWS_NOCRT_H

#include <windows.h>
#include <stddef.h>
#include <stdint.h>

static inline void *z_malloc(size_t size) {
    return HeapAlloc(GetProcessHeap(), 0, size ? size : 1);
}

static inline void *z_calloc(size_t count, size_t size) {
    if (size && count > SIZE_MAX / size)
        return NULL;
    size_t total = count * size;
    return HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, total ? total : 1);
}

static inline void z_free(void *ptr) {
    if (ptr)
        HeapFree(GetProcessHeap(), 0, ptr);
}

static inline const void *z_memchr(const void *ptr, int value, size_t len) {
    const unsigned char *bytes = ptr;
    for (size_t i = 0; i < len; i++)
        if (bytes[i] == (unsigned char)value)
            return bytes + i;
    return NULL;
}

static inline size_t z_wcslen(const WCHAR *s) {
    size_t len = 0;
    while (s[len])
        len++;
    return len;
}

static inline WCHAR *z_wcsrchr(const WCHAR *s, WCHAR c) {
    const WCHAR *found = NULL;
    for (; *s; s++)
        if (*s == c)
            found = s;
    return (WCHAR *)found;
}

/* Appends source to the NUL-terminated destination; the caller sizes it. */
static inline void z_wcscat(WCHAR *destination, const WCHAR *source) {
    destination += z_wcslen(destination);
    while ((*destination++ = *source++))
        ;
}

/* Compares at most len characters, folding ASCII letters only (as _wcsnicmp
 * does in the C locale). Returns zero when equal. */
static inline int z_wcsnicmp_ascii(const WCHAR *a, const WCHAR *b, size_t len) {
    for (size_t i = 0; i < len; i++) {
        WCHAR x = a[i] >= L'A' && a[i] <= L'Z' ? (WCHAR)(a[i] + 32) : a[i];
        WCHAR y = b[i] >= L'A' && b[i] <= L'Z' ? (WCHAR)(b[i] + 32) : b[i];
        if (x != y)
            return x < y ? -1 : 1;
        if (!x)
            return 0;
    }
    return 0;
}

#endif
