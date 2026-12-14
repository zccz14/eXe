#include "exe_app.h"

#include <inttypes.h>
#include <string.h>

typedef struct {
    /* Tray popup widgets */
    GtkLabel *pop_status;
    GtkLabel *pop_addr;
    GtkLabel *pop_metrics;
    GtkLabel *pop_perm;
    GtkButton *pop_restart;
    GtkButton *pop_stop;

    /* Device page widgets */
    AdwActionRow *dev_addr_row;
    AdwActionRow *dev_relay_row;
    AdwActionRow *dev_bin_row;
    AdwActionRow *dev_status_row;
    GtkButton *dev_restart_btn;
    GtkButton *dev_stop_btn;
    GtkSwitch *autostart_switch;
    bool updating_switch;
    GtkLabel *dev_msg;
    GtkTextView *log_view;

    /* Auth page widgets */
    GtkListBox *trust_list;
    GtkEntry *new_caller_entry;
    GtkLabel *auth_msg;
    GtkListBox *auth_events_list;

    /* Stats page widgets */
    GtkLabel *stat_summary;
    GtkListBox *by_tool_list;
    GtkListBox *by_caller_list;
    GtkListBox *recent_calls_list;

    /* Permissions page widgets */
    GtkListBox *perm_list;
    AdwActionRow *cli_browser_row;
    AdwActionRow *cli_desktop_row;

    /* MCP page widgets */
    AdwActionRow *mcp_caller_row;
    GtkButton *mcp_init_btn;
    GtkListBox *mcp_devices_list;
    GtkEntry *mcp_label_entry;
    GtkEntry *mcp_addr_entry;
    GtkTextView *mcp_snippet_view;
} UiRefs;

static UiRefs UI;

static void copy_clipboard(const char *text) {
    if (!text) return;
    GdkDisplay *display = gdk_display_get_default();
    if (!display) return;
    gdk_clipboard_set_text(gdk_display_get_clipboard(display), text);
}

static void clear_listbox(GtkListBox *box) {
    GtkWidget *child;
    while ((child = gtk_widget_get_first_child(GTK_WIDGET(box))) != NULL) {
        gtk_list_box_remove(box, child);
    }
}

static void set_row_plain(AdwActionRow *row, const char *title, const char *subtitle) {
    char *t = g_markup_escape_text(title ? title : "", -1);
    adw_preferences_row_set_title(ADW_PREFERENCES_ROW(row), t);
    g_free(t);
    if (subtitle) {
        char *s = g_markup_escape_text(subtitle, -1);
        adw_action_row_set_subtitle(row, s);
        g_free(s);
    } else {
        adw_action_row_set_subtitle(row, "");
    }
}

static GtkWidget *make_boxed_list(void) {
    GtkWidget *list = gtk_list_box_new();
    gtk_list_box_set_selection_mode(GTK_LIST_BOX(list), GTK_SELECTION_NONE);
    gtk_widget_add_css_class(list, "boxed-list");
    return list;
}

static void on_copy_device_addr(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    copy_clipboard(st->device_address);
}

static void on_restart_clicked(GtkButton *btn, gpointer data) {
    exe_restart_device((ExeAppState *)data);
}

static void on_stop_clicked(GtkButton *btn, gpointer data) {
    exe_stop_device((ExeAppState *)data);
}

static void on_handover_clicked(GtkButton *btn, gpointer data) {
    exe_handover_service((ExeAppState *)data);
}

static void on_refresh_clicked(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    exe_reload_config(st);
    exe_refresh_stats(st);
    exe_refresh_permissions(st);
}

static gboolean on_autostart_state_set(GtkSwitch *sw, gboolean state, gpointer data) {
    ExeAppState *st = data;
    if (!UI.updating_switch) {
        exe_set_autostart(st, state != FALSE);
    }
    return FALSE;
}

static void on_allow_clicked(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    const char *raw = gtk_editable_get_text(GTK_EDITABLE(UI.new_caller_entry));
    char *addr = g_strstrip(g_strdup(raw ? raw : ""));
    if (!exe_base58_is_address(addr)) {
        gtk_label_set_text(UI.auth_msg, "不是有效的 eXe 地址");
        g_free(addr);
        return;
    }
    exe_allow_caller(st, addr);
    gtk_editable_set_text(GTK_EDITABLE(UI.new_caller_entry), "");
    g_free(addr);
}

static void on_revoke_row(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    const char *addr = g_object_get_data(G_OBJECT(btn), "addr");
    if (addr) exe_revoke_caller(st, addr);
}

static void on_perm_action(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    const char *id = g_object_get_data(G_OBJECT(btn), "perm_id");
    if (id) exe_trigger_permission(st, id);
}

static void on_open_panel_device(GtkButton *btn, gpointer data) {
    exe_ui_open_panel((ExeAppState *)data, "device");
}

static void on_open_panel_perms(GtkButton *btn, gpointer data) {
    exe_ui_open_panel((ExeAppState *)data, "permissions");
}

static void on_quit_clicked(GtkButton *btn, gpointer data) {
    exe_ui_quit((ExeAppState *)data);
}

static void on_init_caller(GtkButton *btn, gpointer data) {
    exe_init_caller((ExeAppState *)data);
}

static void on_copy_caller_addr(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    copy_clipboard(st->caller_address);
}

