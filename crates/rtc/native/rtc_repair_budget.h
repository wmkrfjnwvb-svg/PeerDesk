#ifndef PEERDESK_RTC_REPAIR_BUDGET_H_
#define PEERDESK_RTC_REPAIR_BUDGET_H_

#include <cstddef>
#include <cstdint>
#include <deque>
#include <optional>
#include <vector>

namespace peerdesk {

// M159 may deliver the media-stream report mask in one large batch when
// the bitrate is stable. The entries have no sequence number or timestamp.
// Retain a bounded history of reports, not a count of unique packet losses.
// WebRTC still determines repair strength, pacing, retransmits and costs.
class RepairBudget {
 public:
  bool enabled() const { return enabled_; }
  bool waiting_for_rtt() const { return !rtt_seen_; }
  size_t reports() const { return window_.size(); }
  size_t missing() const { return missing_; }

  void Observe(int64_t now_ms, uint32_t bps, int64_t rtt_ms,
               const std::vector<bool>& mask, size_t packet_bytes) {
    // WebRTC consumes each loss vector once. At startup those reports can
    // precede the first RTT estimate. Collect them without allowing repair.
    // Once RTT has been observed, a later zero is a reset, not a warmup.
    const bool first_rtt = !rtt_seen_ && rtt_ms > 0;
    if (rtt_ms > 0) rtt_seen_ = true;
    if (!bps || packet_bytes == 0 || packet_bytes > 65535 || rtt_ms < 0 ||
        (!rtt_ms && rtt_seen_) || (last_ms_ && now_ms < *last_ms_)) {
      Clear();
      last_ms_.reset();
      return;
    }
    last_ms_ = now_ms;
    if (!window_.empty() && Expired(window_.back(), now_ms)) {
      // The entire first report after an outage may describe the old path.
      Clear();
      return;
    }
    while (!window_.empty() && Expired(window_.front(), now_ms))
      Pop();
    const size_t begin = mask.size() > kReports ? mask.size() - kReports : 0;
    for (size_t i = begin; i < mask.size(); ++i) {
      if (window_.size() == kReports) Pop();
      const bool lost = mask[i];
      window_.push_back({now_ms, lost});
      if (lost) ++missing_;
    }
    if (!rtt_ms) return;
    // The controller's input is a pre-protection allocation. Compare it
    // against a 30 Hz media budget even immediately after a static pause.
    const uint64_t one = packet_bytes * 8ULL * 30;
    if (bps < one * 3 / 2 || reports() < 20 ||
        missing_ * 100 <= 2 * reports()) {
      enabled_ = false;
    } else if ((first_rtt || !mask.empty()) && bps >= 2 * one &&
               reports() >= 40 && missing_ >= 3 && missing_ * 100 >= 5 * reports()) {
      enabled_ = true;
    }
  }

 private:
  static constexpr size_t kReports = 128;
  struct Report {
    int64_t ms;
    bool missing;
  };

  static bool Expired(const Report& item, int64_t now_ms) {
    return static_cast<uint64_t>(now_ms) - static_cast<uint64_t>(item.ms) >=
           3000;
  }

  void Pop() {
    if (window_.front().missing) --missing_;
    window_.pop_front();
  }

  void Clear() {
    window_.clear();
    missing_ = 0;
    enabled_ = false;
  }

  std::deque<Report> window_;
  std::optional<int64_t> last_ms_;
  size_t missing_ = 0;
  bool rtt_seen_ = false;
  bool enabled_ = false;
};

}  // namespace peerdesk
#endif
