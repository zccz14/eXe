// C surface of the Rust mobile core (`clients/crates/exe-mobile/src/lib.rs`).
#ifndef EXE_MOBILE_H
#define EXE_MOBILE_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Host callbacks the Rust core invokes for UIKit actions.
/// `open_url` returns 1 on success and 0 on failure.
typedef struct {
    void *context;
    int32_t (*open_url)(void *context, const char *url);
} ExePlatform;

void exe_mobile_register_platform(const ExePlatform *bridge);

char *exe_mobile_version(void);

bool exe_mobile_start(const char *config_dir,
                      const char *work_dir,
                      const char *device_info_json);

void exe_mobile_stop(void);

char *exe_mobile_status(const char *config_dir);

char *exe_mobile_trust_add(const char *config_dir, const char *address);

char *exe_mobile_trust_remove(const char *config_dir, const char *address);

char *exe_mobile_stats(const char *config_dir, uint32_t recent_limit);

char *exe_mobile_reset(const char *config_dir);

void exe_mobile_string_free(char *value);

#ifdef __cplusplus
}
#endif

#endif