static void on_add_mcp_device(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    if (!st->caller_address) return;
    char *label = g_strstrip(g_strdup(gtk_editable_get_text(GTK_EDITABLE(UI.mcp_label_entry))));
    char *addr = g_strstrip(g_strdup(gtk_editable_get_text(GTK_EDITABLE(UI.mcp_addr_entry))));
    if (*label && exe_base58_is_address(addr)) {
        g_hash_table_insert(st->mcp_devices, label, addr);
        exe_save_mcp_devices(st);
        gtk_editable_set_text(GTK_EDITABLE(UI.mcp_label_entry), "");
        gtk_editable_set_text(GTK_EDITABLE(UI.mcp_addr_entry), "");
    } else {
        g_free(label);
        g_free(addr);
    }
}

static void on_remove_mcp_device(GtkButton *btn, gpointer data) {
    ExeAppState *st = data;
    const char *label = g_object_get_data(G_OBJECT(btn), "mcp_label");
    if (label && g_hash_table_remove(st->mcp_devices, label)) {
        exe_save_mcp_devices(st);
    }
}

static void on_copy_snippet(GtkButton *btn, gpointer data) {
    GtkTextBuffer *buf = gtk_text_view_get_buffer(UI.mcp_snippet_view);
    GtkTextIter start, end;
    gtk_text_buffer_get_bounds(buf, &start, &end);
    char *text = gtk_text_buffer_get_text(buf, &start, &end, FALSE);
    copy_clipboard(text);
    g_free(text);
}

static const char *outcome_label(const char *outcome) {
    if (g_strcmp0(outcome, "ok") == 0) return "成功";
    if (g_strcmp0(outcome, "failed") == 0) return "失败";
    if (g_strcmp0(outcome, "cancelled") == 0) return "取消";
    if (g_strcmp0(outcome, "rejected") == 0) return "拒绝";
    return outcome ? outcome : "-";
}

