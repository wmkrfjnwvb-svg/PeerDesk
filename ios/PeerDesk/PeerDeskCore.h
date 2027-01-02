#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Blocking HTTPS for official (false) or self-hosted (true) accounts.
// Use a worker queue, one caller-owned buffer per request, and empty
// strings for absent bearer and JSON body. Returns 0 on
// failure, otherwise a big-endian uint16 status followed by JSON bytes.
// No pointer is retained and the output must not be passed to pd_free_string.
enum { PD_ACCOUNT_CAPACITY = 2 + 5 * 1024 * 1024 };
size_t pd_account_request(bool custom, const char *method, const char *url, const char *bearer,
                          const char *body, uint8_t *out, size_t capacity);

// Handles are owned by the main thread. Packets are borrowed only for the decoder callback.
typedef struct PDHandle PDHandle;
typedef struct {
    const uint8_t *video;
    size_t video_len;
    const uint8_t *sps;
    size_t sps_len;
    const uint8_t *pps;
    size_t pps_len;
    uint16_t width;
    uint16_t height;
    bool key;
} PDPacket;
typedef struct { uint32_t id; float x; float y; } PDFinger;
typedef bool (*PDPresent)(uintptr_t, const PDPacket *);
typedef void (*PDRelease)(uintptr_t);

// Header of the diagnostics log. Call before pd_start. Use a model identifier such as "iPhone15,2",
// never the device name. network is "wifi", "cellular", "other" or "none".
void pd_describe(const char *app, const char *system, const char *model, const char *network);
// Diagnostics upload after each remote session. Off on iOS until the user turns it on: the app must
// explain what is sent next to the switch. directory matches pd_start.
// The setter returns the state actually stored.
bool pd_log_upload_enabled(const char *directory);
bool pd_set_log_upload(const char *directory, bool enabled);

// Transfers one renderer reference to Rust even if validation fails.
PDHandle *pd_start(const char *directory, const char *server, const char *code, const char *password, const char *relay, const char *pin,
                   uintptr_t renderer, PDPresent present, PDRelease release);
char *pd_poll(const PDHandle *);
// Answers a credential_needed event with a new same-account ticket, or "" if none could be obtained.
void pd_credential(const PDHandle *, const char *ticket);
// Accepted requests finish through a connected or switch_failed poll event.
bool pd_switch_route(PDHandle *, bool relay);
bool pd_view_only(PDHandle *, bool enabled);
void pd_view(PDHandle *, float left, float top, float width, float height, uint16_t pixels_w, uint16_t pixels_h);
char *pd_touch(PDHandle *, int32_t phase, const PDFinger *, size_t count, uint64_t time_ms);
bool pd_text(const PDHandle *, const char *text);
bool pd_key(const PDHandle *, uint16_t code, bool down);
void pd_free_string(char *text);
void pd_stop(PDHandle *);

// Independent authenticated tools. All calls are issued on the main thread.
// pd_tool_poll returns owned UTF-8 JSON or NULL, released via pd_free_string.
typedef struct PDTool PDTool;
PDTool *pd_tool_start(const char *directory, const char *server, const char *code, const char *password, const char *relay, const char *pin,
                      bool terminal);
bool pd_tool_send(PDTool *, const char *op, const char *a, const char *b, const char *c);
char *pd_tool_poll(PDTool *);
void pd_tool_credential(const PDTool *, const char *ticket);
void pd_tool_stop(PDTool *);
