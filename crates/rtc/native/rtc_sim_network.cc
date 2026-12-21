#include "peerdesk/rtc_sim_network.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <limits>
#include <map>
#include <memory>
#include <optional>
#include <span>
#include <utility>
#include <vector>

#include "absl/functional/any_invocable.h"
#include "api/test/network_emulation/network_emulation_interfaces.h"
#include "api/test/simulated_network.h"
#include "api/test/time_controller.h"
#include "rtc_base/copy_on_write_buffer.h"
#include "rtc_base/socket_address.h"
#include "system_wrappers/include/clock.h"

namespace peerdesk {
namespace {

using webrtc::EmulatedEndpoint;
using webrtc::EmulatedNetworkManagerInterface;
using webrtc::IPAddress;
using webrtc::NetworkEmulationManager;
using webrtc::PacketDeliveryInfo;
using webrtc::PacketInFlightInfo;
using webrtc::SocketAddress;

constexpr uint16_t kRelayPort = 3478;
// WebRTC's scoped fake clock stores nanoseconds.
constexpr int64_t kLastMicros = std::numeric_limits<int64_t>::max() / 1000;

IPAddress Address(uint32_t ip_len, uint8_t host) {
  if (ip_len == 4) {
    return IPAddress(0xc6120000u + host);  // 198.18.0.0/24
  }
  const std::array<uint8_t, 16> bytes = {
      0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, host};
  in6_addr ip{};
  std::memcpy(&ip, bytes.data(), bytes.size());
  return IPAddress(ip);
}

// The manager owns the nodes and can keep them alive beyond the last peer.
// Close disables the callbacks before control returns to the Rust owner.
struct Driver {
  PdrSimNetworkCallbacks cb;
  int64_t epoch;
  bool live = true;
};

// WebRTC retains the encrypted packet. Rust's existing network models own all
// queueing and loss decisions, including drops at a later hop of a trace.
class Route final : public webrtc::NetworkBehaviorInterface {
 public:
  Route(std::shared_ptr<Driver> driver, uint32_t route)
      : driver_(std::move(driver)), route_(route) {}

  bool EnqueuePacket(PacketInFlightInfo packet) override {
    if (!driver_->live) {
      return false;
    }
    if (packet.send_time_us < driver_->epoch || packet.send_time_us > kLastMicros ||
        packet.size > std::numeric_limits<uint32_t>::max()) {
      driver_->live = false;
      return false;
    }
    const auto& cb = driver_->cb;
    const int result = cb.enqueue(
        cb.ctx, route_, packet.packet_id, packet.send_time_us - driver_->epoch,
        static_cast<uint32_t>(packet.size), static_cast<uint32_t>(packet.ecn));
    if (result == 0) {
      return false;
    }
    if (result != 1 || !pending_.emplace(packet.packet_id, packet).second) {
      driver_->live = false;
      return false;
    }
    const auto previous = next_;
    UpdateDeadline();
    // M159 LinkEmulation keeps its existing timer on enqueue. A reordered
    // packet can move the first deadline earlier even on a healthy path.
    if (previous && next_ && *next_ < *previous && changed_) {
      changed_();
    }
    return driver_->live;
  }

  std::vector<PacketDeliveryInfo> DequeueDeliverablePackets(
      int64_t now_us) override {
    std::vector<PacketDeliveryInfo> ready;
    const auto& cb = driver_->cb;
    while (driver_->live && !pending_.empty()) {
      PdrSimDelivery out{};
      const int result = cb.poll(cb.ctx, route_, now_us - driver_->epoch, &out);
      if (result == 0) {
        break;
      }
      auto packet = pending_.find(out.id);
      if (result != 1 || packet == pending_.end() ||
          (out.receive_us != -1 &&
           (out.receive_us < packet->second.send_time_us - driver_->epoch ||
            out.receive_us > now_us - driver_->epoch))) {
        driver_->live = false;
        break;
      }
      ready.emplace_back(packet->second,
                         out.receive_us == -1 ? PacketDeliveryInfo::kNotReceived
                                              : out.receive_us + driver_->epoch);
      pending_.erase(packet);
    }
    UpdateDeadline();
    // A zero-length reschedule with no progress would stall simulated time.
    if (next_ && *next_ <= now_us) {
      driver_->live = false;
    }
    return ready;
  }

  std::optional<int64_t> NextDeliveryTimeUs() const override {
    return driver_->live ? next_ : std::nullopt;
  }

  void RegisterDeliveryTimeChangedCallback(
      absl::AnyInvocable<void()> callback) override {
    changed_ = std::move(callback);
  }

 private:
  void UpdateDeadline() {
    next_.reset();
    if (!driver_->live || pending_.empty()) {
      return;
    }
    const auto& cb = driver_->cb;
    const int64_t due = cb.next(cb.ctx, route_);
    if (due < 0 || due > kLastMicros - driver_->epoch) {
      driver_->live = false;
      return;
    }
    next_ = driver_->epoch + due;
  }

