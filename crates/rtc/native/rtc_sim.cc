#include "peerdesk/pdr_sim.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <iterator>
#include <limits>
#include <memory>
#include <optional>
#include <thread>
#include <utility>

#include "api/test/network_emulation_manager.h"
#include "api/test/time_controller.h"
#include "api/units/time_delta.h"
#include "api/units/timestamp.h"
#include "peerdesk/rtc_peer.h"
#include "peerdesk/rtc_sim_events.h"
#include "peerdesk/rtc_sim_network.h"
#include "system_wrappers/include/clock.h"
#include "test/create_test_environment.h"
#include "test/network/network_emulation_manager.h"

namespace {

// GlobalSimulatedTimeController replaces the process-wide WebRTC clock.
// Serialize its entire lifetime, including construction and destruction.
std::atomic_flag active_world = ATOMIC_FLAG_INIT;

bool Paired(const PdrRelay& first, const PdrRelay& second) {
  return first.side != second.side &&
         std::equal(std::begin(first.session), std::end(first.session),
                    std::begin(second.session)) &&
         std::equal(std::begin(first.ticket), std::end(first.ticket),
                    std::begin(second.ticket));
}

}  // namespace

struct PdrSim {
  peerdesk::SimulationGate gate;
  bool relay = false;
  int64_t epoch = 0;
  std::array<bool, 2> consumed{};
  std::optional<PdrRelay> first_grant;
  // The manager owns the shared clock, both network threads and the routes.
  // It must be destroyed after the relay receiver and the two PCs.
  std::unique_ptr<webrtc::NetworkEmulationManager> manager;
  std::unique_ptr<peerdesk::SimulationNetwork> network;

  webrtc::TimeController* time() const { return manager->time_controller(); }
  int64_t Now() const { return time()->GetClock()->CurrentTime().us() - epoch; }
};

extern "C" {

PdrSim* pdr_sim_open(const PdrSimConfig* config,
                     const PdrSimNetworkCallbacks* network) {
  if (!config || config->abi != PDR_SIM_ABI || config->relay > 1 || !network ||
      active_world.test_and_set()) {
    return nullptr;
  }
  auto world = std::make_unique<PdrSim>();
  world->relay = config->relay != 0;
  webrtc::NetworkEmulationManagerConfig options;
  options.time_mode = webrtc::TimeMode::kSimulated;
  options.fake_dtls_handshake_sizes = false;
  // Same implementation as CreateNetworkEmulationManager. Its public factory
  // target exists only when the entire upstream test suite is enabled.
  world->manager =
      std::make_unique<webrtc::test::NetworkEmulationManagerImpl>(options);
  world->epoch = world->time()->GetClock()->CurrentTime().us();
  std::fprintf(stderr, "sim_padding_epoch epoch_us=%lld\n",
               static_cast<long long>(world->epoch));
  world->network = peerdesk::SimulationNetwork::Create(
      *world->manager, *network, world->relay);
  if (!world->network || !world->network->ok()) {
    world.reset();
    active_world.clear();
    return nullptr;
  }
  return world.release();
}

PdrPeer* pdr_sim_attach(PdrSim* world, uint32_t role, const PdrConfig* config,
                       const PdrCallbacks* callbacks) {
  if (!world || !config || !callbacks || role > PDR_SIM_VIEWER) return nullptr;
  peerdesk::SimulationCall call(&world->gate);
  const bool host = role == PDR_SIM_HOST;
  if (!call || !world->network->ok() || world->consumed[role] ||
      config->abi != PDR_ABI || config->sender != (host ? 1u : 0u) ||
      config->stun_uri || (config->relay != nullptr) != world->relay) {
    return nullptr;
  }
  const auto endpoint = static_cast<uint8_t>(role);
  peerdesk::PeerRuntime runtime;
  if (config->relay) {
    if (config->relay->side > 1 || !world->network->matches(*config->relay) ||
        (world->first_grant && !Paired(*world->first_grant, *config->relay))) {
      return nullptr;
    }
    if (!world->first_grant) world->first_grant = *config->relay;
    runtime.relay_bind = world->network->local_ip(endpoint);
  }
  auto* io = world->network->peer(endpoint);
  runtime.gate = &world->gate;
  runtime.remote_ip = world->network->local_ip(host ? 1 : 0);
  runtime.signaling = world->time()->CreateThread(host ? "host" : "viewer");
  runtime.factory.env = webrtc::CreateTestEnvironment({.time = world->time()});
  runtime.factory.event_log_factory =
      peerdesk::SimulationEventFactory(*callbacks, world->epoch);
  runtime.factory.network_thread = io->network_thread();
  runtime.factory.socket_factory = io->socket_factory();
  // M159 transfers ownership exactly once. A failed PC initialization must
  // not lead to a second ReleaseNetworkManager on the same endpoint.
  world->consumed[role] = true;
  runtime.factory.network_manager = io->ReleaseNetworkManager();
  return peerdesk::CreatePeer(*config, *callbacks, std::move(runtime));
}

int64_t pdr_sim_now_us(const PdrSim* world) {
  if (!world || world->gate.owner != std::this_thread::get_id()) return -1;
  return world->Now();
}

int32_t pdr_sim_step_to(PdrSim* world, int64_t relative_us) {
  if (!world) return 0;
  peerdesk::SimulationCall call(&world->gate);
  // ScopedFakeClock stores nanoseconds, unlike the controller's microseconds.
  if (!call || !world->network->ok() ||
      relative_us > std::numeric_limits<int64_t>::max() / 1000 - world->epoch) {
    return 0;
  }
  const int64_t now = world->Now();
  if (relative_us < now) return 0;
  world->time()->AdvanceTime(webrtc::TimeDelta::Micros(relative_us - now));
  return world->network->ok() && world->Now() == relative_us ? 1 : 0;
}

int32_t pdr_sim_close(PdrSim* world) {
  if (!world || !world->gate.Available() || world->gate.peers != 0) return 0;
  world->gate.busy = true;
  world->network->Close();
  world->time()->AdvanceTime(webrtc::TimeDelta::Zero());
  delete world;
  active_world.clear();
  return 1;
}

}  // extern "C"
