#include "exe_app.h"

#include <string.h>

static bool START_IN_TRAY = false;
static ExeAppState *GLOBAL_STATE = NULL;

static gboolean poll_stats_cb(gpointer user_data) {
    ExeAppState *st = user_data;
    exe_refresh_stats(st);
    return G_SOURCE_CONTINUE;
}

static void on_activate(GApplication *app, gpointer user_data) {
    if (!GLOBAL_STATE) {
        GLOBAL_STATE = exe_state_new(ADW_APPLICATION(app));
        g_application_hold(app);
        exe_ui_build(GLOBAL_STATE);
        exe_tray_init(GLOBAL_STATE);
        exe_reload_config(GLOBAL_STATE);
        if (!GLOBAL_STATE->device_address) {
            char *bin = exe_find_binary();
            if (bin) {
                char *argv[] = { bin, "init", NULL };
                g_spawn_sync(NULL, argv, NULL, G_SPAWN_STDOUT_TO_DEV_NULL | G_SPAWN_STDERR_TO_DEV_NULL,
                             NULL, NULL, NULL, NULL, NULL, NULL);
                g_free(bin);
                exe_reload_config(GLOBAL_STATE);
            }
        }
        exe_refresh_permissions(GLOBAL_STATE);
        exe_refresh_stats(GLOBAL_STATE);
        exe_start_device(GLOBAL_STATE);
        g_timeout_add_seconds(10, poll_stats_cb, GLOBAL_STATE);

        if (!START_IN_TRAY) {
            exe_ui_open_panel(GLOBAL_STATE, "device");
        }
        return;
    }
    exe_ui_open_panel(GLOBAL_STATE, "device");
}

static void on_shutdown(GApplication *app, gpointer user_data) {
    if (GLOBAL_STATE) {
        exe_state_free(GLOBAL_STATE);
        GLOBAL_STATE = NULL;
    }
}

int main(int argc, char **argv) {
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--tray") == 0) {
            START_IN_TRAY = true;
        }
    }
    AdwApplication *app = adw_application_new("io.ntnl.exe", G_APPLICATION_DEFAULT_FLAGS);
    g_signal_connect(app, "activate", G_CALLBACK(on_activate), NULL);
    g_signal_connect(app, "shutdown", G_CALLBACK(on_shutdown), NULL);
    int status = g_application_run(G_APPLICATION(app), 1, argv);
    g_object_unref(app);
    return status;
}
