#ifndef PEERDESK_RTC_REPAIR_BUDGET_H_
#define PEERDESK_RTC_REPAIR_BUDGET_H_

#include <cstddef>
#include <cstdint>
#include <optional>

namespace peerdesk {

// Decide whether proactive repair is worth asking WebRTC for. The bitrate
// times RTT estimates bytes in a round trip, not an observed packet backlog.
// M159 RtpVideoSender supplies loss in 1/256 units.
class RepairBudget {
 public:
  bool enabled() const { return enabled_; }

  void Observe(int64_t now_ms, uint32_t bps, int64_t rtt_ms, uint8_t loss,
               size_t packet_bytes) {
    if (!bps || rtt_ms <= 0 || !packet_bytes) {
      since_.reset();
      return;
    }
    const double lost_bytes =
        static_cast<double>(bps) * rtt_ms * loss / (8000.0 * 256.0);
    // Require an estimated full packet of loss per RTT before enabling
    // repair. Wait two RTTs below half that cost before withdrawing it.
    const bool transition = enabled_ ? lost_bytes < packet_bytes * 0.5
                                     : lost_bytes >= packet_bytes;
    if (!transition) {
      since_.reset();
      return;
    }
    if (!since_ || now_ms < *since_) since_ = now_ms;
    const auto elapsed = static_cast<uint64_t>(now_ms) -
                         static_cast<uint64_t>(*since_);
    if (elapsed >= static_cast<uint64_t>(rtt_ms) * (enabled_ ? 2 : 1)) {
      enabled_ = !enabled_;
      since_.reset();
    }
  }

 private:
  std::optional<int64_t> since_;
  bool enabled_ = false;
};

}  // namespace peerdesk
#endif  // PEERDESK_RTC_REPAIR_BUDGET_H_
