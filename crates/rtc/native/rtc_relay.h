#ifndef PEERDESK_RTC_RELAY_H_
#define PEERDESK_RTC_RELAY_H_

#include <atomic>
#include <cstdint>
#include <memory>
#include <optional>

#include "api/environment/environment.h"
#include "api/peer_connection_interface.h"
#include "peerdesk/peerdesk_rtc.h"
#include "rtc_base/ip_address.h"
#include "rtc_base/thread.h"

namespace peerdesk {

// 实际交给 UDP 的字节，含 17 字节 PeerDesk 头，不含 UDP/IP。
// 单独计登记与保活，防止把它们算作经过中继转发的画面。
struct RelayCounters {
  std::atomic<uint64_t> tx_bytes{0};
  std::atomic<uint64_t> rx_bytes{0};
  std::atomic<uint64_t> registration_bytes{0};
  std::atomic<uint64_t> tx_packets{0};
  std::atomic<uint64_t> rx_packets{0};
};

// 每个授权的媒体会话一张新票、一个 PeerConnection、一个 UDP 端点。
// 失败时调用方必须结束建连，不可沿用默认 allocator 尝试直连。
bool ConfigureRelay(const webrtc::Environment& env,
                    webrtc::Thread* network,
                    const PdrRelay& relay,
                    const PdrCallbacks& callbacks,
                    webrtc::PeerConnectionInterface::RTCConfiguration& config,
                    webrtc::PeerConnectionDependencies& deps,
                    std::shared_ptr<RelayCounters> counters,
                    std::optional<webrtc::IPAddress> local_ip = std::nullopt);

}  // namespace peerdesk
#endif  // PEERDESK_RTC_RELAY_H_
