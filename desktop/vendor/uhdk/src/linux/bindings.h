#ifndef UHDK_LINUX_BINDINGS_H
#define UHDK_LINUX_BINDINGS_H
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/inotify.h>
#include <unistd.h>
#include <sys/mman.h>
#include <stdlib.h>
#include "wayland-client-core.h"
#include "wayland-egl-core.h"
#define EGL_NO_X11
#include "EGL/egl.h"
#include "EGL/eglext.h"
#include "private-symbols.h"

/* Runtime imports are checked against upstream declarations in libraries.c.
 * typeof(function) in translated Zig debug info can create unwanted link-time
 * references, so the translated header uses explicit function-pointer types. */
#include <xkbcommon/xkbcommon.h>
#include <xkbcommon/xkbcommon-compose.h>
#include "xkb-imports.h"
#include <dbus/dbus.h>
#include "dbus-imports.h"
#include "function-pointers.h"
#include "redirects.h"
#include "wayland-client-protocol.h"
#include "xdg-shell.h"
#include "xdg-decoration-unstable-v1.h"
#include "viewporter.h"
#include "fractional-scale-v1.h"
#include "cursor-shape-v1.h"
#include "pointer-constraints-unstable-v1.h"
#include "text-input-unstable-v3.h"
#include "xdg-activation-v1.h"
#include "xdg-foreign-unstable-v2.h"
#include "xdg-toplevel-icon-v1.h"
#include "appmenu.h"
int z_linux_libraries_open(void);
int z_linux_egl_available(void);
int z_linux_xkb_available(void);
int z_linux_dbus_available(void);
int z_linux_is_directory(const char *);
int z_linux_nonblock(int);
int z_linux_pipe(int[2]);
void z_linux_libraries_close(void);
int z_linux_errno(void);
int z_linux_poll(struct pollfd *, nfds_t, int);
ssize_t z_linux_read(int, void *, size_t);
ssize_t z_linux_write(int, const void *, size_t);
ssize_t z_linux_pipe_write(int, const void *, size_t);
#endif
