#define _POSIX_C_SOURCE 200809L
#include "exe_app.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static const char *B58_ALPHABET =
    "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

static void free_tool_stat(gpointer p) {
    ExeToolStat *s = p;
    g_free(s->tool);
    g_free(s);
}

static void free_caller_stat(gpointer p) {
    ExeCallerStat *s = p;
    g_free(s->caller);
    g_free(s);
}

static void free_call_record(gpointer p) {
    ExeCallRecord *r = p;
    g_free(r->call_id);
    g_free(r->caller);
    g_free(r->tool);
    g_free(r->outcome);
    g_free(r->code);
    g_free(r->detail);
    g_free(r);
}

static void free_auth_record(gpointer p) {
    ExeAuthRecord *r = p;
    g_free(r->action);
    g_free(r->address);
    g_free(r->source);
    g_free(r);
}

static void free_permission_item(gpointer p) {
    ExePermissionItem *item = p;
    g_free(item->id);
    g_free(item->title);
    g_free(item->detail);
    g_free(item->status_text);
    g_free(item->action_label);
    g_free(item);
}

ExeAppState *exe_state_new(AdwApplication *app) {
    ExeAppState *st = g_new0(ExeAppState, 1);
    st->app = app;
    st->log_lines = g_ptr_array_new_with_free_func(g_free);
    st->endpoints = g_ptr_array_new_with_free_func(g_free);
    st->trust = g_ptr_array_new_with_free_func(g_free);
    st->mcp_devices = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_free);
    st->stats.by_tool = g_ptr_array_new_with_free_func(free_tool_stat);
    st->stats.by_caller = g_ptr_array_new_with_free_func(free_caller_stat);
    st->stats.recent_calls = g_ptr_array_new_with_free_func(free_call_record);
    st->stats.auth_events = g_ptr_array_new_with_free_func(free_auth_record);
    st->permissions = g_ptr_array_new_with_free_func(free_permission_item);
    st->caller_prefix = g_strdup("exe");
    return st;
}

void exe_state_free(ExeAppState *st) {
    if (!st) return;
    exe_stop_device(st);
    exe_tray_cleanup(st);
    g_clear_object(&st->child_cancel);
    g_free(st->last_exit);
    g_free(st->last_message);
    g_ptr_array_unref(st->log_lines);
    g_free(st->device_address);
    g_ptr_array_unref(st->endpoints);
    g_ptr_array_unref(st->trust);
    g_free(st->caller_address);
    g_free(st->caller_prefix);
    g_hash_table_unref(st->mcp_devices);
    g_ptr_array_unref(st->stats.by_tool);
    g_ptr_array_unref(st->stats.by_caller);
    g_ptr_array_unref(st->stats.recent_calls);
    g_ptr_array_unref(st->stats.auth_events);
    g_ptr_array_unref(st->permissions);
    g_free(st->agent_browser_path);
    g_free(st->agent_desktop_path);
    g_free(st);
}

void exe_notify_refresh(ExeAppState *st) {
    exe_tray_update(st);
    if (st->on_refresh) st->on_refresh(st);
}

char *exe_config_dir(void) {
    const char *env = g_getenv("EXE_CONFIG_DIR");
    if (env && *env) return g_strdup(env);
    return g_build_filename(g_get_home_dir(), ".config", "exe", NULL);
}

char *exe_find_binary(void) {
    const char *env = g_getenv("EXE_BINARY");
    if (env && *env && access(env, X_OK) == 0) return g_strdup(env);

    char self_path[4096];
    ssize_t n = readlink("/proc/self/exe", self_path, sizeof(self_path) - 1);
    if (n > 0) {
        self_path[n] = '\0';
        char *dir = g_path_get_dirname(self_path);
        char *bundled = g_build_filename(dir, "exe", NULL);
        g_free(dir);
        if (access(bundled, X_OK) == 0) return bundled;
        g_free(bundled);
    }

    char *local_bin = g_build_filename(g_get_home_dir(), ".local", "bin", "exe", NULL);
    if (access(local_bin, X_OK) == 0) return local_bin;
    g_free(local_bin);

    if (access("/usr/local/bin/exe", X_OK) == 0) return g_strdup("/usr/local/bin/exe");
    return g_find_program_in_path("exe");
}