static void ui_refresh(ExeAppState *st) {
    const char *status_str = st->needs_handover
        ? "地址被 systemd 服务占用"
        : (st->running ? "设备运行中" : "设备未运行");
    int missing = exe_missing_permissions(st);

    /* 1. Tray popup */
    gtk_label_set_text(UI.pop_status, status_str);
    char *short_dev = exe_short_address(st->device_address);
    gtk_label_set_text(UI.pop_addr, st->device_address ? short_dev : "正在初始化密钥…");
    g_free(short_dev);
    char *pop_m = g_strdup_printf(
        "总调用 %" PRIu64 " · 24h %" PRIu64 " · 已授权 %u · 拒绝 %" PRIu64,
        st->stats.all, st->stats.last_24h, st->trust->len, st->stats.rejected);
    gtk_label_set_text(UI.pop_metrics, pop_m);
    g_free(pop_m);
    char *pop_p = missing > 0
        ? g_strdup_printf("有 %d 项系统权限未就绪", missing)
        : g_strdup("系统权限检查正常");
    gtk_label_set_text(UI.pop_perm, pop_p);
    g_free(pop_p);
    gtk_button_set_label(UI.pop_restart, st->running ? "重启" : "启动");
    gtk_widget_set_sensitive(GTK_WIDGET(UI.pop_stop), st->running);

    /* 2. Device page */
    set_row_plain(UI.dev_addr_row, "设备地址", st->device_address ? st->device_address : "正在初始化密钥…");
    GString *ep = g_string_new(NULL);
    for (guint i = 0; i < st->endpoints->len; i++) {
        if (i > 0) g_string_append(ep, "  ");
        g_string_append(ep, g_ptr_array_index(st->endpoints, i));
    }
    set_row_plain(UI.dev_relay_row, "中继端点", ep->len > 0 ? ep->str : "-");
    g_string_free(ep, TRUE);
    char *bin = exe_find_binary();
    set_row_plain(UI.dev_bin_row, "设备内核", bin ? bin : "未找到 exe");
    g_free(bin);
    char *full_status = st->last_exit
        ? g_strdup_printf("%s（上次 %s）", status_str, st->last_exit)
        : g_strdup(status_str);
    set_row_plain(UI.dev_status_row, "运行状态", full_status);
    g_free(full_status);
    gtk_button_set_label(UI.dev_restart_btn, st->running ? "重启设备" : "启动设备");
    gtk_widget_set_sensitive(GTK_WIDGET(UI.dev_stop_btn), st->running);

    UI.updating_switch = true;
    gtk_switch_set_active(UI.autostart_switch, exe_autostart_enabled());
    UI.updating_switch = false;

    gtk_label_set_text(UI.dev_msg, st->last_message ? st->last_message : "");
    gtk_label_set_text(UI.auth_msg, st->last_message ? st->last_message : "");

    GString *logs = g_string_new(NULL);
    guint start_i = st->log_lines->len > 200 ? st->log_lines->len - 200 : 0;
    for (guint i = start_i; i < st->log_lines->len; i++) {
        g_string_append(logs, g_ptr_array_index(st->log_lines, i));
        g_string_append_c(logs, '\n');
    }
    GtkTextBuffer *lbuf = gtk_text_view_get_buffer(UI.log_view);
    gtk_text_buffer_set_text(lbuf, logs->len > 0 ? logs->str : "（尚无输出）", -1);
    g_string_free(logs, TRUE);

    /* 3. Auth page */
    clear_listbox(UI.trust_list);
    if (st->trust->len == 0) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（尚未授权任何调用方）", "所有外部调用都会被本机验签拒绝");
        gtk_list_box_append(UI.trust_list, row);
    } else {
        for (guint i = 0; i < st->trust->len; i++) {
            const char *addr = g_ptr_array_index(st->trust, i);
            GtkWidget *row = adw_action_row_new();
            char *sub = g_strdup("尚无调用记录");
            for (guint j = 0; j < st->stats.by_caller->len; j++) {
                ExeCallerStat *cs = g_ptr_array_index(st->stats.by_caller, j);
                if (g_strcmp0(cs->caller, addr) == 0) {
                    char *ts = exe_format_ts(cs->last_seen);
                    g_free(sub);
                    sub = g_strdup_printf("累计 %" PRIu64 " 次（成功 %" PRIu64 " · 失败 %" PRIu64 "）· 最近 %s",
                                          cs->total, cs->ok, cs->failed, ts);
                    g_free(ts);
                    break;
                }
            }
            set_row_plain(ADW_ACTION_ROW(row), addr, sub);
            g_free(sub);
            GtkWidget *rev = gtk_button_new_with_label("撤销");
            gtk_widget_add_css_class(rev, "destructive-action");
            gtk_widget_set_valign(rev, GTK_ALIGN_CENTER);
            g_object_set_data_full(G_OBJECT(rev), "addr", g_strdup(addr), g_free);
            g_signal_connect(rev, "clicked", G_CALLBACK(on_revoke_row), st);
            adw_action_row_add_suffix(ADW_ACTION_ROW(row), rev);
            gtk_list_box_append(UI.trust_list, row);
        }
    }

    clear_listbox(UI.auth_events_list);
    if (st->stats.auth_events->len == 0) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（暂无授权变更记录）", NULL);
        gtk_list_box_append(UI.auth_events_list, row);
    } else {
        for (guint i = 0; i < st->stats.auth_events->len; i++) {
            ExeAuthRecord *r = g_ptr_array_index(st->stats.auth_events, i);
            char *ts = exe_format_ts(r->ts);
            char *title = g_strdup_printf("[%s] %s",
                                          g_strcmp0(r->action, "grant") == 0 ? "授权" : "撤销",
                                          r->address ? r->address : "-");
            char *sub = g_strdup_printf("来源: %s · 时间: %s", r->source ? r->source : "cli", ts);
            GtkWidget *row = adw_action_row_new();
            set_row_plain(ADW_ACTION_ROW(row), title, sub);
            gtk_list_box_append(UI.auth_events_list, row);
            g_free(ts);
            g_free(title);
            g_free(sub);
        }
    }

    /* 4. Stats page */
    char *sum = g_strdup_printf(
        "累计 %" PRIu64 " · 成功 %" PRIu64 " · 失败 %" PRIu64 " · 取消 %" PRIu64
        " · 验签拒绝 %" PRIu64 "\n近 24 小时 %" PRIu64 " · 近 7 天 %" PRIu64
        " · 平均耗时 %" PRIu64 " ms",
        st->stats.all, st->stats.ok, st->stats.failed, st->stats.cancelled,
        st->stats.rejected, st->stats.last_24h, st->stats.last_7d, st->stats.avg_duration_ms);
    gtk_label_set_text(UI.stat_summary, sum);
    g_free(sum);

    clear_listbox(UI.by_tool_list);
    if (st->stats.by_tool->len == 0) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（暂无工具统计）", NULL);
        gtk_list_box_append(UI.by_tool_list, row);
    } else {
        for (guint i = 0; i < st->stats.by_tool->len; i++) {
            ExeToolStat *ts = g_ptr_array_index(st->stats.by_tool, i);
            char *sub = g_strdup_printf("总 %" PRIu64 " · 成功 %" PRIu64 " · 失败 %" PRIu64 " · 均 %" PRIu64 "ms",
                                        ts->total, ts->ok, ts->failed, ts->avg_duration_ms);
            GtkWidget *row = adw_action_row_new();
            set_row_plain(ADW_ACTION_ROW(row), ts->tool, sub);
            gtk_list_box_append(UI.by_tool_list, row);
            g_free(sub);
        }
    }

    clear_listbox(UI.by_caller_list);
    if (st->stats.by_caller->len == 0) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（暂无调用方统计）", NULL);
        gtk_list_box_append(UI.by_caller_list, row);
    } else {
        for (guint i = 0; i < st->stats.by_caller->len; i++) {
            ExeCallerStat *cs = g_ptr_array_index(st->stats.by_caller, i);
            char *sub = g_strdup_printf("总 %" PRIu64 " · 成功 %" PRIu64 " · 拒绝 %" PRIu64,
                                        cs->total, cs->ok, cs->rejected);
            GtkWidget *row = adw_action_row_new();
            set_row_plain(ADW_ACTION_ROW(row), cs->caller, sub);
            gtk_list_box_append(UI.by_caller_list, row);
            g_free(sub);
        }
    }

    clear_listbox(UI.recent_calls_list);
    if (st->stats.recent_calls->len == 0) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（还没有调用记录）", NULL);
        gtk_list_box_append(UI.recent_calls_list, row);
    } else {
        for (guint i = 0; i < st->stats.recent_calls->len; i++) {
            ExeCallRecord *r = g_ptr_array_index(st->stats.recent_calls, i);
            char *ts = exe_format_ts(r->ts);
            char *sc = exe_short_address(r->caller);
            char *title = g_strdup_printf("[%s] %s · %s",
                                          outcome_label(r->outcome),
                                          (r->tool && *r->tool) ? r->tool : "—",
                                          sc);
            const char *note = r->code ? r->code : (r->detail ? r->detail : "");
            char *sub = g_strdup_printf("%s · %" PRIu64 " ms%s%s",
                                        ts, r->duration_ms, *note ? " · " : "", note);
            GtkWidget *row = adw_action_row_new();
            set_row_plain(ADW_ACTION_ROW(row), title, sub);
            gtk_list_box_append(UI.recent_calls_list, row);
            g_free(ts);
            g_free(sc);
            g_free(title);
            g_free(sub);
        }
    }

    /* 5. Permissions page */
    clear_listbox(UI.perm_list);
    for (guint i = 0; i < st->permissions->len; i++) {
        ExePermissionItem *item = g_ptr_array_index(st->permissions, i);
        GtkWidget *row = adw_action_row_new();
        char *title = g_strdup_printf("%s %s", item->granted ? "✓" : "!", item->title);
        char *sub = g_strdup_printf("%s — %s", item->status_text, item->detail);
        set_row_plain(ADW_ACTION_ROW(row), title, sub);
        g_free(title);
        g_free(sub);
        GtkWidget *btn = gtk_button_new_with_label(item->action_label);
        if (!item->granted) gtk_widget_add_css_class(btn, "suggested-action");
        gtk_widget_set_valign(btn, GTK_ALIGN_CENTER);
        g_object_set_data_full(G_OBJECT(btn), "perm_id", g_strdup(item->id), g_free);
        g_signal_connect(btn, "clicked", G_CALLBACK(on_perm_action), st);
        adw_action_row_add_suffix(ADW_ACTION_ROW(row), btn);
        gtk_list_box_append(UI.perm_list, row);
    }
    set_row_plain(UI.cli_browser_row, "agent-browser",
                  st->agent_browser_path ? st->agent_browser_path : "未安装（npm install -g agent-browser）");
    set_row_plain(UI.cli_desktop_row, "agent-desktop",
                  st->agent_desktop_path ? st->agent_desktop_path : "未安装（npm install -g agent-desktop）");

    /* 6. MCP page */
    set_row_plain(UI.mcp_caller_row, "本机调用方地址",
                  st->caller_address ? st->caller_address : "尚未初始化调用方钥匙");
    gtk_widget_set_visible(GTK_WIDGET(UI.mcp_init_btn), st->caller_address == NULL);
    clear_listbox(UI.mcp_devices_list);
    GHashTableIter iter;
    gpointer k, v;
    g_hash_table_iter_init(&iter, st->mcp_devices);
    bool any_mcp = false;
    while (g_hash_table_iter_next(&iter, &k, &v)) {
        any_mcp = true;
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), (const char *)k, (const char *)v);
        GtkWidget *del = gtk_button_new_with_label("删除");
        gtk_widget_add_css_class(del, "destructive-action");
        gtk_widget_set_valign(del, GTK_ALIGN_CENTER);
        g_object_set_data_full(G_OBJECT(del), "mcp_label", g_strdup((const char *)k), g_free);
        g_signal_connect(del, "clicked", G_CALLBACK(on_remove_mcp_device), st);
        adw_action_row_add_suffix(ADW_ACTION_ROW(row), del);
        gtk_list_box_append(UI.mcp_devices_list, row);
    }
    if (!any_mcp) {
        GtkWidget *row = adw_action_row_new();
        set_row_plain(ADW_ACTION_ROW(row), "（尚未添加远端设备）", NULL);
        gtk_list_box_append(UI.mcp_devices_list, row);
    }
    char *bin_for_mcp = exe_find_binary();
    char *snippet = g_strdup_printf(
        "{\n"
        "  \"mcpServers\": {\n"
        "    \"%s\": {\n"
        "      \"type\": \"stdio\",\n"
        "      \"command\": \"%s\",\n"
        "      \"args\": [\"mcp\"]\n"
        "    }\n"
        "  }\n"
        "}",
        st->caller_prefix ? st->caller_prefix : "exe",
        bin_for_mcp ? bin_for_mcp : "exe");
    g_free(bin_for_mcp);
    gtk_text_buffer_set_text(gtk_text_view_get_buffer(UI.mcp_snippet_view), snippet, -1);
    g_free(snippet);
}

