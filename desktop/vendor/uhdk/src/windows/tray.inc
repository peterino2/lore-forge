/* Included after image/menu helpers. Each icon owns a hidden top-level HWND to
 * receive Shell recovery broadcasts even when application windows are hidden. */
typedef struct Tray {
    uhdk_tray *handle;
    HWND window;
    HICON icon;
    GUID identity;
    WCHAR tooltip[128];
    BOOL added, destroyed;
    unsigned refs;
    HMENU tracking;
} Tray;
static const WCHAR tray_class[] = L"UHDK.Tray";
static UINT tray_restart;
#define Z_TRAY_MESSAGE (WM_APP + 20)

static NOTIFYICONDATAW trayData(Tray *t) {
    NOTIFYICONDATAW data = {0};
    data.cbSize = sizeof(data);
    data.hWnd = t->window;
    data.uID = 1;
    data.guidItem = t->identity;
    data.uFlags = NIF_GUID | NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = Z_TRAY_MESSAGE;
    data.hIcon = t->icon;
    memcpy(data.szTip, t->tooltip, sizeof(t->tooltip));
    return data;
}
static void traySync(Tray *t) {
    NOTIFYICONDATAW data = trayData(t);
    if (z_tray_desc(t->handle)->hidden) {
        if (t->added)
            Shell_NotifyIconW(NIM_DELETE, &data);
        t->added = FALSE;
        z_tray_state(t->handle, UHDK_FALSE, UHDK_STATUS_OK);
        return;
    }
    BOOL was_added = t->added;
    BOOL ok = Shell_NotifyIconW(was_added ? NIM_MODIFY : NIM_ADD, &data);
    if (!ok && was_added)
        ok = Shell_NotifyIconW(NIM_ADD, &data);
    t->added = ok;
    if (ok) {
        data.uVersion = NOTIFYICON_VERSION_4;
        if (!Shell_NotifyIconW(NIM_SETVERSION, &data)) {
            Shell_NotifyIconW(NIM_DELETE, &data);
            t->added = FALSE;
        }
    }
    z_tray_state(
        t->handle, (uhdk_bool)t->added, t->added ? UHDK_STATUS_OK : UHDK_STATUS_UNAVAILABLE
    );
}
static void trayRelease(Tray *t) {
    if (--t->refs == 0) {
        if (t->icon)
            DestroyIcon(t->icon);
        profileFree(t);
    }
}
static void trayMenu(Tray *t, POINT point) {
    uhdk_menu *root = z_tray_desc(t->handle)->menu;
    if (!root || t->tracking)
        return;
    HMENU menu = buildMenu(root, TRUE);
    if (!menu)
        return;
    t->refs++;
    uhdk_menu_retain(root);
    t->tracking = menu;
    if (point.x == -1 && point.y == -1) {
        NOTIFYICONIDENTIFIER id = {0};
        id.cbSize = sizeof(id);
        id.hWnd = t->window;
        id.uID = 1;
        id.guidItem = t->identity;
        RECT rect;
        if (SUCCEEDED(Shell_NotifyIconGetRect(&id, &rect)))
            point = (POINT){rect.left, rect.bottom};
        else
            GetCursorPos(&point);
    }
    SetForegroundWindow(t->window);
    TrackPopupMenuEx(
        menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, point.x, point.y, t->window, NULL
    );
    t->tracking = NULL;
    if (!t->destroyed) {
        PostMessageW(t->window, WM_NULL, 0, 0);
        NOTIFYICONDATAW data = trayData(t);
        Shell_NotifyIconW(NIM_SETFOCUS, &data);
    }
    DestroyMenu(menu);
    uhdk_menu_release(root);
    trayRelease(t);
}
static LRESULT CALLBACK trayProc(HWND window, UINT message, WPARAM wp, LPARAM lp) {
    Tray *t = (Tray *)GetWindowLongPtrW(window, GWLP_USERDATA);
    if (message == WM_NCCREATE) {
        t = ((CREATESTRUCTW *)lp)->lpCreateParams;
        t->window = window;
        SetWindowLongPtrW(window, GWLP_USERDATA, (LONG_PTR)t);
    }
    if (!t || t->destroyed)
        return DefWindowProcW(window, message, wp, lp);
    if (tray_restart && message == tray_restart) {
        t->added = FALSE;
        traySync(t);
        return 0;
    }
    if (message == Z_TRAY_MESSAGE) {
        POINT point = {GET_X_LPARAM(wp), GET_Y_LPARAM(wp)};
        switch (LOWORD(lp)) {
        case NIN_SELECT:
        case NIN_KEYSELECT:
            if (z_tray_desc(t->handle)->menu_on_primary)
                trayMenu(t, point);
            else
                z_tray_activate(t->handle, UHDK_TRAY_ACTIVATE_PRIMARY);
            break;
        case WM_CONTEXTMENU:
            trayMenu(t, point);
            break;
        case WM_MBUTTONUP:
            z_tray_activate(t->handle, UHDK_TRAY_ACTIVATE_SECONDARY);
            break;
        }
        return 0;
    }
    if (message == WM_MENUCOMMAND && t->tracking) {
        MENUITEMINFOW item = {0};
        item.cbSize = sizeof(item);
        item.fMask = MIIM_DATA;
        if (GetMenuItemInfoW((HMENU)lp, (UINT)wp, TRUE, &item))
            z_tray_command(t->handle, (const uhdk_menu_item *)item.dwItemData);
        return 0;
    }
    return DefWindowProcW(window, message, wp, lp);
}