char *exe_find_companion(const char *name) {
    char *found = g_find_program_in_path(name);
    if (found) return found;
    char *local_bin = g_build_filename(g_get_home_dir(), ".local", "bin", name, NULL);
    if (access(local_bin, X_OK) == 0) return local_bin;
    g_free(local_bin);
    char *cargo_bin = g_build_filename(g_get_home_dir(), ".cargo", "bin", name, NULL);
    if (access(cargo_bin, X_OK) == 0) return cargo_bin;
    g_free(cargo_bin);
    return NULL;
}

static char *b58_encode(const uint8_t *bytes, size_t len) {
    size_t zeros = 0;
    while (zeros < len && bytes[zeros] == 0) zeros++;
    size_t cap = len * 2 + 2;
    uint8_t *digits = g_malloc0(cap);
    size_t dlen = 1;
    for (size_t i = 0; i < len; i++) {
        int carry = bytes[i];
        for (size_t j = 0; j < dlen; j++) {
            carry += ((int)digits[j]) << 8;
            digits[j] = (uint8_t)(carry % 58);
            carry /= 58;
        }
        while (carry > 0 && dlen < cap) {
            digits[dlen++] = (uint8_t)(carry % 58);
            carry /= 58;
        }
    }
    GString *out = g_string_new(NULL);
    for (size_t i = 0; i < zeros; i++) g_string_append_c(out, '1');
    for (ssize_t i = (ssize_t)dlen - 1; i >= 0; i--) {
        if (out->len > 0 && digits[i] == 0 && dlen == 1) continue;
        g_string_append_c(out, B58_ALPHABET[digits[i]]);
    }
    g_free(digits);
    return g_string_free(out, FALSE);
}

static uint8_t *b58_decode(const char *text, size_t *out_len) {
    if (!text || !*text) return NULL;
    size_t tlen = strlen(text);
    size_t cap = tlen + 2;
    uint8_t *buf = g_malloc0(cap);
    size_t blen = 1;
    for (size_t i = 0; i < tlen; i++) {
        const char *pos = strchr(B58_ALPHABET, text[i]);
        if (!pos) {
            g_free(buf);
            return NULL;
        }
        int carry = (int)(pos - B58_ALPHABET);
        for (size_t j = 0; j < blen; j++) {
            carry += buf[j] * 58;
            buf[j] = (uint8_t)(carry & 0xff);
            carry >>= 8;
        }
        while (carry > 0 && blen < cap) {
            buf[blen++] = (uint8_t)(carry & 0xff);
            carry >>= 8;
        }
    }
    size_t zeros = 0;
    while (zeros < tlen && text[zeros] == '1') zeros++;
    size_t total = zeros + blen;
    uint8_t *res = g_malloc0(total);
    for (size_t i = 0; i < blen; i++) {
        res[zeros + i] = buf[blen - 1 - i];
    }
    g_free(buf);
    *out_len = total;
    return res;
}

bool exe_base58_is_address(const char *text) {
    size_t len = 0;
    uint8_t *raw = b58_decode(text, &len);
    if (!raw || len != 32) {
        g_free(raw);
        return false;
    }
    char *re = b58_encode(raw, 32);
    bool ok = g_strcmp0(re, text) == 0;
    g_free(re);
    g_free(raw);
    return ok;
}

char *exe_base58_address_from_secret(const char *secret) {
    size_t len = 0;
    uint8_t *raw = b58_decode(secret, &len);
    if (!raw || len != 64) {
        g_free(raw);
        return NULL;
    }
    char *addr = b58_encode(raw + 32, 32);
    g_free(raw);
    return addr;
}

