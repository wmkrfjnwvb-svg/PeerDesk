#ifndef PEERDESK_RTC_FRAME_REPAIR_H_
#define PEERDESK_RTC_FRAME_REPAIR_H_

#include <cstdint>

#include "api/fec_controller.h"

namespace peerdesk {

// A desktop producer can go idle at any marker. Finish the repair group
// without depending on the next screen change. WebRTC still chooses the
// two rates, packet masks, pacing and the media budget after actual costs.
class FrameRepair final : public webrtc::VCMProtectionCallback {
 public:
  explicit FrameRepair(webrtc::VCMProtectionCallback& sender)
      : sender_(sender) {}

  int ProtectionRequest(const webrtc::FecProtectionParams* delta,
                        const webrtc::FecProtectionParams* key,
                        uint32_t* video_bps, uint32_t* nack_bps,
                        uint32_t* fec_bps) override {
    auto d = *delta;
    auto k = *key;
    // M159 requires the same span for both frame classes, even when one
    // class has a zero protection rate. Forward disabled settings unchanged.
    if ((d.fec_rate || k.fec_rate) && d.max_fec_frames > 1) {
      d.max_fec_frames = k.max_fec_frames = 1;
    }
    return sender_.ProtectionRequest(&d, &k, video_bps, nack_bps, fec_bps);
  }

 private:
  webrtc::VCMProtectionCallback& sender_;
};

}  // namespace peerdesk

#endif  // PEERDESK_RTC_FRAME_REPAIR_H_
