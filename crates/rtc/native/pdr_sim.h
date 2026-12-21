#ifndef PEERDESK_PDR_SIM_H_
#define PEERDESK_PDR_SIM_H_

#include "peerdesk/pdr_sim_network.h"
#include "peerdesk/peerdesk_rtc.h"

#ifdef __cplusplus
extern "C" {
#endif

enum { PDR_SIM_ABI = 1, PDR_SIM_HOST = 0, PDR_SIM_VIEWER = 1 };
typedef struct PdrSim PdrSim;
typedef struct {
  uint32_t abi;
  uint32_t relay;  // 0 direct, 1 PeerDesk relay
} PdrSimConfig;

// Available only in the simulation SDK. Its pdr_create rejects real sockets.
// One world at a time per process. All calls, including peer operations and
// destruction, belong to the thread that opened the world. No callback may
// re-enter the simulation or peer API except to read the current time. Calling
// pdr_close from a callback or a different thread terminates the process.
PDR_API PdrSim* pdr_sim_open(const PdrSimConfig* config,
                             const PdrSimNetworkCallbacks* network);

// Each endpoint is consumed once. Use the production pdr_signal, pdr_push,
// pdr_stats, pdr_close on the result. Config.abi is PDR_ABI. No external STUN.
// Host and viewer roles are independent of the side on a relay ticket.
PDR_API PdrPeer* pdr_sim_attach(PdrSim* world, uint32_t role,
                               const PdrConfig* config,
                               const PdrCallbacks* callbacks);

// Absolute microseconds since this world's origin. -1 on invalid access.
PDR_API int64_t pdr_sim_now_us(const PdrSim* world);
// Advance to a nondecreasing timestamp. A same-time step still drains ready
// WebRTC tasks. 1 success, 0 invalid call or an error in the network model.
PDR_API int32_t pdr_sim_step_to(PdrSim* world, int64_t relative_us);
// Close both peers first. 1 destroyed, 0 rejected (world remains valid).
// Keep the network callback context alive through this call.
PDR_API int32_t pdr_sim_close(PdrSim* world);

#ifdef __cplusplus
}
#endif
#endif  // PEERDESK_PDR_SIM_H_
