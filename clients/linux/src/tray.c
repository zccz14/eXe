#include "exe_app.h"

static const char *SNI_XML =
    "<node>"
    "  <interface name='org.kde.StatusNotifierItem'>"
    "    <property name='Category' type='s' access='read'/>"
    "    <property name='Id' type='s' access='read'/>"
    "    <property name='Title' type='s' access='read'/>"
    "    <property name='Status' type='s' access='read'/>"
    "    <property name='IconName' type='s' access='read'/>"
    "    <property name='ItemIsMenu' type='b' access='read'/>"
    "    <method name='Activate'>"
    "      <arg name='x' type='i' direction='in'/>"
    "      <arg name='y' type='i' direction='in'/>"
    "    </method>"
    "    <method name='SecondaryActivate'>"
    "      <arg name='x' type='i' direction='in'/>"
    "      <arg name='y' type='i' direction='in'/>"
    "    </method>"
    "    <signal name='NewIcon'/>"
    "    <signal name='NewStatus'>"
    "      <arg name='status' type='s'/>"
    "    </signal>"
    "    <signal name='NewTitle'/>"
    "  </interface>"
    "</node>";

static void sni_method_call(
    GDBusConnection *conn,
    const gchar *sender,
    const gchar *obj_path,
    const gchar *iface,
    const gchar *method,
    GVariant *params,
    GDBusMethodInvocation *invocation,
    gpointer user_data
) {
    ExeAppState *st = user_data;
    if (g_strcmp0(method, "Activate") == 0) {
        exe_ui_toggle_popup(st);
    } else if (g_strcmp0(method, "SecondaryActivate") == 0) {
        exe_ui_open_panel(st, "device");
    }
    g_dbus_method_invocation_return_value(invocation, NULL);
}

static GVariant *sni_get_property(
    GDBusConnection *conn,
    const gchar *sender,
    const gchar *obj_path,
    const gchar *iface,
    const gchar *prop,
    GError **error,
    gpointer user_data
) {
    ExeAppState *st = user_data;
    if (g_strcmp0(prop, "Category") == 0) return g_variant_new_string("ApplicationStatus");
    if (g_strcmp0(prop, "Id") == 0) return g_variant_new_string("io.ntnl.exe");
    if (g_strcmp0(prop, "Title") == 0) {
        return g_variant_new_string(st->running ? "eXe — 设备运行中" : "eXe — 设备未运行");
    }
    if (g_strcmp0(prop, "Status") == 0) {
        return g_variant_new_string(exe_missing_permissions(st) > 0 ? "NeedsAttention" : "Active");
    }
    if (g_strcmp0(prop, "IconName") == 0) {
        if (!st->running) return g_variant_new_string("network-offline-symbolic");
        if (exe_missing_permissions(st) > 0 || st->needs_handover) {
            return g_variant_new_string("dialog-warning-symbolic");
        }
        return g_variant_new_string("network-transmit-receive-symbolic");
    }
    if (g_strcmp0(prop, "ItemIsMenu") == 0) return g_variant_new_boolean(FALSE);
    return NULL;
}

static const GDBusInterfaceVTable SNI_VTABLE = {
    .method_call = sni_method_call,
    .get_property = sni_get_property,
    .set_property = NULL,
    .padding = { NULL },
};

static void register_with_watcher(ExeAppState *st) {
    if (!st->session_bus) return;
    g_dbus_connection_call(
        st->session_bus,
        "org.kde.StatusNotifierWatcher",
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
        "RegisterStatusNotifierItem",
        g_variant_new("(s)", "/StatusNotifierItem"),
        NULL,
        G_DBUS_CALL_FLAGS_NONE,
        -1,
        NULL,
        NULL,
        NULL);
}

static void watcher_appeared(GDBusConnection *conn, const gchar *name, const gchar *owner, gpointer user_data) {
    register_with_watcher((ExeAppState *)user_data);
}

void exe_tray_init(ExeAppState *st) {
    st->session_bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, NULL);
    if (!st->session_bus) return;
    GDBusNodeInfo *info = g_dbus_node_info_new_for_xml(SNI_XML, NULL);
    if (!info) return;
    st->tray_reg_id = g_dbus_connection_register_object(
        st->session_bus,
        "/StatusNotifierItem",
        info->interfaces[0],
        &SNI_VTABLE,
        st,
        NULL,
        NULL);
    g_dbus_node_info_unref(info);
    st->tray_watcher_id = g_bus_watch_name_on_connection(
        st->session_bus,
        "org.kde.StatusNotifierWatcher",
        G_BUS_NAME_WATCHER_FLAGS_NONE,
        watcher_appeared,
        NULL,
        st,
        NULL);
    register_with_watcher(st);
}

void exe_tray_update(ExeAppState *st) {
    if (!st->session_bus || st->tray_reg_id == 0) return;
    g_dbus_connection_emit_signal(
        st->session_bus, NULL, "/StatusNotifierItem",
        "org.kde.StatusNotifierItem", "NewIcon", NULL, NULL);
    g_dbus_connection_emit_signal(
        st->session_bus, NULL, "/StatusNotifierItem",
        "org.kde.StatusNotifierItem", "NewTitle", NULL, NULL);
    const char *status = exe_missing_permissions(st) > 0 ? "NeedsAttention" : "Active";
    g_dbus_connection_emit_signal(
        st->session_bus, NULL, "/StatusNotifierItem",
        "org.kde.StatusNotifierItem", "NewStatus",
        g_variant_new("(s)", status), NULL);
}

void exe_tray_cleanup(ExeAppState *st) {
    if (st->tray_watcher_id) {
        g_bus_unwatch_name(st->tray_watcher_id);
        st->tray_watcher_id = 0;
    }
    if (st->session_bus && st->tray_reg_id) {
        g_dbus_connection_unregister_object(st->session_bus, st->tray_reg_id);
        st->tray_reg_id = 0;
    }
    g_clear_object(&st->session_bus);
}