char *exe_short_address(const char *addr) {
    if (!addr) return g_strdup("-");
    size_t len = strlen(addr);
    if (len <= 12) return g_strdup(addr);
    return g_strdup_printf("%.6s…%s", addr, addr + len - 4);
}

char *exe_format_ts(uint64_t ts) {
    if (ts == 0) return g_strdup("-");
    time_t t = (time_t)ts;
    struct tm tm_buf;
    localtime_r(&t, &tm_buf);
    char buf[32];
    strftime(buf, sizeof(buf), "%m-%d %H:%M:%S", &tm_buf);
    return g_strdup(buf);
}

static char *toml_value(const char *text, const char *key) {
    char *pat = g_strdup_printf("%s\\s*=\\s*\"([^\"]+)\"", key);
    GRegex *re = g_regex_new(pat, 0, 0, NULL);
    g_free(pat);
    if (!re) return NULL;
    GMatchInfo *mi = NULL;
    char *val = NULL;
    if (g_regex_match(re, text, 0, &mi)) {
        val = g_match_info_fetch(mi, 1);
    }
    g_clear_pointer(&mi, g_match_info_free);
    g_regex_unref(re);
    return val;
}

static void toml_array(const char *text, const char *key, GPtrArray *out) {
    g_ptr_array_set_size(out, 0);
    char *pat = g_strdup_printf("%s\\s*=\\s*\\[([^\\]]*)\\]", key);
    GRegex *re = g_regex_new(pat, G_REGEX_DOTALL, 0, NULL);
    g_free(pat);
    if (!re) return;
    GMatchInfo *mi = NULL;
    if (g_regex_match(re, text, 0, &mi)) {
        char *body = g_match_info_fetch(mi, 1);
        GRegex *q = g_regex_new("\"([^\"]+)\"", 0, 0, NULL);
        GMatchInfo *qm = NULL;
        g_regex_match(q, body, 0, &qm);
        while (g_match_info_matches(qm)) {
            g_ptr_array_add(out, g_match_info_fetch(qm, 1));
            g_match_info_next(qm, NULL);
        }
        g_clear_pointer(&qm, g_match_info_free);
        g_regex_unref(q);
        g_free(body);
    }
    g_clear_pointer(&mi, g_match_info_free);
    g_regex_unref(re);
}

void exe_reload_config(ExeAppState *st) {
    char *dir = exe_config_dir();
    char *dev_path = g_build_filename(dir, "config.toml", NULL);
    char *mcp_path = g_build_filename(dir, "mcp.toml", NULL);
    g_free(dir);

    g_clear_pointer(&st->device_address, g_free);
    g_ptr_array_set_size(st->endpoints, 0);
    g_ptr_array_set_size(st->trust, 0);

    char *text = NULL;
    if (g_file_get_contents(dev_path, &text, NULL, NULL)) {
        char *secret = toml_value(text, "secret");
        if (secret) {
            st->device_address = exe_base58_address_from_secret(secret);
            g_free(secret);
        }
        toml_array(text, "endpoints", st->endpoints);
        toml_array(text, "trust", st->trust);
        g_free(text);
    }

    g_clear_pointer(&st->caller_address, g_free);
    g_hash_table_remove_all(st->mcp_devices);
    text = NULL;
    if (g_file_get_contents(mcp_path, &text, NULL, NULL)) {
        char *secret = toml_value(text, "secret");
        if (secret) {
            st->caller_address = exe_base58_address_from_secret(secret);
            g_free(secret);
        }
        char *prefix = toml_value(text, "tool_prefix");
        if (prefix) {
            g_free(st->caller_prefix);
            st->caller_prefix = prefix;
        }
        const char *sec = strstr(text, "[devices]");
        if (sec) {
            char **lines = g_strsplit(sec + 9, "\n", -1);
            GRegex *kv = g_regex_new("^\\s*([A-Za-z0-9_.-]+)\\s*=\\s*\"([^\"]+)\"", 0, 0, NULL);
            for (int i = 0; lines[i]; i++) {
                if (lines[i][0] == '[') break;
                GMatchInfo *mi = NULL;
                if (g_regex_match(kv, lines[i], 0, &mi)) {
                    char *k = g_match_info_fetch(mi, 1);
                    char *v = g_match_info_fetch(mi, 2);
                    if (exe_base58_is_address(v)) {
                        g_hash_table_insert(st->mcp_devices, k, v);
                    } else {
                        g_free(k);
                        g_free(v);
                    }
                }
                g_clear_pointer(&mi, g_match_info_free);
            }
            g_regex_unref(kv);
            g_strfreev(lines);
        }
        g_free(text);
    }

    g_free(dev_path);
    g_free(mcp_path);
    exe_notify_refresh(st);
}

