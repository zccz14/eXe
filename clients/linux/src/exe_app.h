#ifndef EXE_APP_H
#define EXE_APP_H

#include <adwaita.h>
#include <gio/gio.h>
#include <gtk/gtk.h>
#include <json-glib/json-glib.h>
#include <stdbool.h>
#include <stdint.h>

typedef struct {
    char *tool;
    uint64_t total;
    uint64_t ok;
    uint64_t failed;
    uint64_t cancelled;
    uint64_t avg_duration_ms;
} ExeToolStat;

typedef struct {
    char *caller;
    uint64_t total;
    uint64_t ok;
    uint64_t failed;
    uint64_t cancelled;
    uint64_t rejected;
    uint64_t last_seen;
} ExeCallerStat;

typedef struct {
    uint64_t ts;
    char *call_id;
    char *caller;
    char *tool;
    char *outcome;
    uint64_t duration_ms;
    char *code;
    char *detail;
} ExeCallRecord;

typedef struct {
    uint64_t ts;
    char *action;
    char *address;
    char *source;
} ExeAuthRecord;

typedef struct {
    uint64_t all;
    uint64_t ok;
    uint64_t failed;
    uint64_t cancelled;
    uint64_t rejected;
    uint64_t last_24h;
    uint64_t last_7d;
    uint64_t avg_duration_ms;
    GPtrArray *by_tool;      /* ExeToolStat* */
    GPtrArray *by_caller;    /* ExeCallerStat* */
    GPtrArray *recent_calls; /* ExeCallRecord* */
    GPtrArray *auth_events;  /* ExeAuthRecord* */
} ExeStatsReport;

typedef struct {
    char *id;
    char *title;
    char *detail;
    bool granted;
    char *status_text;
    char *action_label;
} ExePermissionItem;

typedef struct ExeAppState {
    AdwApplication *app;
    GtkWindow *main_window;
    GtkWindow *tray_popup;
    GtkStack *nav_stack;

    /* Device process supervisor */
    GSubprocess *child;
    GCancellable *child_cancel;
    bool running;
    bool stopping;
    bool needs_handover;
    int restarts;
    char *last_exit;
    char *last_message;
    GPtrArray *log_lines; /* char* */

    /* Parsed configuration */
    char *device_address;
    GPtrArray *endpoints;   /* char* */
    GPtrArray *trust;       /* char* */
    char *caller_address;
    char *caller_prefix;
    GHashTable *mcp_devices; /* label -> address */

    /* Local audit & stats */
    ExeStatsReport stats;

    /* System permissions */
    GPtrArray *permissions; /* ExePermissionItem* */
    char *agent_browser_path;
    char *agent_desktop_path;

    /* D-Bus StatusNotifierItem tray */
    GDBusConnection *session_bus;
    guint tray_reg_id;
    guint tray_watcher_id;

    /* UI refresh callback */
    void (*on_refresh)(struct ExeAppState *st);
} ExeAppState;

/* core.c */
ExeAppState *exe_state_new(AdwApplication *app);
void exe_state_free(ExeAppState *st);
char *exe_config_dir(void);
char *exe_find_binary(void);
char *exe_find_companion(const char *name);
bool exe_base58_is_address(const char *text);
char *exe_base58_address_from_secret(const char *secret);
char *exe_short_address(const char *addr);
char *exe_format_ts(uint64_t ts);

void exe_reload_config(ExeAppState *st);
void exe_refresh_stats(ExeAppState *st);
void exe_start_device(ExeAppState *st);
void exe_stop_device(ExeAppState *st);
void exe_restart_device(ExeAppState *st);
void exe_handover_service(ExeAppState *st);
void exe_allow_caller(ExeAppState *st, const char *address);
void exe_revoke_caller(ExeAppState *st, const char *address);
void exe_init_caller(ExeAppState *st);
void exe_save_mcp_devices(ExeAppState *st);
bool exe_autostart_enabled(void);
void exe_set_autostart(ExeAppState *st, bool enabled);
void exe_notify_refresh(ExeAppState *st);

/* permissions.c */
void exe_refresh_permissions(ExeAppState *st);
int exe_missing_permissions(const ExeAppState *st);
void exe_trigger_permission(ExeAppState *st, const char *id);

/* tray.c */
void exe_tray_init(ExeAppState *st);
void exe_tray_update(ExeAppState *st);
void exe_tray_cleanup(ExeAppState *st);

/* ui.c */
void exe_ui_build(ExeAppState *st);
void exe_ui_open_panel(ExeAppState *st, const char *page);
void exe_ui_toggle_popup(ExeAppState *st);
void exe_ui_quit(ExeAppState *st);

#endif