static GtkWidget *scroll_page(GtkWidget *child) {
    GtkWidget *sc = gtk_scrolled_window_new();
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(sc), GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
    gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(sc), child);
    return sc;
}

static GtkWidget *make_section_box(void) {
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 14);
    gtk_widget_set_margin_top(box, 16);
    gtk_widget_set_margin_bottom(box, 16);
    gtk_widget_set_margin_start(box, 18);
    gtk_widget_set_margin_end(box, 18);
    return box;
}

static GtkWidget *build_device_page(ExeAppState *st) {
    GtkWidget *box = make_section_box();
    GtkWidget *list = make_boxed_list();

    UI.dev_addr_row = ADW_ACTION_ROW(adw_action_row_new());
    GtkWidget *copy_btn = gtk_button_new_with_label("复制");
    gtk_widget_set_valign(copy_btn, GTK_ALIGN_CENTER);
    g_signal_connect(copy_btn, "clicked", G_CALLBACK(on_copy_device_addr), st);
    adw_action_row_add_suffix(UI.dev_addr_row, copy_btn);
    gtk_list_box_append(GTK_LIST_BOX(list), GTK_WIDGET(UI.dev_addr_row));

    UI.dev_relay_row = ADW_ACTION_ROW(adw_action_row_new());
    gtk_list_box_append(GTK_LIST_BOX(list), GTK_WIDGET(UI.dev_relay_row));

    UI.dev_bin_row = ADW_ACTION_ROW(adw_action_row_new());
    gtk_list_box_append(GTK_LIST_BOX(list), GTK_WIDGET(UI.dev_bin_row));

    UI.dev_status_row = ADW_ACTION_ROW(adw_action_row_new());
    gtk_list_box_append(GTK_LIST_BOX(list), GTK_WIDGET(UI.dev_status_row));

    GtkWidget *auto_row = adw_action_row_new();
    set_row_plain(ADW_ACTION_ROW(auto_row), "登录时自动启动", "写入 ~/.config/autostart/io.ntnl.exe.desktop");
    UI.autostart_switch = GTK_SWITCH(gtk_switch_new());
    gtk_widget_set_valign(GTK_WIDGET(UI.autostart_switch), GTK_ALIGN_CENTER);
    g_signal_connect(UI.autostart_switch, "state-set", G_CALLBACK(on_autostart_state_set), st);
    adw_action_row_add_suffix(ADW_ACTION_ROW(auto_row), GTK_WIDGET(UI.autostart_switch));
    gtk_list_box_append(GTK_LIST_BOX(list), auto_row);
    gtk_box_append(GTK_BOX(box), list);

    GtkWidget *actions = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    UI.dev_restart_btn = GTK_BUTTON(gtk_button_new_with_label("重启设备"));
    gtk_widget_add_css_class(GTK_WIDGET(UI.dev_restart_btn), "suggested-action");
    g_signal_connect(UI.dev_restart_btn, "clicked", G_CALLBACK(on_restart_clicked), st);
    UI.dev_stop_btn = GTK_BUTTON(gtk_button_new_with_label("停止"));
    g_signal_connect(UI.dev_stop_btn, "clicked", G_CALLBACK(on_stop_clicked), st);
    GtkWidget *handover = gtk_button_new_with_label("移除/接手 systemd 服务");
    g_signal_connect(handover, "clicked", G_CALLBACK(on_handover_clicked), st);
    gtk_box_append(GTK_BOX(actions), GTK_WIDGET(UI.dev_restart_btn));
    gtk_box_append(GTK_BOX(actions), GTK_WIDGET(UI.dev_stop_btn));
    gtk_box_append(GTK_BOX(actions), handover);
    gtk_box_append(GTK_BOX(box), actions);

    UI.dev_msg = GTK_LABEL(gtk_label_new(""));
    gtk_label_set_xalign(UI.dev_msg, 0.0f);
    gtk_widget_add_css_class(GTK_WIDGET(UI.dev_msg), "dim-label");
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.dev_msg));

    GtkWidget *log_title = gtk_label_new("设备实时日志");
    gtk_label_set_xalign(GTK_LABEL(log_title), 0.0f);
    gtk_widget_add_css_class(log_title, "heading");
    gtk_box_append(GTK_BOX(box), log_title);

    UI.log_view = GTK_TEXT_VIEW(gtk_text_view_new());
    gtk_text_view_set_editable(UI.log_view, FALSE);
    gtk_text_view_set_monospace(UI.log_view, TRUE);
    GtkWidget *log_sc = gtk_scrolled_window_new();
    gtk_widget_set_size_request(log_sc, -1, 220);
    gtk_scrolled_window_set_child(GTK_SCROLLED_WINDOW(log_sc), GTK_WIDGET(UI.log_view));
    gtk_box_append(GTK_BOX(box), log_sc);

    return scroll_page(box);
}

