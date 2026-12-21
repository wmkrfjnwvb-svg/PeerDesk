#ifndef PEERDESK_RTC_DECODE_BACKLOG_H_
#define PEERDESK_RTC_DECODE_BACKLOG_H_

#include <algorithm>
#include <cstdint>
#include <optional>

#include "api/rtp_packet_info.h"
#include "api/rtp_packet_infos.h"
#include "api/video/encoded_image.h"

namespace peerdesk {

// One synchronous decode can block the only consumer while complete frames
// accumulate. A WAN stall, by itself, supplies no evidence of a local backlog.
// All times below are in microseconds on this receiver's WebRTC clock.
class DecodeBacklog {
 public:
  struct Discard {
    int64_t blocked_us;
    int64_t waiting_at_resume_us;
  };

  // Inspect only validated access units. Always let the first old delta
  // through: it may be the sole update before the screen went still.
  std::optional<Discard> Inspect(const webrtc::EncodedImage& input,
                                 int64_t now_us) {
    if (!stall_) return std::nullopt;
    const auto tail = Tail(input, now_us);
    const uint32_t delta = input.RtpTimestamp() - stall_->last_rtp;
    if ((!input.IsDelta() && !input.IsKey()) || !tail ||
        tail->ssrc != stall_->ssrc || delta == 0 ||
        delta >= (uint32_t{1} << 31) || now_us < stall_->end_us) {
      stall_.reset();
      return std::nullopt;
    }
    // An AU may already be complete when the device blocks. Count only the
    // part of its wait that actually overlaps this one local callback.
    const int64_t overlap_us =
        stall_->end_us - std::max(stall_->begin_us, tail->time_us);
    if (overlap_us < kBacklogUs) {
      stall_.reset();
      return std::nullopt;
    }
    // Another startup IDR may already have been queued during this stall.
    // Always deliver it. Preserve only the original overlap window and
    // require two consecutive old deltas on the new reference chain.
    if (input.IsKey() || !stall_->saw_delta) {
      stall_->last_rtp = input.RtpTimestamp();
      stall_->saw_delta = input.IsDelta();
      return std::nullopt;
    }
    Discard discard{stall_->end_us - stall_->begin_us, overlap_us};
    LostReference();
    return discard;
  }

  // Call only after successful submission to WebRTC. A missing or lagged
  // output identifies an asynchronous pipeline. Never flush its mapped frames.
  void Completed(const webrtc::EncodedImage& input,
                 int64_t begin_us,
                 int64_t end_us,
                 std::optional<uint32_t> output_rtp) {
    if (!output_rtp || *output_rtp != input.RtpTimestamp()) {
      asynchronous_ = true;
      stall_.reset();
      return;
    }
    if (asynchronous_ || stall_ || begin_us < 0 || end_us < begin_us)
      return;
    const bool blocked = end_us - begin_us >= kBacklogUs;
    if (recovering_) {
      // The requested IDR itself may be expensive. Require ordinary forward
      // service on the restored chain before arming for another incident.
      if (input.IsDelta() && !blocked) recovering_ = false;
      return;
    }
    if (!blocked) return;
    if (const auto tail = Tail(input, begin_us)) {
      stall_ = Stall{begin_us, end_us, tail->ssrc, input.RtpTimestamp(), false};
    }
  }

  void LostReference() {
    stall_.reset();
    recovering_ = true;
  }

 private:
  // Sixteen frames at the office target of 30 fps. Both the measured local
  // stall AND each subsequent complete AU's overlap must reach this.
  static constexpr int64_t kBacklogUs = (16 * 1'000'000 + 29) / 30;

  struct Stall {
    int64_t begin_us;
    int64_t end_us;
    uint32_t ssrc;
    uint32_t last_rtp;
    bool saw_delta;
  };
  struct Arrival {
    uint32_t ssrc;
    int64_t time_us;
  };

  static std::optional<Arrival> Tail(const webrtc::EncodedImage& input,
                                     int64_t now_us) {
    const auto& infos = input.PacketInfos();
    if (infos.empty()) return std::nullopt;
    Arrival last{infos.front().ssrc(), 0};
    for (const auto& packet : infos) {
      if (packet.ssrc() != last.ssrc ||
          packet.rtp_timestamp() != input.RtpTimestamp() ||
          !packet.receive_time().IsFinite())
        return std::nullopt;
      const int64_t time_us = packet.receive_time().us();
      if (time_us < 0 || time_us > now_us) return std::nullopt;
      last.time_us = std::max(last.time_us, time_us);
    }
    return last;
  }

  bool asynchronous_ = false;
  bool recovering_ = false;
  std::optional<Stall> stall_;
};

}  // namespace peerdesk

#endif  // PEERDESK_RTC_DECODE_BACKLOG_H_
