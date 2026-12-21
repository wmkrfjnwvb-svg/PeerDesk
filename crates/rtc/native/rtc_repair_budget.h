#ifndef PEERDESK_RTC_REPAIR_BUDGET_H_
#define PEERDESK_RTC_REPAIR_BUDGET_H_

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <optional>
#include <vector>

namespace peerdesk {

// M159 supplies a boolean per media-stream feedback entry, with no packet
// identity. Late corrections and repeat reports cannot be deduplicated.
// Use the ratio only to choose whether to request native FlexFEC. Keep the
// native loss estimate, FEC strength, retransmissions and bitrate accounting.
class RepairBudget {
 public:
  bool enabled() const { return enabled_; }
  uint64_t reports() const { return reports_; }
  uint64_t missing() const { return missing_; }

  void Observe(int64_t now_ms, uint32_t bps, int64_t rtt_ms,
               const std::vector<bool>& mask, size_t packet_bytes) {
    if (!bps || packet_bytes == 0 || packet_bytes > 65535 || rtt_ms <= 0 ||
        (last_ms_ && now_ms < *last_ms_)) {
      Reset();
      return;
    }
    last_ms_ = now_ms;
    // Use feedback delivery time. Expire absent feedback instead of
    // counting it as a successful delivery. Merge identical clock ticks.
    if (!window_.empty() && Elapsed(now_ms, window_.back().ms) >= 1000) {
      Reset();
      last_ms_ = now_ms;
      return;  // The first batch after a gap may be a backlog.
    }
    while (!window_.empty() && Elapsed(now_ms, window_.front().ms) >= 1000) {
      reports_ -= window_.front().reports;
      missing_ -= window_.front().missing;
      window_.pop_front();
    }
    if (!mask.empty()) {
      if (window_.empty() || window_.back().ms != now_ms)
        window_.push_back({now_ms, 0, 0});
      const uint64_t lost = std::count(mask.begin(), mask.end(), true);
      window_.back().reports += mask.size();
      window_.back().missing += lost;
      reports_ += mask.size();
      missing_ += lost;
    }
    // Normalize against the office motion goal, not idle output FPS.
    // This is the allocation before protection, not measured spare capacity.
    const uint64_t one = packet_bytes * 8ULL * 30;
    // A quiet desktop may keep delivering a trickle of reports forever.
    // Withdraw protection when evidence thins below half the entry count.
    // Inside the 20..39 band still evaluate the ordinary loss exit.
    if (bps < one * 3 / 2 || window_.size() < 2 || reports_ < 20) {
      enabled_ = false;
      since_.reset();
      return;
    }
    if (!enabled_ && reports_ < 40) {
      since_.reset();
      return;
    }
    const bool change = enabled_
        ? missing_ * 100 <= 2 * reports_
        : bps >= 2 * one && missing_ >= 3 && missing_ * 100 >= 5 * reports_;
    if (!change) {
      since_.reset();
      return;
    }
    if (mask.empty()) return;
    if (!since_) since_ = now_ms;
    if (Elapsed(now_ms, *since_) >=
        static_cast<uint64_t>(rtt_ms) * (enabled_ ? 2 : 1)) {
      enabled_ = !enabled_;
      since_.reset();
    }
  }

 private:
  struct Batch {
    int64_t ms;
    uint64_t reports;
    uint64_t missing;
  };

  static uint64_t Elapsed(int64_t now, int64_t then) {
    return static_cast<uint64_t>(now) - static_cast<uint64_t>(then);
  }

  void Reset() {
    window_.clear();
    last_ms_.reset();
    since_.reset();
    reports_ = missing_ = 0;
    enabled_ = false;
  }

  std::deque<Batch> window_;
  std::optional<int64_t> last_ms_;
  std::optional<int64_t> since_;
  uint64_t reports_ = 0;
  uint64_t missing_ = 0;
  bool enabled_ = false;
};

}  // namespace peerdesk
#endif
