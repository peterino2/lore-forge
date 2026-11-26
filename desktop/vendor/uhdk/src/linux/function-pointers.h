/* Typed runtime imports. libraries.c defines these using upstream typeof, so
 * the C compiler checks the Wayland signatures here against the pinned ABI. */
extern struct wl_display *(*z_wl_display_connect)(const char *);
extern void (*z_wl_display_disconnect)(struct wl_display *);
extern int (*z_wl_display_get_fd)(struct wl_display *);
extern int (*z_wl_display_dispatch_pending)(struct wl_display *);
extern int (*z_wl_display_prepare_read)(struct wl_display *);
extern int (*z_wl_display_read_events)(struct wl_display *);
extern void (*z_wl_display_cancel_read)(struct wl_display *);
extern int (*z_wl_display_flush)(struct wl_display *);
extern struct wl_proxy *(*z_wl_proxy_marshal_flags)(
    struct wl_proxy *,
    uint32_t,
    const struct wl_interface *,
    uint32_t,
    uint32_t,
    ...
);
extern int (*z_wl_proxy_add_listener)(struct wl_proxy *, void (**)(void), void *);
extern void (*z_wl_proxy_destroy)(struct wl_proxy *);
extern uint32_t (*z_wl_proxy_get_version)(struct wl_proxy *);
extern void (*z_wl_proxy_set_user_data)(struct wl_proxy *, void *);
extern void *(*z_wl_proxy_get_user_data)(struct wl_proxy *);
extern struct wl_egl_window *(*z_wl_egl_window_create)(struct wl_surface *, int, int);
extern void (*z_wl_egl_window_destroy)(struct wl_egl_window *);
extern void (*z_wl_egl_window_resize)(struct wl_egl_window *, int, int, int, int);

extern PFNEGLGETPLATFORMDISPLAYPROC z_eglGetPlatformDisplay;
extern PFNEGLINITIALIZEPROC z_eglInitialize;
extern PFNEGLTERMINATEPROC z_eglTerminate;
extern PFNEGLBINDAPIPROC z_eglBindAPI;
extern PFNEGLCHOOSECONFIGPROC z_eglChooseConfig;
extern PFNEGLCREATECONTEXTPROC z_eglCreateContext;
extern PFNEGLDESTROYCONTEXTPROC z_eglDestroyContext;
extern PFNEGLCREATEWINDOWSURFACEPROC z_eglCreateWindowSurface;
extern PFNEGLDESTROYSURFACEPROC z_eglDestroySurface;
extern PFNEGLMAKECURRENTPROC z_eglMakeCurrent;
extern PFNEGLGETCURRENTCONTEXTPROC z_eglGetCurrentContext;
extern PFNEGLSWAPBUFFERSPROC z_eglSwapBuffers;
extern PFNEGLSWAPINTERVALPROC z_eglSwapInterval;
extern PFNEGLGETPROCADDRESSPROC z_eglGetProcAddress;
extern PFNEGLRELEASETHREADPROC z_eglReleaseThread;