static GtkWidget *build_auth_page(ExeAppState *st) {
    GtkWidget *box = make_section_box();

    GtkWidget *h1 = gtk_label_new("授权管理（trust 列表，2 秒内热生效）");
    gtk_label_set_xalign(GTK_LABEL(h1), 0.0f);
    gtk_widget_add_css_class(h1, "heading");
    gtk_box_append(GTK_BOX(box), h1);

    UI.trust_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.trust_list));

    GtkWidget *add_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    UI.new_caller_entry = GTK_ENTRY(gtk_entry_new());
    gtk_entry_set_placeholder_text(UI.new_caller_entry, "输入调用方地址（Base58）");
    gtk_widget_set_hexpand(GTK_WIDGET(UI.new_caller_entry), TRUE);
    GtkWidget *allow_btn = gtk_button_new_with_label("允许");
    gtk_widget_add_css_class(allow_btn, "suggested-action");
    g_signal_connect(allow_btn, "clicked", G_CALLBACK(on_allow_clicked), st);
    gtk_box_append(GTK_BOX(add_row), GTK_WIDGET(UI.new_caller_entry));
    gtk_box_append(GTK_BOX(add_row), allow_btn);
    gtk_box_append(GTK_BOX(box), add_row);

    UI.auth_msg = GTK_LABEL(gtk_label_new(""));
    gtk_label_set_xalign(UI.auth_msg, 0.0f);
    gtk_widget_add_css_class(GTK_WIDGET(UI.auth_msg), "dim-label");
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.auth_msg));

    GtkWidget *h2 = gtk_label_new("授权变更记录");
    gtk_label_set_xalign(GTK_LABEL(h2), 0.0f);
    gtk_widget_add_css_class(h2, "heading");
    gtk_box_append(GTK_BOX(box), h2);

    UI.auth_events_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.auth_events_list));

    return scroll_page(box);
}

