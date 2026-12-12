#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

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
    int64_t generation;
} PDPacket;
typedef struct { uint32_t id; float x; float y; } PDFinger;
typedef bool (*PDPresent)(uintptr_t, const PDPacket *);
typedef void (*PDRelease)(uintptr_t);

// Transfers one renderer reference to Rust even if validation fails.
PDHandle *pd_start(const char *directory, const char *server, const char *code, const char *password,
                   uintptr_t renderer, PDPresent present, PDRelease release);
char *pd_poll(const PDHandle *);
void pd_view(PDHandle *, float left, float top, float width, float height, uint16_t pixels_w, uint16_t pixels_h);
bool pd_display(PDHandle *, int32_t kind, int32_t value);
bool pd_select_monitor(PDHandle *, int64_t generation, int32_t index);
bool pd_view_only(PDHandle *, bool enabled);
char *pd_touch(PDHandle *, int32_t phase, const PDFinger *, size_t count, uint64_t time_ms);
bool pd_text(const PDHandle *, const char *text);
bool pd_key(const PDHandle *, uint16_t code, bool down);
void pd_free_string(char *text);
void pd_stop(PDHandle *);
