#ifndef UHDK_PRIVATE_NATIVE_H
#define UHDK_PRIVATE_NATIVE_H
/* z_ = Zig bridge. This prefix identifies private bridge functions, types,
 * and helpers connecting the Zig runtime with native platform code.
 * Public C API symbols use uhdk_ instead. */
#define UHDK_ENABLE_NATIVE
#include "uhdk.h"
#include <stddef.h>
#include "edit_keys.h"
#include "function_keys.h"
enum {
    Z_WINDOW_OPENGL = 1u << 3
};
typedef struct z_window_desc {
    uint32_t struct_size;
    uint32_t flags;
    uhdk_window_style style;
    uhdk_text title;
    uhdk_size content_size;
    uhdk_size min_size;
    uhdk_size max_size;
    uhdk_window *parent;
} z_window_desc;
int32_t z_gl_load(void *context, uhdk_gl_functions *functions);
/* Private producer storage. Converted to public pointer payloads at poll. */
typedef struct z_request_result {
    uint64_t tag;
    uhdk_request_kind kind;
    uhdk_status status;
    uhdk_text diagnostic; /* Optional; for humans, never parse for logic. */
    union {
        uhdk_file_list files; /* FILE_DIALOG */
        uhdk_text text;       /* CLIPBOARD_TEXT */
        uhdk_watch *watch;
        uhdk_bytes bytes;
        uhdk_file_info info;
    } value; /* Only valid on UHDK_STATUS_OK; SHELL/COMMAND/FILE_WRITE/MENU_POPUP have no payload. */
} z_request_result;

typedef struct z_event {
    uint32_t struct_size;
    uhdk_event_type type;
    uint64_t time_ns;
    uint64_t input_id; /* Correlates raw key and native edit/text; zero for non-input. */
    uint64_t cycle_id; /* Assigned by the shared event pipeline. */
    uhdk_cycle_end_reason cycle_end_reason; /* Native cause for capture release/loss. */
    uhdk_window *window;
    union {
        uhdk_bool active;
        uhdk_file_list files;
        uhdk_window_metrics metrics;
        uhdk_preferences preferences;
        uhdk_key_event key;
        uhdk_pointer_event pointer;
        uhdk_pointer_mode pointer_mode;
        uhdk_scroll_event scroll;
        uhdk_text_event text;
        uhdk_edit_event edit;
        uhdk_drop_files_event drop_files;
        uhdk_menu_event menu;
        uhdk_tray_event tray;
        uhdk_tray_state_event tray_state;
        uhdk_watch_event watch;
        z_request_result request;
        uhdk_cycle_end_event cycle_end;
    } data;
} z_event;

enum {
    Z_EVENT_SIZE = sizeof(uhdk_event),
    Z_EVENT_ALIGNMENT = _Alignof(uhdk_event),
    Z_EVENT_DATA_OFFSET = offsetof(uhdk_event, data),
    Z_RESULT_SIZE = sizeof(uhdk_request_result)
};
/* Private bridge. Ownership, request IDs, queues and file state machines live in Zig. */
enum {
    Z_WINDOW = 1,
    Z_TITLE,
    Z_SIZE,
    Z_STATE,
    Z_VISIBLE,
    Z_STYLE,
    Z_FOCUS,
    Z_GL,
    Z_CURSOR,
    Z_POINTER,
    Z_FUNCTION_KEYS,
    Z_TEXT_ENABLE,
    Z_TEXT_STATE,
    Z_TEXT_CANCEL,
    Z_DROP,
    Z_CLIP_WRITE,
    Z_CLIP_READ,
    Z_DIALOG,
    Z_APP_MENU,
    Z_WINDOW_MENU,
    Z_POPUP,
    Z_MENU_FLAGS,
    Z_ICON,
    Z_URL,
    Z_WATCH,
    Z_DESTROY,
    Z_REDRAW
};
enum {
    Z_KIND_WINDOW = 1,
    /* Native-only discriminator for destroying a window's GL state. */
    Z_KIND_GL,
    Z_KIND_FILE,
    Z_KIND_MENU,
    Z_KIND_WATCH,
    Z_KIND_TRAY
};
#define Z_DEFERRED UINT32_MAX
/* Generic command storage is private, never exposed to consumers. */
typedef struct z_command {
    uint32_t op;
    void *target;
    void *other;
    uint64_t number;
    uint64_t limit;
    uhdk_text text;
    uhdk_bytes bytes;
    uhdk_size size;
    uhdk_point point;
    z_window_desc window;
    uhdk_window_style style;
    uhdk_text_state text_state;
    uhdk_file_dialog_desc dialog;
    uhdk_image image;
} z_command;
uhdk_status z_native_start(uhdk_session *, uhdk_text name);
void z_native_pump(uint64_t timeout_ns);
/* File-worker preparation; native registration is committed on platform main. */
uhdk_status z_native_watch_prepare(uhdk_file *, uhdk_watch *, void **out);
void z_native_watch_commit(uhdk_watch *, void *prepared);
void z_native_wake(void);
void z_native_again(void);
void z_native_finish(void);
uhdk_status z_native_execute(uhdk_session *, const z_command *, uint64_t, z_request_result *);
void z_native_cancel(uint64_t);
void z_native_destroy(uint32_t kind, void *native);
uhdk_status z_native_gl(void *context, uint32_t op, void *out);
uhdk_status z_native_gl_proc(void *context, uhdk_text, uhdk_gl_proc *);
void z_native_handles(void *, uhdk_native_window *);
uhdk_status z_native_tray_update(uhdk_tray *, const uhdk_tray_desc *);
const uhdk_tray_desc *z_tray_desc(uhdk_tray *);
void z_tray_state(uhdk_tray *, uhdk_bool available, uhdk_status);
void z_tray_activate(uhdk_tray *, uhdk_tray_activation);
void z_tray_command(uhdk_tray *, const uhdk_menu_item *);
/* Pure path conversions (no file access); copied synchronously by z_file_init. */
uhdk_status z_native_file_init(uhdk_file *, uhdk_bytes path, uhdk_text uri, void *grant);

