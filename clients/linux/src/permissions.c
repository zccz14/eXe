#include "exe_app.h"

#include <sys/stat.h>
#include <unistd.h>

static void add_perm(
    ExeAppState *st,
    const char *id,
    const char *title,
    const char *detail,
    bool granted,
    const char *status_text,
    const char *action_label
) {
    ExePermissionItem *item = g_new0(ExePermissionItem, 1);
    item->id = g_strdup(id);
    item->title = g_strdup(title);
    item->detail = g_strdup(detail);
    item->granted = granted;
    item->status_text = g_strdup(status_text);
    item->action_label = g_strdup(action_label);
    g_ptr_array_add(st->permissions, item);
}

static bool probe_portal_available(void) {
    GDBusConnection *bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, NULL);
    if (!bus) return false;
    GVariant *res = g_dbus_connection_call_sync(
        bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Properties",
        "Get",
        g_variant_new("(ss)", "org.freedesktop.portal.ScreenCast", "version"),
        NULL,
        G_DBUS_CALL_FLAGS_NONE,
        1000,
        NULL,
        NULL);
    g_object_unref(bus);
    if (!res) return false;
    g_variant_unref(res);
    return true;
}

static bool config_mode_secure(void) {
    char *dir = exe_config_dir();
    char *path = g_build_filename(dir, "config.toml", NULL);
    g_free(dir);
    struct stat sb;
    bool ok = true;
    if (stat(path, &sb) == 0) {
        ok = (sb.st_mode & 0077) == 0;
    }
    g_free(path);
    return ok;
}

void exe_refresh_permissions(ExeAppState *st) {
    g_ptr_array_set_size(st->permissions, 0);

    const char *session_type = g_getenv("XDG_SESSION_TYPE");
    const char *wayland = g_getenv("WAYLAND_DISPLAY");
    const char *x11 = g_getenv("DISPLAY");
    bool has_gui = (wayland && *wayland) || (x11 && *x11);
    char *gui_status = has_gui
        ? g_strdup_printf("图形会话已就绪（%s）", session_type ? session_type : (wayland ? "wayland" : "x11"))
        : g_strdup("未检测到 DISPLAY / WAYLAND_DISPLAY");
    add_perm(st, "gui", "图形桌面会话",
             "桌面截图与窗口自动化要求运行在 Wayland 或 X11 用户会话内",
             has_gui, gui_status, "打开系统设置");
    g_free(gui_status);

    bool portal_ok = probe_portal_available();
    add_perm(st, "portal", "XDG Desktop Portal（屏幕共享 / 远程输入）",
             "Wayland 下由系统 Portal 弹出原生授权对话框，确保截图与输入控制合规",
             portal_ok,
             portal_ok ? "已连接 org.freedesktop.portal.Desktop" : "未检测到 ScreenCast Portal（可安装 xdg-desktop-portal）",
             "唤起系统授权");

    bool uinput_ok = access("/dev/uinput", R_OK | W_OK) == 0;
    add_perm(st, "uinput", "输入设备权限 (/dev/uinput)",
             "部分桌面输入模拟工具（如 ydotool）需要读写 /dev/uinput 或加入 input 用户组",
             uinput_ok,
             uinput_ok ? "当前用户可访问 /dev/uinput" : "当前用户无权直接访问 /dev/uinput（普通 shell/Portal 仍可用）",
             "打开系统设置");

    bool key_ok = config_mode_secure();
    add_perm(st, "key_mode", "密钥文件权限 (0600)",
             "设备私钥 ~/.config/exe/config.toml 应仅对当前用户可读",
             key_ok,
             key_ok ? "权限安全（仅本用户可读写）" : "文件对同组或其他用户可见，建议立即收敛为 0600",
             "立即修复权限");

    bool auto_ok = exe_autostart_enabled();
    add_perm(st, "autostart", "登录时自动启动",
             "通过标准 XDG Autostart (~/.config/autostart/io.ntnl.exe.desktop) 保持设备在线",
             auto_ok,
             auto_ok ? "已开启登录自启" : "未开启登录自启",
             "开启自启");

    g_free(st->agent_browser_path);
    g_free(st->agent_desktop_path);
    st->agent_browser_path = exe_find_companion("agent-browser");
    st->agent_desktop_path = exe_find_companion("agent-desktop");
    exe_notify_refresh(st);
}

int exe_missing_permissions(const ExeAppState *st) {
    int missing = 0;
    for (guint i = 0; i < st->permissions->len; i++) {
        ExePermissionItem *item = g_ptr_array_index(st->permissions, i);
        if (!item->granted) missing++;
    }
    return missing;
}

static void open_desktop_settings(void) {
    const char *candidates[] = {
        "gnome-control-center",
        "systemsettings",
        "xfce4-settings-manager",
        NULL,
    };
    for (int i = 0; candidates[i]; i++) {
        char *prog = g_find_program_in_path(candidates[i]);
        if (prog) {
            char *argv[] = { prog, NULL };
            g_spawn_async(NULL, argv, NULL, 0, NULL, NULL, NULL, NULL);
            g_free(prog);
            return;
        }
    }
}

void exe_trigger_permission(ExeAppState *st, const char *id) {
    if (g_strcmp0(id, "key_mode") == 0) {
        char *dir = exe_config_dir();
        char *path = g_build_filename(dir, "config.toml", NULL);
        g_free(dir);
        chmod(path, 0600);
        g_free(path);
        g_free(st->last_message);
        st->last_message = g_strdup("已将 config.toml 权限修正为 0600");
        exe_refresh_permissions(st);
        return;
    }
    if (g_strcmp0(id, "autostart") == 0) {
        exe_set_autostart(st, true);
        return;
    }
    if (g_strcmp0(id, "portal") == 0) {
        GDBusConnection *bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, NULL);
        if (bus) {
            GVariantBuilder b;
            g_variant_builder_init(&b, G_VARIANT_TYPE_VARDICT);
            g_variant_builder_add(&b, "{sv}", "handle_token", g_variant_new_string("exe_perm_probe"));
            g_variant_builder_add(&b, "{sv}", "session_handle_token", g_variant_new_string("exe_session"));
            GVariant *res = g_dbus_connection_call_sync(
                bus,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.ScreenCast",
                "CreateSession",
                g_variant_new("(a{sv})", &b),
                NULL,
                G_DBUS_CALL_FLAGS_NONE,
                2000,
                NULL,
                NULL);
            if (res) g_variant_unref(res);
            g_object_unref(bus);
        }
        open_desktop_settings();
        g_free(st->last_message);
        st->last_message = g_strdup("已通过 XDG Desktop Portal 发起授权检测并打开系统设置");
        exe_refresh_permissions(st);
        return;
    }
    open_desktop_settings();
}