  std::shared_ptr<Driver> driver_;
  const uint32_t route_;
  std::map<uint64_t, PacketInFlightInfo> pending_;
  std::optional<int64_t> next_;
  absl::AnyInvocable<void()> changed_;
};

}  // namespace

class SimulationNetwork::State final
    : public webrtc::EmulatedNetworkReceiverInterface {
 public:
  State(const PdrSimNetworkCallbacks& callbacks, webrtc::Clock& clock)
      : clock_(clock),
        driver(std::make_shared<Driver>(Driver{callbacks, clock.TimeInMicroseconds()})),
        server(Address(callbacks.ip_len, 254), kRelayPort) {}

  bool Start(NetworkEmulationManager& manager, bool relay) {
    for (size_t i = 0; i < endpoints.size(); ++i) {
      webrtc::EmulatedEndpointConfig config;
      config.ip = Address(driver->cb.ip_len, static_cast<uint8_t>(i + 1));
      endpoints[i] = manager.CreateEndpoint(config);
      peers[i] = manager.CreateEmulatedNetworkManagerInterface({endpoints[i]});
    }
    auto link = [&](EmulatedEndpoint* from, EmulatedEndpoint* to,
                    uint32_t route) {
      auto* node =
          manager.CreateEmulatedNode(std::make_unique<Route>(driver, route));
      manager.CreateRoute(from, {node}, to);
    };
    if (!relay) {
      link(endpoints[0], endpoints[1], PDR_A_TO_B);
      link(endpoints[1], endpoints[0], PDR_B_TO_A);
      return true;
    }

    // No peer-to-peer or default route exists in relay-only simulations.
    webrtc::EmulatedEndpointConfig config;
    config.ip = server.ipaddr();
    auto* endpoint = manager.CreateEndpoint(config);
    if (endpoint->BindReceiver(kRelayPort, this) != kRelayPort) {
      return false;
    }
    relay_endpoint = endpoint;
    link(endpoints[0], endpoint, PDR_A_TO_R);
    link(endpoint, endpoints[0], PDR_R_TO_A);
    link(endpoints[1], endpoint, PDR_B_TO_R);
    link(endpoint, endpoints[1], PDR_R_TO_B);
    return true;
  }

  void OnPacketReceived(webrtc::EmulatedIpPacket packet) override {
    if (!driver->live) {
      return;
    }
    // The server observes packets when its receive callback runs. Distinct
    // routes may flush together with arrival stamps in a different order.
    const int64_t now = clock_.TimeInMicroseconds();
    const uint32_t source = packet.from.ipaddr() == local_ip(0) ? 0 : 1;
    if (packet.to != server || packet.from.ipaddr() != local_ip(source) ||
        packet.from.port() == 0 || packet.arrival_time.us() < driver->epoch ||
        packet.arrival_time.us() > now) {
      driver->live = false;
      return;
    }
    std::array<PdrSimDatagram, 2> output{};
    const auto& cb = driver->cb;
    const int count =
        cb.relay(cb.ctx, now - driver->epoch, source, packet.from.port(),
                 packet.cdata(), packet.size(), output.data());
    if (count < 0 || count > static_cast<int>(output.size())) {
      driver->live = false;
      return;
    }
    for (const auto& d : std::span(output).first(static_cast<size_t>(count))) {
      if (d.peer >= endpoints.size() || d.port == 0 || d.len == 0 ||
          d.len > sizeof(d.data)) {
        driver->live = false;
        return;
      }
      // A forwarded datagram starts a new physical hop. Only this hop adds
      // its own IP/UDP overhead and the relay never copies incoming ECN.
      relay_endpoint->SendPacket(
          server, SocketAddress(local_ip(d.peer), d.port),
          webrtc::CopyOnWriteBuffer(std::span(d.data).first(d.len)));
    }
  }

  IPAddress local_ip(uint32_t role) const {
    return role < endpoints.size() ? endpoints[role]->GetPeerLocalAddress()
                                   : IPAddress();
  }

  webrtc::Clock& clock_;
  std::shared_ptr<Driver> driver;
  const SocketAddress server;
  std::array<EmulatedEndpoint*, 2> endpoints{};
  std::array<EmulatedNetworkManagerInterface*, 2> peers{};
  EmulatedEndpoint* relay_endpoint = nullptr;
};

std::unique_ptr<SimulationNetwork> SimulationNetwork::Create(
    NetworkEmulationManager& manager,
    const PdrSimNetworkCallbacks& callbacks,
    bool relay) {
  if (!callbacks.ctx || !callbacks.enqueue || !callbacks.poll ||
      !callbacks.next || (relay && !callbacks.relay) ||
      (callbacks.ip_len != 4 && callbacks.ip_len != 16)) {
    return nullptr;
  }
  auto state = std::make_unique<State>(callbacks,
                                       *manager.time_controller()->GetClock());
  if (!state->Start(manager, relay)) {
    return nullptr;
  }
  return std::unique_ptr<SimulationNetwork>(
      new SimulationNetwork(std::move(state)));
}

SimulationNetwork::SimulationNetwork(std::unique_ptr<State> state)
    : state_(std::move(state)) {}

SimulationNetwork::~SimulationNetwork() {
  Close();
}

void SimulationNetwork::Close() {
  state_->driver->live = false;
  if (state_->relay_endpoint) {
    state_->relay_endpoint->UnbindReceiver(kRelayPort);
    state_->relay_endpoint = nullptr;
  }
}

bool SimulationNetwork::ok() const {
  return state_->driver->live;
}

EmulatedNetworkManagerInterface* SimulationNetwork::peer(uint8_t role) const {
  return role < state_->peers.size() ? state_->peers[role] : nullptr;
}

IPAddress SimulationNetwork::local_ip(uint8_t role) const {
  return state_->local_ip(role);
}

bool SimulationNetwork::matches(const PdrRelay& grant) const {
  if (!state_->relay_endpoint || grant.port != kRelayPort ||
      grant.ip_len != state_->driver->cb.ip_len) {
    return false;
  }
  if (grant.ip_len == 4) {
    const auto address = state_->server.ipaddr().ipv4_address();
    return std::memcmp(grant.ip, &address, sizeof(address)) == 0;
  }
  const auto address = state_->server.ipaddr().ipv6_address();
  return std::memcmp(grant.ip, &address, sizeof(address)) == 0;
}

}  // namespace peerdesk