/* Minimal blocking runtime used by the Zig scheduler. */
int64_t z_io_now(uint32_t clock);
void z_io_wait(const uint32_t *address, uint32_t expected, uint64_t timeout_ns, uhdk_bool timed);
void z_io_wake(const uint32_t *address, uint32_t max_waiters);

enum {
    Z_FILE_OK,
    Z_FILE_NOT_FOUND,
    Z_FILE_ACCESS_DENIED,
    Z_FILE_NOT_REGULAR,
    Z_FILE_INVALID_PATH,
    Z_FILE_OUT_OF_MEMORY,
    Z_FILE_OS_ERROR
};
enum {
    Z_FILE_TYPE_REGULAR,
    Z_FILE_TYPE_DIRECTORY,
    Z_FILE_TYPE_OTHER
};
typedef struct z_file_metadata {
    uint64_t size;
    int64_t modified_ns;
    uint32_t type;
} z_file_metadata;
uint32_t z_file_metadata_read(uhdk_bytes path, uhdk_bool follow, z_file_metadata *out);
uint32_t z_file_reader_open(uhdk_bytes path, void **out);
uint32_t z_file_reader_read(
    void *reader,
    uint64_t offset,
    void *buffer,
    size_t capacity,
    size_t *out
);
void z_file_reader_close(void *reader);
uint32_t z_file_writer_open(uhdk_bytes path, void **out);
uint32_t z_file_writer_write(
    void *writer,
    uint64_t offset,
    const void *buffer,
    size_t length,
    size_t *out
);
uint32_t z_file_writer_commit(void *writer);
void z_file_writer_close(void *writer);
/* Zig callbacks, always return before native temporary spans expire. */
void z_dispatch(uhdk_session *);
void z_emit(uhdk_session *, const z_event *);
void z_complete(uhdk_session *, uint64_t, uhdk_status, const z_request_result *);
void *z_object_native(void *);
void z_object_set_native(void *, void *);
uint32_t z_object_kind(void *);
uhdk_session *z_object_app(void *);
uhdk_file *z_file_from_url(uhdk_session *, uhdk_bytes path, void *grant);
uhdk_status z_file_init(uhdk_file *, uhdk_bytes, uhdk_text uri, uhdk_text display, void *grant);
uhdk_bytes z_file_path(uhdk_file *);
const uhdk_menu_item *z_menu_items(uhdk_menu *, uint64_t *len);
void z_metrics(uhdk_window *, const uhdk_window_metrics *);
void z_preferences(uhdk_session *, const uhdk_preferences *);
int z_native_is_main_thread(void);
/* Wake application polls on a fatal native-loop error. */
void z_native_failed(uhdk_session *app, uhdk_status status);

#endif
