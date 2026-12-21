#ifndef PEERDESK_RTC_NATIVE_ABI_H_
#define PEERDESK_RTC_NATIVE_ABI_H_
#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define PDR_API __declspec(dllexport)
#else
#define PDR_API __attribute__((visibility("default")))
#endif
#ifdef __cplusplus
extern "C" {
#endif

typedef struct PdrPeer PdrPeer;
typedef struct {
  uint8_t ip[16];
  uint8_t ip_len;
  uint16_t port;
  uint8_t session[16];
  uint8_t side;
  uint8_t ticket[65];
} PdrRelay;
typedef struct {
  uint32_t abi;
  uint32_t sender;
  uint32_t fps;
  uint32_t start_bps;
  uint32_t max_bps;
  const char* stun_uri;
  const PdrRelay* relay;
} PdrConfig;
typedef struct {
  void* owner;
  const uint8_t* data;
  size_t len;
  int64_t capture_us;
  uint32_t rtp_timestamp;
  uint16_t width;
  uint16_t height;
  int32_t key;
  int32_t qp;
} PdrEncoded;
typedef struct {
  void* owner;
  uint32_t rtp_timestamp;
  uint16_t width;
  uint16_t height;
  // Set only when the device identifies the input behind this picture.
  // Without attribution rtp_timestamp is a presentation slot only.
  int32_t attributed;
} PdrDecoded;
enum {
  PDR_ABI = 5, PDR_OFFER = 1, PDR_ANSWER = 2, PDR_ICE = 3,
  PDR_STATE = 4, PDR_STATS = 5, PDR_ERROR = 6, PDR_REFRESH = 7,
  // Synchronous OnEncodedImage success. Four big-endian bytes carry the
  // encoder's RTP timestamp before the outgoing stream's random offset.
  // This does not imply packet transmission, delivery, decoding or display.
  PDR_ACCEPTED = 8
};
// All pointers are borrowed only during the call, except ctx and owners.
// Codec callbacks return 1 (output), 0 (no output), -1 (failure).
typedef struct {
  void* ctx;
  void (*event)(void*, uint32_t type, const uint8_t* data, size_t len);
  int32_t (*encode)(void*, const void* sample, uint32_t rtp_timestamp,
                    int64_t capture_us, int32_t force_key, uint32_t bps,
                    double fps, uint32_t bandwidth, PdrEncoded* out);
  int32_t (*decode)(void*, const uint8_t* data, size_t len,
                    uint16_t width, uint16_t height, uint32_t rtp_timestamp,
                    int32_t key, int64_t render_ms, PdrDecoded* out);
  void (*present)(void*, const void* picture);
  void (*free_sample)(void*);
  void (*free_encoded)(void*);
  void (*free_picture)(void*);
} PdrCallbacks;
// Static ASCII build identity, checked before opening the first peer.
PDR_API const char* pdr_build_id(void);
// Creation copies the config and callbacks, and initiates the offer on sender.
// Null on failure. close joins all callbacks before returning ctx to Rust.
PDR_API PdrPeer* pdr_create(const PdrConfig*, const PdrCallbacks*);
PDR_API int32_t pdr_signal(PdrPeer*, uint32_t type, const uint8_t*, size_t);
// Capture time for WebRTC comes from its own Environment. Takes sample ownership
// on entry, including rejection. Return 1 for acceptance, 0 for rejection.
// text_demand is a one-tick hint, never a target bitrate or a command.
PDR_API int32_t pdr_push(PdrPeer*, void* sample, uint16_t width, uint16_t height,
                         uint32_t text_demand);
PDR_API void pdr_stats(PdrPeer*);
PDR_API void pdr_close(PdrPeer*);
#ifdef __cplusplus
}
#endif
#endif
