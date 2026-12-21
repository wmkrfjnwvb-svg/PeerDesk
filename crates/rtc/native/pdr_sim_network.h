#ifndef PEERDESK_PDR_SIM_NETWORK_H_
#define PEERDESK_PDR_SIM_NETWORK_H_

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// A is the host (0), B the controller (1), R the PeerDesk relay. These
// endpoint indices are independent of the side encoded in a relay ticket.
enum {
  PDR_A_TO_B = 0,
  PDR_B_TO_A = 1,
  PDR_A_TO_R = 2,
  PDR_R_TO_A = 3,
  PDR_B_TO_R = 4,
  PDR_R_TO_B = 5
};

typedef struct {
  uint64_t id;  // Unique within one route.
  int64_t receive_us;  // -1 retires a packet lost after admission.
} PdrSimDelivery;

typedef struct {
  uint32_t peer;
  uint16_t port;  // Host byte order.
  uint16_t len;
  uint8_t data[2048];
} PdrSimDatagram;

// One simulated clock, relative microseconds throughout. All calls are
// synchronous on the simulation thread. Never re-enter the simulator or keep
// a pointer to borrowed data. ctx is owned by Rust until simulation shutdown.
typedef struct {
  void* ctx;
  // 1 accepted, 0 immediate loss, -1 error. wire_bytes includes IP, UDP and
  // any relay wrapper. The payload itself remains owned by WebRTC.
  int32_t (*enqueue)(void*, uint32_t route, uint64_t id, int64_t send_us,
                     uint32_t wire_bytes, uint32_t ecn);
  // Next event, including intermediate hops. -1 idle, -2 error.
  int64_t (*next)(void*, uint32_t route);
  // 1 retires exactly one accepted id, 0 no more due, -1 error.
  int32_t (*poll)(void*, uint32_t route, int64_t now_us, PdrSimDelivery* out);
  // UDP payload, including the 17-byte header. Return 0..2 replies, -1 on
  // error. Only the relay has access to these bytes. Null on direct paths.
  int32_t (*relay)(void*, int64_t now_us, uint32_t peer, uint16_t port,
                   const uint8_t* data, size_t len, PdrSimDatagram* out_two);
  // 4: 198.18.0.{1,2,254}, 16: 2001:db8::{1,2,fe}. R listens on port 3478.
  uint32_t ip_len;
} PdrSimNetworkCallbacks;

#ifdef __cplusplus
}
#endif
#endif  // PEERDESK_PDR_SIM_NETWORK_H_
