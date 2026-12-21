#ifndef PEERDESK_RTC_PEER_H_
#define PEERDESK_RTC_PEER_H_

#include <memory>
#include <optional>
#if defined(PEERDESK_SIMULATION)
#include <thread>
#endif

#include "api/peer_connection_interface.h"
#include "peerdesk/peerdesk_rtc.h"
#include "rtc_base/ip_address.h"
#include "rtc_base/thread.h"

namespace peerdesk {

#if defined(PEERDESK_SIMULATION)
// M159's simulated controller changes the process clock. It and every
// borrowed network thread belong to a single driver on the opening thread.
struct SimulationGate {
  const std::thread::id owner = std::this_thread::get_id();
  unsigned peers = 0;
  bool busy = false;
  bool Available() const {
    return owner == std::this_thread::get_id() && !busy;
  }
};

class SimulationCall {
 public:
  explicit SimulationCall(SimulationGate* gate)
      : gate_(gate && gate->Available() ? gate : nullptr) {
    if (gate_) gate_->busy = true;
  }
  ~SimulationCall() {
    if (gate_) gate_->busy = false;
  }
  SimulationCall(const SimulationCall&) = delete;
  SimulationCall& operator=(const SimulationCall&) = delete;
  explicit operator bool() const { return gate_ != nullptr; }

 private:
  SimulationGate* const gate_;
};
#endif

// The caller supplies two started threads and the Environment used by both
// codecs and the native transports. A simulation borrows factory.network_thread
// from its network manager. All owned threads transfer to the peer.
struct PeerRuntime {
  std::unique_ptr<webrtc::Thread> network;
  std::unique_ptr<webrtc::Thread> signaling;
  webrtc::PeerConnectionFactoryDependencies factory;
  std::optional<webrtc::IPAddress> relay_bind;
#if defined(PEERDESK_SIMULATION)
  SimulationGate* gate = nullptr;
  webrtc::IPAddress remote_ip;
#endif

  webrtc::Thread* network_thread() const {
    return network ? network.get() : factory.network_thread;
  }
};

PdrPeer* CreatePeer(const PdrConfig& config,
                    const PdrCallbacks& callbacks,
                    PeerRuntime runtime);

}  // namespace peerdesk
#endif  // PEERDESK_RTC_PEER_H_