static uint64_t json_u64(JsonObject *obj, const char *member) {
    if (!json_object_has_member(obj, member)) return 0;
    JsonNode *node = json_object_get_member(obj, member);
    if (!JSON_NODE_HOLDS_VALUE(node)) return 0;
    gint64 v = json_node_get_int(node);
    return v > 0 ? (uint64_t)v : 0;
}

static char *json_str_dup(JsonObject *obj, const char *member) {
    if (!json_object_has_member(obj, member)) return NULL;
    JsonNode *node = json_object_get_member(obj, member);
    if (!JSON_NODE_HOLDS_VALUE(node) || json_node_is_null(node)) return NULL;
    const char *s = json_node_get_string(node);
    return s ? g_strdup(s) : NULL;
}

void exe_refresh_stats(ExeAppState *st) {
    char *bin = exe_find_binary();
    if (!bin) return;
    char *argv[] = { bin, "stats", "--json", NULL };
    char *out = NULL;
    int status = 0;
    bool ok = g_spawn_sync(NULL, argv, NULL, G_SPAWN_STDERR_TO_DEV_NULL, NULL, NULL, &out, NULL, &status, NULL);
    g_free(bin);
    if (!ok || status != 0 || !out) {
        g_free(out);
        return;
    }

    JsonParser *parser = json_parser_new();
    if (json_parser_load_from_data(parser, out, -1, NULL)) {
        JsonObject *root = json_node_get_object(json_parser_get_root(parser));
        if (root && json_object_has_member(root, "totals")) {
            JsonObject *t = json_object_get_object_member(root, "totals");
            st->stats.all = json_u64(t, "all");
            st->stats.ok = json_u64(t, "ok");
            st->stats.failed = json_u64(t, "failed");
            st->stats.cancelled = json_u64(t, "cancelled");
            st->stats.rejected = json_u64(t, "rejected");
            st->stats.last_24h = json_u64(t, "last_24h");
            st->stats.last_7d = json_u64(t, "last_7d");
            st->stats.avg_duration_ms = json_u64(t, "avg_duration_ms");
        }

        g_ptr_array_set_size(st->stats.by_tool, 0);
        if (root && json_object_has_member(root, "by_tool")) {
            JsonArray *arr = json_object_get_array_member(root, "by_tool");
            for (guint i = 0; i < json_array_get_length(arr); i++) {
                JsonObject *o = json_array_get_object_element(arr, i);
                ExeToolStat *s = g_new0(ExeToolStat, 1);
                s->tool = json_str_dup(o, "tool");
                s->total = json_u64(o, "total");
                s->ok = json_u64(o, "ok");
                s->failed = json_u64(o, "failed");
                s->cancelled = json_u64(o, "cancelled");
                s->avg_duration_ms = json_u64(o, "avg_duration_ms");
                g_ptr_array_add(st->stats.by_tool, s);
            }
        }

        g_ptr_array_set_size(st->stats.by_caller, 0);
        if (root && json_object_has_member(root, "by_caller")) {
            JsonArray *arr = json_object_get_array_member(root, "by_caller");
            for (guint i = 0; i < json_array_get_length(arr); i++) {
                JsonObject *o = json_array_get_object_element(arr, i);
                ExeCallerStat *s = g_new0(ExeCallerStat, 1);
                s->caller = json_str_dup(o, "caller");
                s->total = json_u64(o, "total");
                s->ok = json_u64(o, "ok");
                s->failed = json_u64(o, "failed");
                s->cancelled = json_u64(o, "cancelled");
                s->rejected = json_u64(o, "rejected");
                s->last_seen = json_u64(o, "last_seen");
                g_ptr_array_add(st->stats.by_caller, s);
            }
        }

        g_ptr_array_set_size(st->stats.recent_calls, 0);
        if (root && json_object_has_member(root, "recent_calls")) {
            JsonArray *arr = json_object_get_array_member(root, "recent_calls");
            for (guint i = 0; i < json_array_get_length(arr); i++) {
                JsonObject *o = json_array_get_object_element(arr, i);
                ExeCallRecord *r = g_new0(ExeCallRecord, 1);
                r->ts = json_u64(o, "ts");
                r->call_id = json_str_dup(o, "call_id");
                r->caller = json_str_dup(o, "caller");
                r->tool = json_str_dup(o, "tool");
                r->outcome = json_str_dup(o, "outcome");
                r->duration_ms = json_u64(o, "duration_ms");
                r->code = json_str_dup(o, "code");
                r->detail = json_str_dup(o, "detail");
                g_ptr_array_add(st->stats.recent_calls, r);
            }
        }

        g_ptr_array_set_size(st->stats.auth_events, 0);
        if (root && json_object_has_member(root, "auth_events")) {
            JsonArray *arr = json_object_get_array_member(root, "auth_events");
            for (guint i = 0; i < json_array_get_length(arr); i++) {
                JsonObject *o = json_array_get_object_element(arr, i);
                ExeAuthRecord *r = g_new0(ExeAuthRecord, 1);
                r->ts = json_u64(o, "ts");
                r->action = json_str_dup(o, "action");
                r->address = json_str_dup(o, "address");
                r->source = json_str_dup(o, "source");
                g_ptr_array_add(st->stats.auth_events, r);
            }
        }
    }
    g_object_unref(parser);
    g_free(out);
    exe_notify_refresh(st);
}