static GtkWidget *build_stats_page(ExeAppState *st) {
    GtkWidget *box = make_section_box();

    GtkWidget *h0 = gtk_label_new("调用总览");
    gtk_label_set_xalign(GTK_LABEL(h0), 0.0f);
    gtk_widget_add_css_class(h0, "heading");
    gtk_box_append(GTK_BOX(box), h0);

    UI.stat_summary = GTK_LABEL(gtk_label_new(""));
    gtk_label_set_xalign(UI.stat_summary, 0.0f);
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.stat_summary));

    GtkWidget *h1 = gtk_label_new("按工具统计");
    gtk_label_set_xalign(GTK_LABEL(h1), 0.0f);
    gtk_widget_add_css_class(h1, "heading");
    gtk_box_append(GTK_BOX(box), h1);
    UI.by_tool_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.by_tool_list));

    GtkWidget *h2 = gtk_label_new("按调用方统计");
    gtk_label_set_xalign(GTK_LABEL(h2), 0.0f);
    gtk_widget_add_css_class(h2, "heading");
    gtk_box_append(GTK_BOX(box), h2);
    UI.by_caller_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.by_caller_list));

    GtkWidget *h3 = gtk_label_new("最近调用记录");
    gtk_label_set_xalign(GTK_LABEL(h3), 0.0f);
    gtk_widget_add_css_class(h3, "heading");
    gtk_box_append(GTK_BOX(box), h3);
    UI.recent_calls_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.recent_calls_list));

    return scroll_page(box);
}

static GtkWidget *build_permissions_page(ExeAppState *st) {
    GtkWidget *box = make_section_box();

    GtkWidget *h1 = gtk_label_new("Linux 系统权限检测与授权唤起");
    gtk_label_set_xalign(GTK_LABEL(h1), 0.0f);
    gtk_widget_add_css_class(h1, "heading");
    gtk_box_append(GTK_BOX(box), h1);

    UI.perm_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.perm_list));

    GtkWidget *recheck = gtk_button_new_with_label("全部重新检测");
    gtk_widget_set_halign(recheck, GTK_ALIGN_START);
    g_signal_connect(recheck, "clicked", G_CALLBACK(on_refresh_clicked), st);
    gtk_box_append(GTK_BOX(box), recheck);

    GtkWidget *h2 = gtk_label_new("浏览器与桌面辅助 CLI");
    gtk_label_set_xalign(GTK_LABEL(h2), 0.0f);
    gtk_widget_add_css_class(h2, "heading");
    gtk_box_append(GTK_BOX(box), h2);

    GtkWidget *cli_list = make_boxed_list();
    UI.cli_browser_row = ADW_ACTION_ROW(adw_action_row_new());
    UI.cli_desktop_row = ADW_ACTION_ROW(adw_action_row_new());
    gtk_list_box_append(GTK_LIST_BOX(cli_list), GTK_WIDGET(UI.cli_browser_row));
    gtk_list_box_append(GTK_LIST_BOX(cli_list), GTK_WIDGET(UI.cli_desktop_row));
    gtk_box_append(GTK_BOX(box), cli_list);

    return scroll_page(box);
}

