#ifndef PEERDESK_RTC_SIM_NETWORK_H_
#define PEERDESK_RTC_SIM_NETWORK_H_

#include <cstdint>
#include <memory>

#include "api/test/network_emulation_manager.h"
#include "peerdesk/pdr_sim_network.h"
#include "peerdesk/peerdesk_rtc.h"
#include "rtc_base/ip_address.h"

namespace peerdesk {

// Construct immediately after the simulated NetworkEmulationManager. Release
// PeerConnections and factories first, then this object, then the manager.
class SimulationNetwork final {
 public:
  static std::unique_ptr<SimulationNetwork> Create(
      webrtc::NetworkEmulationManager& manager,
      const PdrSimNetworkCallbacks& callbacks,
      bool relay);
  ~SimulationNetwork();

  webrtc::EmulatedNetworkManagerInterface* peer(uint8_t role) const;
  webrtc::IPAddress local_ip(uint8_t role) const;
  bool matches(const PdrRelay& grant) const;
  bool ok() const;
  void Close();

 private:
  class State;
  explicit SimulationNetwork(std::unique_ptr<State> state);
  std::unique_ptr<State> state_;
};

}  // namespace peerdesk
#endif  // PEERDESK_RTC_SIM_NETWORK_H_