uhdk_status z_native_tray_update(uhdk_tray *handle, const uhdk_tray_desc *desc) {
    HICON icon = createIcon(&desc->icon);
    if (!icon)
        return UHDK_STATUS_OS_ERROR;
    WCHAR *tooltip = wide(desc->tooltip.len ? desc->tooltip : desc->title);
    if (!tooltip) {
        DestroyIcon(icon);
        return UHDK_STATUS_OUT_OF_MEMORY;
    }
    Tray *t = z_object_native(handle);
    if (!t) {
        t = profileCalloc(1, sizeof(*t));
        if (!t) {
            DestroyIcon(icon);
            profileFree(tooltip);
            return UHDK_STATUS_OUT_OF_MEMORY;
        }
        t->handle = handle;
        t->refs = 1;
        /* Stable identity scoped by executable and application-defined item ID. */
        uint64_t hashes[2] = {14695981039346656037ull, 7809847782465536322ull};
        WCHAR executable[32768];
        DWORD len = GetModuleFileNameW(NULL, executable, 32768);
        for (unsigned j = 0; j < 2; j++) {
            for (DWORD i = 0; i < len; i++)
                hashes[j] = (hashes[j] ^ executable[i]) * 1099511628211ull;
            for (uint64_t i = 0; i < desc->id.len; i++)
                hashes[j] = (hashes[j] ^ (uint8_t)desc->id.ptr[i]) * 1099511628211ull;
        }
        memcpy(&t->identity, hashes, sizeof(t->identity));
        WNDCLASSEXW cls = {0};
        cls.cbSize = sizeof(cls);
        cls.lpfnWndProc = trayProc;
        cls.hInstance = GetModuleHandleW(NULL);
        cls.lpszClassName = tray_class;
        tray_restart = RegisterWindowMessageW(L"TaskbarCreated");
        if ((!RegisterClassExW(&cls) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) ||
            !CreateWindowExW(
                WS_EX_TOOLWINDOW,
                tray_class,
                L"",
                WS_POPUP,
                0,
                0,
                0,
                0,
                NULL,
                NULL,
                cls.hInstance,
                t
            )) {
            profileFree(t);
            profileFree(tooltip);
            DestroyIcon(icon);
            return UHDK_STATUS_OS_ERROR;
        }
        z_object_set_native(handle, t);
    }
    if (t->tracking)
        EndMenu();
    if (t->icon)
        DestroyIcon(t->icon);
    t->icon = icon;
    size_t length = z_wcslen(tooltip);
    if (length > 127)
        length = 127;
    if (length && tooltip[length - 1] >= 0xd800 && tooltip[length - 1] <= 0xdbff)
        length--;
    memcpy(t->tooltip, tooltip, length * sizeof(WCHAR));
    t->tooltip[length] = 0;
    profileFree(tooltip);
    traySync(t);
    return UHDK_STATUS_OK;
}
static void destroyTray(void *native) {
    Tray *t = native;
    t->destroyed = TRUE;
    if (t->tracking)
        EndMenu();
    NOTIFYICONDATAW data = trayData(t);
    if (t->added)
        Shell_NotifyIconW(NIM_DELETE, &data);
    SetWindowLongPtrW(t->window, GWLP_USERDATA, 0);
    DestroyWindow(t->window);
    trayRelease(t);
}