static void append_log(ExeAppState *st, const char *line) {
    char *ts = exe_format_ts((uint64_t)time(NULL));
    g_ptr_array_add(st->log_lines, g_strdup_printf("%s %s", ts, line));
    g_free(ts);
    while (st->log_lines->len > 400) {
        g_ptr_array_remove_index(st->log_lines, 0);
    }
    if (strstr(line, "already owns this address")) {
        st->needs_handover = true;
    }
    if (strstr(line, "result delivered") || strstr(line, "rejected a call") || strstr(line, "trust reloaded")) {
        exe_reload_config(st);
        exe_refresh_stats(st);
    } else {
        exe_notify_refresh(st);
    }
}

static void read_line_cb(GObject *src, GAsyncResult *res, gpointer user_data) {
    ExeAppState *st = user_data;
    GDataInputStream *stream = G_DATA_INPUT_STREAM(src);
    gsize len = 0;
    char *line = g_data_input_stream_read_line_finish_utf8(stream, res, &len, NULL);
    if (!line) {
        g_object_unref(stream);
        return;
    }
    append_log(st, line);
    g_free(line);
    g_data_input_stream_read_line_async(stream, G_PRIORITY_DEFAULT, st->child_cancel, read_line_cb, st);
}

static gboolean restart_timeout_cb(gpointer user_data) {
    ExeAppState *st = user_data;
    if (!st->stopping && !st->running && !st->needs_handover) {
        exe_start_device(st);
    }
    return G_SOURCE_REMOVE;
}