static GtkWidget *build_mcp_page(ExeAppState *st) {
    GtkWidget *box = make_section_box();

    GtkWidget *caller_list = make_boxed_list();
    UI.mcp_caller_row = ADW_ACTION_ROW(adw_action_row_new());
    GtkWidget *copy_c = gtk_button_new_with_label("复制");
    gtk_widget_set_valign(copy_c, GTK_ALIGN_CENTER);
    g_signal_connect(copy_c, "clicked", G_CALLBACK(on_copy_caller_addr), st);
    adw_action_row_add_suffix(UI.mcp_caller_row, copy_c);
    gtk_list_box_append(GTK_LIST_BOX(caller_list), GTK_WIDGET(UI.mcp_caller_row));
    gtk_box_append(GTK_BOX(box), caller_list);

    UI.mcp_init_btn = GTK_BUTTON(gtk_button_new_with_label("初始化调用方钥匙"));
    gtk_widget_add_css_class(GTK_WIDGET(UI.mcp_init_btn), "suggested-action");
    gtk_widget_set_halign(GTK_WIDGET(UI.mcp_init_btn), GTK_ALIGN_START);
    g_signal_connect(UI.mcp_init_btn, "clicked", G_CALLBACK(on_init_caller), st);
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.mcp_init_btn));

    GtkWidget *h1 = gtk_label_new("设备表");
    gtk_label_set_xalign(GTK_LABEL(h1), 0.0f);
    gtk_widget_add_css_class(h1, "heading");
    gtk_box_append(GTK_BOX(box), h1);

    UI.mcp_devices_list = GTK_LIST_BOX(make_boxed_list());
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.mcp_devices_list));

    GtkWidget *add_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    UI.mcp_label_entry = GTK_ENTRY(gtk_entry_new());
    gtk_entry_set_placeholder_text(UI.mcp_label_entry, "别名");
    UI.mcp_addr_entry = GTK_ENTRY(gtk_entry_new());
    gtk_entry_set_placeholder_text(UI.mcp_addr_entry, "设备 Base58 地址");
    gtk_widget_set_hexpand(GTK_WIDGET(UI.mcp_addr_entry), TRUE);
    GtkWidget *add_btn = gtk_button_new_with_label("添加");
    g_signal_connect(add_btn, "clicked", G_CALLBACK(on_add_mcp_device), st);
    gtk_box_append(GTK_BOX(add_row), GTK_WIDGET(UI.mcp_label_entry));
    gtk_box_append(GTK_BOX(add_row), GTK_WIDGET(UI.mcp_addr_entry));
    gtk_box_append(GTK_BOX(add_row), add_btn);
    gtk_box_append(GTK_BOX(box), add_row);

    GtkWidget *h2 = gtk_label_new("Harness 配置片段");
    gtk_label_set_xalign(GTK_LABEL(h2), 0.0f);
    gtk_widget_add_css_class(h2, "heading");
    gtk_box_append(GTK_BOX(box), h2);

    UI.mcp_snippet_view = GTK_TEXT_VIEW(gtk_text_view_new());
    gtk_text_view_set_editable(UI.mcp_snippet_view, FALSE);
    gtk_text_view_set_monospace(UI.mcp_snippet_view, TRUE);
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.mcp_snippet_view));

    GtkWidget *copy_s = gtk_button_new_with_label("复制配置");
    gtk_widget_set_halign(copy_s, GTK_ALIGN_START);
    g_signal_connect(copy_s, "clicked", G_CALLBACK(on_copy_snippet), st);
    gtk_box_append(GTK_BOX(box), copy_s);

    return scroll_page(box);
}

static void build_tray_popup(ExeAppState *st) {
    GtkWidget *win = adw_window_new();
    gtk_window_set_title(GTK_WINDOW(win), "eXe");
    gtk_window_set_default_size(GTK_WINDOW(win), 340, -1);
    gtk_window_set_resizable(GTK_WINDOW(win), FALSE);
    gtk_window_set_hide_on_close(GTK_WINDOW(win), TRUE);

    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 10);
    gtk_widget_set_margin_top(box, 14);
    gtk_widget_set_margin_bottom(box, 14);
    gtk_widget_set_margin_start(box, 14);
    gtk_widget_set_margin_end(box, 14);

    GtkWidget *head = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    GtkWidget *titles = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
    GtkWidget *brand = gtk_label_new("eXe");
    gtk_label_set_xalign(GTK_LABEL(brand), 0.0f);
    gtk_widget_add_css_class(brand, "title-4");
    UI.pop_status = GTK_LABEL(gtk_label_new("设备运行中"));
    gtk_label_set_xalign(UI.pop_status, 0.0f);
    gtk_widget_add_css_class(GTK_WIDGET(UI.pop_status), "dim-label");
    gtk_box_append(GTK_BOX(titles), brand);
    gtk_box_append(GTK_BOX(titles), GTK_WIDGET(UI.pop_status));
    gtk_widget_set_hexpand(titles, TRUE);
    UI.pop_restart = GTK_BUTTON(gtk_button_new_with_label("重启"));
    g_signal_connect(UI.pop_restart, "clicked", G_CALLBACK(on_restart_clicked), st);
    UI.pop_stop = GTK_BUTTON(gtk_button_new_with_label("停止"));
    g_signal_connect(UI.pop_stop, "clicked", G_CALLBACK(on_stop_clicked), st);
    gtk_box_append(GTK_BOX(head), titles);
    gtk_box_append(GTK_BOX(head), GTK_WIDGET(UI.pop_restart));
    gtk_box_append(GTK_BOX(head), GTK_WIDGET(UI.pop_stop));
    gtk_box_append(GTK_BOX(box), head);

    gtk_box_append(GTK_BOX(box), gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));

    GtkWidget *addr_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    UI.pop_addr = GTK_LABEL(gtk_label_new("-"));
    gtk_label_set_xalign(UI.pop_addr, 0.0f);
    gtk_widget_set_hexpand(GTK_WIDGET(UI.pop_addr), TRUE);
    GtkWidget *copy_btn = gtk_button_new_with_label("复制地址");
    g_signal_connect(copy_btn, "clicked", G_CALLBACK(on_copy_device_addr), st);
    gtk_box_append(GTK_BOX(addr_row), GTK_WIDGET(UI.pop_addr));
    gtk_box_append(GTK_BOX(addr_row), copy_btn);
    gtk_box_append(GTK_BOX(box), addr_row);

    UI.pop_metrics = GTK_LABEL(gtk_label_new(""));
    gtk_label_set_xalign(UI.pop_metrics, 0.0f);
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(UI.pop_metrics));

    GtkWidget *perm_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    UI.pop_perm = GTK_LABEL(gtk_label_new(""));
    gtk_label_set_xalign(UI.pop_perm, 0.0f);
    gtk_widget_set_hexpand(GTK_WIDGET(UI.pop_perm), TRUE);
    GtkWidget *perm_btn = gtk_button_new_with_label("检查权限");
    g_signal_connect(perm_btn, "clicked", G_CALLBACK(on_open_panel_perms), st);
    gtk_box_append(GTK_BOX(perm_row), GTK_WIDGET(UI.pop_perm));
    gtk_box_append(GTK_BOX(perm_row), perm_btn);
    gtk_box_append(GTK_BOX(box), perm_row);

    gtk_box_append(GTK_BOX(box), gtk_separator_new(GTK_ORIENTATION_HORIZONTAL));

    GtkWidget *foot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    GtkWidget *open_btn = gtk_button_new_with_label("打开控制面板");
    gtk_widget_add_css_class(open_btn, "suggested-action");
    gtk_widget_set_hexpand(open_btn, TRUE);
    g_signal_connect(open_btn, "clicked", G_CALLBACK(on_open_panel_device), st);
    GtkWidget *quit_btn = gtk_button_new_with_label("退出");
    g_signal_connect(quit_btn, "clicked", G_CALLBACK(on_quit_clicked), st);
    gtk_box_append(GTK_BOX(foot), open_btn);
    gtk_box_append(GTK_BOX(foot), quit_btn);
    gtk_box_append(GTK_BOX(box), foot);

    adw_window_set_content(ADW_WINDOW(win), box);
    st->tray_popup = GTK_WINDOW(win);
}

