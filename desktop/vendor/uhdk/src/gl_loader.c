/* Private GLAD implementation: never collide with a consumer's own loader. */
#define gladLoadGLContextUserPtr z_gladLoadGLContextUserPtr
#define gladLoadGLContext z_gladLoadGLContext
#define UHDK_ENABLE_OPENGL

#ifdef _WIN32
/* The shared Windows library links no C runtime. Declare the standard headers
 * first, then route GLAD's remaining C runtime calls to private helpers. */
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "windows/nocrt.h"

static int z_strncmp(const char *a, const char *b, size_t len) {
    for (size_t i = 0; i < len; i++) {
        if (a[i] != b[i])
            return (unsigned char)a[i] < (unsigned char)b[i] ? -1 : 1;
        if (!a[i])
            return 0;
    }
    return 0;
}

/* inline: only referenced from GLAD paths the compiler may discard. */
static inline int z_strcmp(const char *a, const char *b) {
    return z_strncmp(a, b, SIZE_MAX);
}

static inline char *z_strstr(const char *haystack, const char *needle) {
    size_t len = strlen(needle);
    for (; *haystack; haystack++)
        if (!z_strncmp(haystack, needle, len))
            return (char *)haystack;
    return len ? NULL : (char *)haystack;
}

static int parse_int(const char **s, int *out) {
    const char *p = *s;
    while (*p == ' ' || (*p >= '\t' && *p <= '\r'))
        p++;
    int sign = 1;
    if (*p == '+' || *p == '-')
        sign = *p++ == '-' ? -1 : 1;
    if (*p < '0' || *p > '9')
        return 0;
    int value = 0;
    while (*p >= '0' && *p <= '9' && value <= (INT_MAX - 9) / 10)
        value = value * 10 + (*p++ - '0');
    *out = sign * value;
    *s = p;
    return 1;
}

/* GLAD's only scan is "%d.%d" on GL_VERSION; returns the fields assigned. */
static int z_scan_version(const char *s, const char *format, int *major, int *minor) {
    (void)format;
    if (!parse_int(&s, major))
        return 0;
    if (*s++ != '.')
        return 1;
    return 1 + parse_int(&s, minor);
}

#define malloc z_malloc
#define free z_free
#define strncmp z_strncmp
#define strcmp z_strcmp
#define strstr z_strstr
#define GLAD_IMPL_UTIL_C_
#define GLAD_IMPL_UTIL_SSCANF z_scan_version
#endif

#define GLAD_GL_IMPLEMENTATION
#include "glad/gl.h"
#undef GLAD_GL_IMPLEMENTATION
#include "native.h"
#include <string.h>

static GLADapiproc resolve(void *user, const char *name) {
    uhdk_gl_proc proc = NULL;
    uhdk_text symbol = {name, strlen(name)};
    if (z_native_gl_proc(user, symbol, &proc) != UHDK_STATUS_OK)
        return NULL;
    return (GLADapiproc)proc;
}

int32_t z_gl_load(void *context, uhdk_gl_functions *functions) {
    return gladLoadGLContextUserPtr(functions, resolve, context) && functions->VERSION_3_3;
}