static void child_wait_cb(GObject *src, GAsyncResult *res, gpointer user_data) {
    ExeAppState *st = user_data;
    GSubprocess *proc = G_SUBPROCESS(src);
    g_subprocess_wait_finish(proc, res, NULL);
    int code = g_subprocess_get_if_exited(proc) ? g_subprocess_get_exit_status(proc) : -1;
    g_clear_object(&st->child);
    st->running = false;
    g_free(st->last_exit);
    st->last_exit = g_strdup_printf("退出码 %d", code);
    char *msg = g_strdup_printf("exited with %d", code);
    append_log(st, msg);
    g_free(msg);

    if (!st->stopping && !st->needs_handover) {
        st->restarts++;
        guint delay = (guint)(st->restarts * 2 > 20 ? 20 : st->restarts * 2);
        char *note = g_strdup_printf("unexpected exit; restarting in %us", delay);
        append_log(st, note);
        g_free(note);
        g_timeout_add_seconds(delay, restart_timeout_cb, st);
    }
}

void exe_start_device(ExeAppState *st) {
    if (st->child) return;
    char *bin = exe_find_binary();
    if (!bin) {
        append_log(st, "找不到 exe 二进制：请使用完整 Linux 桌面客户端包或安装 exe CLI");
        return;
    }
    st->stopping = false;
    g_clear_object(&st->child_cancel);
    st->child_cancel = g_cancellable_new();

    GSubprocessLauncher *launcher = g_subprocess_launcher_new(
        G_SUBPROCESS_FLAGS_STDOUT_PIPE | G_SUBPROCESS_FLAGS_STDERR_MERGE);
    g_subprocess_launcher_setenv(launcher, "EXE_HOSTED_BY_APP", "1", TRUE);
    if (!g_getenv("RUST_LOG")) {
        g_subprocess_launcher_setenv(launcher, "RUST_LOG", "info", FALSE);
    }

    GError *err = NULL;
    GSubprocess *proc = g_subprocess_launcher_spawn(launcher, &err, bin, "run", NULL);
    g_object_unref(launcher);
    if (!proc) {
        char *msg = g_strdup_printf("启动失败：%s", err ? err->message : "unknown");
        append_log(st, msg);
        g_free(msg);
        g_clear_error(&err);
        g_free(bin);
        return;
    }

    st->child = proc;
    st->running = true;
    char *started = g_strdup_printf("started %s run", bin);
    append_log(st, started);
    g_free(started);
    g_free(bin);

    GInputStream *raw = g_subprocess_get_stdout_pipe(proc);
    GDataInputStream *lines = g_data_input_stream_new(raw);
    g_data_input_stream_read_line_async(lines, G_PRIORITY_DEFAULT, st->child_cancel, read_line_cb, st);
    g_subprocess_wait_async(proc, NULL, child_wait_cb, st);
}

void exe_stop_device(ExeAppState *st) {
    st->stopping = true;
    if (st->child_cancel) g_cancellable_cancel(st->child_cancel);
    if (st->child) {
        g_subprocess_send_signal(st->child, 15);
    }
}

void exe_restart_device(ExeAppState *st) {
    if (!st->running) {
        exe_start_device(st);
        return;
    }
    exe_stop_device(st);
    g_timeout_add(700, restart_timeout_cb, st);
}

static void run_cli(ExeAppState *st, char **argv, const char *done_msg) {
    char *bin = exe_find_binary();
    if (!bin) {
        g_free(st->last_message);
        st->last_message = g_strdup("找不到 exe 二进制");
        exe_notify_refresh(st);
        return;
    }
    argv[0] = bin;
    char *out = NULL;
    char *err = NULL;
    int status = 0;
    bool ok = g_spawn_sync(NULL, argv, NULL, 0, NULL, NULL, &out, &err, &status, NULL);
    g_free(bin);
    g_free(st->last_message);
    if (ok && status == 0) {
        st->last_message = g_strdup(done_msg);
    } else {
        char *detail = g_strdup((err && *err) ? err : ((out && *out) ? out : "unknown error"));
        g_strstrip(detail);
        st->last_message = g_strdup_printf("失败：%s", detail);
        g_free(detail);
    }
    g_free(out);
    g_free(err);
    exe_reload_config(st);
    exe_refresh_stats(st);
}

