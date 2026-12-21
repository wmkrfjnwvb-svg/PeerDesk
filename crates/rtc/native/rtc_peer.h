#ifndef PEERDESK_RTC_PEER_H_
#define PEERDESK_RTC_PEER_H_

#include <memory>

#include "api/peer_connection_interface.h"
#include "peerdesk/peerdesk_rtc.h"
#include "rtc_base/thread.h"

namespace peerdesk {

// The caller supplies two started threads and the Environment used by both
// codecs and the native transports. A custom network manager, socket factory
// and clock may be provided without changing the media path. Ownership of the
// threads transfers to the peer. Close it off both threads, outside callbacks.
struct PeerRuntime {
  std::unique_ptr<webrtc::Thread> network;
  std::unique_ptr<webrtc::Thread> signaling;
  webrtc::PeerConnectionFactoryDependencies factory;
};

PdrPeer* CreatePeer(const PdrConfig& config,
                    const PdrCallbacks& callbacks,
                    PeerRuntime runtime);

}  // namespace peerdesk
#endif  // PEERDESK_RTC_PEER_H_
