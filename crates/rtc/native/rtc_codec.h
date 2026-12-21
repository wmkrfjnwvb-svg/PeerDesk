#ifndef PEERDESK_RTC_CODEC_H_
#define PEERDESK_RTC_CODEC_H_

#include <cstdint>
#include <memory>
#include <optional>

#include "api/environment/environment.h"
#include "api/scoped_refptr.h"
#include "api/video/video_broadcaster.h"
#include "api/video/video_frame.h"
#include "api/video/video_sink_interface.h"
#include "api/video_codecs/sdp_video_format.h"
#include "api/video_codecs/video_decoder_factory.h"
#include "api/video_codecs/video_encoder_factory.h"
#include "pc/video_track_source.h"
#include "peerdesk/peerdesk_rtc.h"

namespace peerdesk {

// SDP preflight and both codec factories must agree on the wire format.
bool SupportsDesktopFormat(const webrtc::SdpVideoFormat& format);

// Construct on the signaling thread. The one capture producer calls Push in
// order. VideoBroadcaster synchronizes subscription changes with delivery.
class DesktopVideoSource : public webrtc::VideoTrackSource {
 public:
  DesktopVideoSource(const webrtc::Environment& env,
                     const PdrCallbacks& callbacks);
  bool is_screencast() const override { return true; }
  std::optional<bool> needs_denoising() const override { return false; }
  void RequestRefreshFrame() override;
  void GenerateKeyFrame() override { RequestRefreshFrame(); }

  // Takes ownership even if there is no active sink yet.
  bool Push(void* sample, uint16_t width, uint16_t height);

 private:
  webrtc::VideoBroadcaster* source() override { return &broadcaster_; }

  const webrtc::Environment env_;
  const PdrCallbacks callbacks_;
  webrtc::VideoBroadcaster broadcaster_;
  std::optional<int64_t> last_submission_ms_;
};

webrtc::scoped_refptr<DesktopVideoSource> MakeSource(
    const webrtc::Environment& env,
    const PdrCallbacks& callbacks);
std::unique_ptr<webrtc::VideoEncoderFactory> MakeEncoders(
    const webrtc::Environment& env,
    const PdrCallbacks& callbacks);
std::unique_ptr<webrtc::VideoDecoderFactory> MakeDecoders(
    const webrtc::Environment& env,
    const PdrCallbacks& callbacks);
std::unique_ptr<webrtc::VideoSinkInterface<webrtc::VideoFrame>> MakeSink(
    const webrtc::Environment& env,
    const PdrCallbacks& callbacks);

}  // namespace peerdesk

#endif  // PEERDESK_RTC_CODEC_H_