void exe_ui_build(ExeAppState *st) {
    GtkWidget *win = adw_application_window_new(GTK_APPLICATION(st->app));
    gtk_window_set_title(GTK_WINDOW(win), "eXe 控制面板");
    gtk_window_set_default_size(GTK_WINDOW(win), 940, 640);
    gtk_window_set_hide_on_close(GTK_WINDOW(win), TRUE);

    GtkWidget *toolbar = adw_toolbar_view_new();
    GtkWidget *header = adw_header_bar_new();
    GtkWidget *refresh_btn = gtk_button_new_from_icon_name("view-refresh-symbolic");
    gtk_widget_set_tooltip_text(refresh_btn, "刷新");
    g_signal_connect(refresh_btn, "clicked", G_CALLBACK(on_refresh_clicked), st);
    adw_header_bar_pack_end(ADW_HEADER_BAR(header), refresh_btn);
    adw_toolbar_view_add_top_bar(ADW_TOOLBAR_VIEW(toolbar), header);

    GtkWidget *split = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
    GtkWidget *stack = gtk_stack_new();
    gtk_widget_set_hexpand(stack, TRUE);
    gtk_widget_set_vexpand(stack, TRUE);
    gtk_stack_add_titled(GTK_STACK(stack), build_device_page(st), "device", "设备");
    gtk_stack_add_titled(GTK_STACK(stack), build_auth_page(st), "auth", "授权与记录");
    gtk_stack_add_titled(GTK_STACK(stack), build_stats_page(st), "stats", "调用统计");
    gtk_stack_add_titled(GTK_STACK(stack), build_permissions_page(st), "permissions", "系统权限");
    gtk_stack_add_titled(GTK_STACK(stack), build_mcp_page(st), "mcp", "MCP");

    GtkWidget *sidebar = gtk_stack_sidebar_new();
    gtk_stack_sidebar_set_stack(GTK_STACK_SIDEBAR(sidebar), GTK_STACK(stack));
    gtk_widget_set_size_request(sidebar, 180, -1);

    gtk_box_append(GTK_BOX(split), sidebar);
    gtk_box_append(GTK_BOX(split), gtk_separator_new(GTK_ORIENTATION_VERTICAL));
    gtk_box_append(GTK_BOX(split), stack);
    adw_toolbar_view_set_content(ADW_TOOLBAR_VIEW(toolbar), split);
    adw_application_window_set_content(ADW_APPLICATION_WINDOW(win), toolbar);

    st->main_window = GTK_WINDOW(win);
    st->nav_stack = GTK_STACK(stack);
    build_tray_popup(st);
    st->on_refresh = ui_refresh;
    ui_refresh(st);
}

void exe_ui_open_panel(ExeAppState *st, const char *page) {
    if (st->tray_popup) gtk_widget_set_visible(GTK_WIDGET(st->tray_popup), FALSE);
    if (st->nav_stack && page) {
        gtk_stack_set_visible_child_name(st->nav_stack, page);
    }
    if (st->main_window) {
        gtk_window_present(st->main_window);
    }
}

void exe_ui_toggle_popup(ExeAppState *st) {
    if (!st->tray_popup) return;
    if (gtk_widget_get_visible(GTK_WIDGET(st->tray_popup))) {
        gtk_widget_set_visible(GTK_WIDGET(st->tray_popup), FALSE);
        return;
    }
    exe_reload_config(st);
    exe_refresh_stats(st);
    exe_refresh_permissions(st);
    gtk_window_present(st->tray_popup);
}

void exe_ui_quit(ExeAppState *st) {
    exe_stop_device(st);
    g_application_release(G_APPLICATION(st->app));
    g_application_quit(G_APPLICATION(st->app));
}
