/* Runtime ABI pointers, type-checked against upstream in libraries.c. */
#ifndef UHDK_DBUS_IMPORTS_H
#define UHDK_DBUS_IMPORTS_H
extern DBusConnection *(*z_dbus_connection_open_private)(const char *address, DBusError *error);
extern void (*z_dbus_connection_set_exit_on_disconnect)(
    DBusConnection *connection,
    dbus_bool_t exit_on_disconnect
);
extern void (*z_dbus_connection_close)(DBusConnection *connection);
extern void (*z_dbus_connection_unref)(DBusConnection *connection);
extern dbus_bool_t (*z_dbus_connection_get_is_connected)(DBusConnection *connection);
extern dbus_bool_t (*z_dbus_connection_get_unix_fd)(DBusConnection *connection, int *fd);
extern dbus_bool_t (*z_dbus_connection_has_messages_to_send)(DBusConnection *connection);
extern dbus_bool_t (*z_dbus_connection_read_write)(
    DBusConnection *connection,
    int timeout_milliseconds
);
extern DBusMessage *(*z_dbus_connection_pop_message)(DBusConnection *connection);
extern dbus_bool_t (*z_dbus_connection_send)(
    DBusConnection *connection,
    DBusMessage *message,
    dbus_uint32_t *client_serial
);
extern DBusMessage *(*z_dbus_message_new_method_call)(
    const char *bus_name,
    const char *path,
    const char *iface,
    const char *method
);
extern void (*z_dbus_message_unref)(DBusMessage *message);
extern int (*z_dbus_message_get_type)(DBusMessage *message);
extern dbus_uint32_t (*z_dbus_message_get_reply_serial)(DBusMessage *message);
extern const char *(*z_dbus_message_get_path)(DBusMessage *message);
extern const char *(*z_dbus_message_get_sender)(DBusMessage *message);
extern const char *(*z_dbus_message_get_error_name)(DBusMessage *message);
extern dbus_bool_t (*z_dbus_message_is_signal)(
    DBusMessage *message,
    const char *iface,
    const char *signal_name
);
extern dbus_bool_t (*z_dbus_message_has_signature)(DBusMessage *message, const char *signature);
extern void (*z_dbus_message_set_no_reply)(DBusMessage *message, dbus_bool_t no_reply);
extern dbus_bool_t (*z_dbus_message_iter_init)(DBusMessage *message, DBusMessageIter *iter);
extern void (*z_dbus_message_iter_init_append)(DBusMessage *message, DBusMessageIter *iter);
extern int (*z_dbus_message_iter_get_arg_type)(DBusMessageIter *iter);
extern dbus_bool_t (*z_dbus_message_iter_next)(DBusMessageIter *iter);
extern void (*z_dbus_message_iter_recurse)(DBusMessageIter *iter, DBusMessageIter *sub);
extern void (*z_dbus_message_iter_get_basic)(DBusMessageIter *iter, void *value);
extern dbus_bool_t (*z_dbus_message_iter_append_basic)(
    DBusMessageIter *iter,
    int type,
    const void *value
);
extern dbus_bool_t (*z_dbus_message_iter_open_container)(
    DBusMessageIter *iter,
    int type,
    const char *contained_signature,
    DBusMessageIter *sub
);
extern dbus_bool_t (*z_dbus_message_iter_close_container)(
    DBusMessageIter *iter,
    DBusMessageIter *sub
);
extern void (*z_dbus_message_iter_abandon_container_if_open)(
    DBusMessageIter *iter,
    DBusMessageIter *sub
);
extern dbus_bool_t (*z_dbus_threads_init_default)(void);
extern DBusMessage *(*z_dbus_message_new_method_return)(DBusMessage *message);
extern DBusMessage
    *(*z_dbus_message_new_error)(DBusMessage *message, const char *name, const char *text);
extern DBusMessage
    *(*z_dbus_message_new_signal)(const char *path, const char *iface, const char *name);
extern const char *(*z_dbus_message_get_interface)(DBusMessage *message);
extern const char *(*z_dbus_message_get_member)(DBusMessage *message);
extern dbus_bool_t (*z_dbus_message_get_no_reply)(DBusMessage *message);
#endif
