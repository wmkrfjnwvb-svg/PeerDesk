#include "../native/rtc_frame_repair.h"

#include <cassert>
#include <cstdint>
#include <initializer_list>

using Params = webrtc::FecProtectionParams;

class Sender final : public webrtc::VCMProtectionCallback {
 public:
  int ProtectionRequest(const Params* delta, const Params* key,
                        uint32_t* video, uint32_t* nack, uint32_t* fec) override {
    ++calls;
    d = *delta;
    k = *key;
    *video = 500000;
    *nack = 41000;
    *fec = 78000;
    return -7;
  }

  int calls = 0;
  Params d, k;
};

int main() {
  Sender sender;
  peerdesk::FrameRepair callback(sender);
  int count = 0;
  for (int span : {0, 1, 2, 6}) {
    for (int dr : {0, 30}) {
      for (int kr : {0, 95}) {
        const Params delta{dr, span, webrtc::kFecMaskBursty};
        const Params key{kr, span, webrtc::kFecMaskRandom};
        uint32_t video = 0, nack = 0, fec = 0;
        int result = callback.ProtectionRequest(&delta, &key, &video, &nack, &fec);
        assert(result == -7 && sender.calls == ++count);
        assert(video == 500000 && nack == 41000 && fec == 78000);
        const int expected = span > 1 && (dr || kr) ? 1 : span;
        assert(delta.max_fec_frames == span && key.max_fec_frames == span);
        assert(sender.d.max_fec_frames == expected);
        assert(sender.k.max_fec_frames == expected);
        assert(sender.d.fec_rate == dr && sender.k.fec_rate == kr);
        assert(sender.d.fec_mask_type == delta.fec_mask_type);
        assert(sender.k.fec_mask_type == key.fec_mask_type);
      }
    }
  }
}
