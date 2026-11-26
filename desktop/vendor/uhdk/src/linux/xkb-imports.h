/* Pinned xkbcommon ABI; libraries.c checks these against upstream typeof. */
extern struct xkb_context *(*z_xkb_context_new)(enum xkb_context_flags flags);
extern void (*z_xkb_context_unref)(struct xkb_context *context);
extern struct xkb_keymap *(*z_xkb_keymap_new_from_string)(
    struct xkb_context *context,
    const char *string,
    enum xkb_keymap_format format,
    enum xkb_keymap_compile_flags flags
);
extern void (*z_xkb_keymap_unref)(struct xkb_keymap *keymap);
extern int (*z_xkb_keymap_key_repeats)(struct xkb_keymap *keymap, xkb_keycode_t key);
extern struct xkb_state *(*z_xkb_state_new)(struct xkb_keymap *keymap);
extern void (*z_xkb_state_unref)(struct xkb_state *state);
extern enum xkb_state_component (*z_xkb_state_update_mask)(
    struct xkb_state *state,
    xkb_mod_mask_t depressed_mods,
    xkb_mod_mask_t latched_mods,
    xkb_mod_mask_t locked_mods,
    xkb_layout_index_t depressed_layout,
    xkb_layout_index_t latched_layout,
    xkb_layout_index_t locked_layout
);
extern xkb_keysym_t (*z_xkb_state_key_get_one_sym)(struct xkb_state *state, xkb_keycode_t key);
extern int (*z_xkb_state_key_get_utf8)(
    struct xkb_state *state,
    xkb_keycode_t key,
    char *buffer,
    size_t size
);
extern int (*z_xkb_state_mod_name_is_active)(
    struct xkb_state *state,
    const char *name,
    enum xkb_state_component type
);
extern uint32_t (*z_xkb_keysym_to_utf32)(xkb_keysym_t keysym);
extern struct xkb_compose_table *(*z_xkb_compose_table_new_from_locale)(
    struct xkb_context *context,
    const char *locale,
    enum xkb_compose_compile_flags flags
);
extern void (*z_xkb_compose_table_unref)(struct xkb_compose_table *table);
extern struct xkb_compose_state *(*z_xkb_compose_state_new)(
    struct xkb_compose_table *table,
    enum xkb_compose_state_flags flags
);
extern void (*z_xkb_compose_state_unref)(struct xkb_compose_state *state);
extern enum xkb_compose_feed_result (*z_xkb_compose_state_feed)(
    struct xkb_compose_state *state,
    xkb_keysym_t keysym
);
extern void (*z_xkb_compose_state_reset)(struct xkb_compose_state *state);
extern enum xkb_compose_status (*z_xkb_compose_state_get_status)(struct xkb_compose_state *state);
extern int (*z_xkb_compose_state_get_utf8)(
    struct xkb_compose_state *state,
    char *buffer,
    size_t size
);