void exe_handover_service(ExeAppState *st) {
    char *argv[] = { NULL, "uninstall", NULL };
    run_cli(st, argv, "已移除 systemd --user 服务（钥匙与 trust 保留）；由桌面端接手");
    st->needs_handover = false;
    st->restarts = 0;
    g_timeout_add(800, restart_timeout_cb, st);
}

void exe_allow_caller(ExeAppState *st, const char *address) {
    char *short_a = exe_short_address(address);
    char *done = g_strdup_printf("已允许 %s", short_a);
    char *argv[] = { NULL, "trust", "--source", "app", (char *)address, NULL };
    run_cli(st, argv, done);
    g_free(done);
    g_free(short_a);
}

void exe_revoke_caller(ExeAppState *st, const char *address) {
    char *short_a = exe_short_address(address);
    char *done = g_strdup_printf("已撤销 %s", short_a);
    char *argv[] = { NULL, "untrust", "--source", "app", (char *)address, NULL };
    run_cli(st, argv, done);
    g_free(done);
    g_free(short_a);
}

void exe_init_caller(ExeAppState *st) {
    char *argv[] = { NULL, "mcp", "init", NULL };
    run_cli(st, argv, "已初始化本机调用方钥匙");
}

void exe_save_mcp_devices(ExeAppState *st) {
    char *dir = exe_config_dir();
    char *path = g_build_filename(dir, "mcp.toml", NULL);
    g_free(dir);
    char *text = NULL;
    if (!g_file_get_contents(path, &text, NULL, NULL)) {
        g_free(path);
        return;
    }
    GString *body = g_string_new("[devices]\n");
    GHashTableIter iter;
    gpointer k, v;
    g_hash_table_iter_init(&iter, st->mcp_devices);
    while (g_hash_table_iter_next(&iter, &k, &v)) {
        g_string_append_printf(body, "%s = \"%s\"\n", (const char *)k, (const char *)v);
    }
    GRegex *re = g_regex_new("(?m)^\\[devices\\][^\\[]*", 0, 0, NULL);
    char *next = g_regex_match(re, text, 0, NULL)
        ? g_regex_replace_literal(re, text, -1, 0, body->str, 0, NULL)
        : g_strdup_printf("%s\n%s", text, body->str);
    g_regex_unref(re);
    g_string_free(body, TRUE);
    g_file_set_contents(path, next, -1, NULL);
    g_free(next);
    g_free(text);
    g_free(path);
    g_free(st->last_message);
    st->last_message = g_strdup("设备表已保存");
    exe_reload_config(st);
}

static char *autostart_path(void) {
    return g_build_filename(g_get_user_config_dir(), "autostart", "io.ntnl.exe.desktop", NULL);
}

bool exe_autostart_enabled(void) {
    char *path = autostart_path();
    bool exists = g_file_test(path, G_FILE_TEST_EXISTS);
    g_free(path);
    return exists;
}

void exe_set_autostart(ExeAppState *st, bool enabled) {
    char *path = autostart_path();
    if (enabled) {
        char *dir = g_path_get_dirname(path);
        g_mkdir_with_parents(dir, 0755);
        g_free(dir);
        char self_path[4096];
        ssize_t n = readlink("/proc/self/exe", self_path, sizeof(self_path) - 1);
        const char *exec_cmd = "exe-app";
        if (n > 0) {
            self_path[n] = '\0';
            exec_cmd = self_path;
        }
        char *content = g_strdup_printf(
            "[Desktop Entry]\n"
            "Type=Application\n"
            "Name=eXe\n"
            "Exec=%s --tray\n"
            "Icon=network-transmit-receive-symbolic\n"
            "X-GNOME-Autostart-enabled=true\n",
            exec_cmd);
        g_file_set_contents(path, content, -1, NULL);
        g_free(content);
        g_free(st->last_message);
        st->last_message = g_strdup("已开启登录时自动启动");
    } else {
        unlink(path);
        g_free(st->last_message);
        st->last_message = g_strdup("已关闭登录时自动启动");
    }
    g_free(path);
    exe_refresh_permissions(st);
}
