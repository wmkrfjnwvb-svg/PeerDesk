// Run the real DesktopDecoder, substituting only the device callback. Its
// output is an opaque token, never a claim about rendering or visible pixels.
#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "api/environment/environment_factory.h"
#include "api/rtp_packet_info.h"
#include "api/rtp_packet_infos.h"
#include "api/units/timestamp.h"
#include "api/video/encoded_image.h"
#include "api/video/video_frame_type.h"
#include "api/video_codecs/video_decoder.h"
#include "modules/video_coding/include/video_error_codes.h"
#include "peerdesk/rtc_codec.h"
#include "system_wrappers/include/clock.h"
#include "test/gtest.h"

namespace peerdesk {
namespace {

// SPS/PPS and IDR prefix from 64x64-I-P-B-P-high.h264. The adapter validates
// the real parameter sets before handing the AU to the device callback.
constexpr uint8_t kKey[] = {
    0, 0, 0, 1, 0x67, 0x64, 0, 0x14, 0xac, 0xe4, 0x10, 0x9b, 0x01, 0x6a,
    0x0c, 0x0c, 0x0d, 0x4a, 0, 0, 0x03, 0, 0x02, 0, 0, 0x03, 0, 0x79,
    0x1e, 0x28, 0x52, 0x24, 0, 0, 0, 1, 0x68, 0xeb, 0xec, 0xb2, 0x2c,
    0, 0, 0, 1, 0x65, 0x88, 0x84, 0, 0x67, 0xff};
constexpr uint8_t kP[] = {0, 0, 0, 1, 0x41, 0xe0, 0x10};
constexpr int64_t kBaseMs = 2'000;
constexpr int kOk = WEBRTC_VIDEO_CODEC_OK;
constexpr int kSkip = WEBRTC_VIDEO_CODEC_NO_OUTPUT;

webrtc::RtpPacketInfo Packet(uint32_t rtp, int64_t at_ms, uint32_t ssrc = 7) {
  return webrtc::RtpPacketInfo(ssrc, {}, rtp,
                               webrtc::Timestamp::Millis(kBaseMs + at_ms));
}

class OutputSink : public webrtc::DecodedImageCallback {
 public:
  int32_t Decoded(webrtc::VideoFrame& frame) override {
    if (status == kOk) {
      images.push_back(frame.rtp_timestamp());
      ids.push_back(frame.id());
    }
    return status;
  }
  int32_t status = kOk;
  std::vector<uint32_t> images;
  std::vector<uint16_t> ids;
};

class DecodeBacklogTest : public ::testing::Test {
 protected:
  void SetUp() override {
    PdrCallbacks callbacks{};
    callbacks.ctx = this;
    callbacks.event = [](void* ctx, uint32_t type, const uint8_t* data,
                         size_t len) {
      if (type == PDR_STATS) {
        static_cast<DecodeBacklogTest*>(ctx)->events_.emplace_back(
            reinterpret_cast<const char*>(data), len);
      }
    };
    callbacks.decode = [](void* ctx, const uint8_t*, size_t, uint16_t width,
                          uint16_t height, uint32_t rtp, int32_t, int64_t,
                          PdrDecoded* out) -> int32_t {
      auto& test = *static_cast<DecodeBacklogTest*>(ctx);
      test.calls_.push_back(rtp);
      test.clock_.AdvanceTimeMilliseconds(test.service_ms_);
      const auto result = std::exchange(test.next_result_, 1);
      if (result != 1) return result;
      const auto timestamp = test.output_rtp_.value_or(rtp);
      test.output_rtp_.reset();
      *out = PdrDecoded{new uint32_t(timestamp), timestamp, width, height,
                        std::exchange(test.attributed_, 1)};
      return 1;
    };
    callbacks.free_picture = [](void* p) { delete static_cast<uint32_t*>(p); };
    auto factory = MakeDecoders(env_, callbacks);
    const auto formats = factory->GetSupportedFormats();
    ASSERT_FALSE(formats.empty());
    decoder_ = factory->Create(env_, formats.front());
    ASSERT_TRUE(decoder_);
    Configure();
  }

  void Configure() {
    webrtc::VideoDecoder::Settings settings;
    settings.set_codec_type(webrtc::kVideoCodecH264);
    ASSERT_TRUE(decoder_->Configure(settings));
    ASSERT_EQ(decoder_->RegisterDecodeCompleteCallback(&sink_), kOk);
  }

  int Feed(uint32_t rtp, bool key, std::vector<webrtc::RtpPacketInfo> packets,
           int64_t service_ms = 40) {
    service_ms_ = service_ms;
    const auto data = key ? std::span<const uint8_t>(kKey)
                          : std::span<const uint8_t>(kP);
    webrtc::EncodedImage input;
    input.SetEncodedData(
        webrtc::EncodedImageBuffer::Create(data.data(), data.size()));
    input.SetRtpTimestamp(rtp);
    input.set_frame_type(key ? webrtc::VideoFrameType::kVideoFrameKey
                             : webrtc::VideoFrameType::kVideoFrameDelta);
    input.SetPacketInfos(webrtc::RtpPacketInfos(std::move(packets)));
    return decoder_->Decode(input, /*render_time_ms=*/-1);
  }

  int Push(uint32_t rtp, int64_t at_ms, int64_t service_ms = 40,
           bool key = false) {
    return Feed(rtp, key, {Packet(rtp, at_ms)}, service_ms);
  }

  size_t Count(std::string_view prefix) const {
    return std::count_if(events_.begin(), events_.end(),
                         [prefix](const std::string& event) {
                           return event.starts_with(prefix);
                         });
  }

  webrtc::SimulatedClock clock_{kBaseMs * 1'000};
  const webrtc::Environment env_ = webrtc::CreateEnvironment(&clock_);
  OutputSink sink_;
  std::vector<std::string> events_;
  std::vector<uint32_t> calls_;
  std::optional<uint32_t> output_rtp_;
  int32_t attributed_ = 1;
  int32_t next_result_ = 1;
  int64_t service_ms_ = 0;
  std::unique_ptr<webrtc::VideoDecoder> decoder_;
};

TEST_F(DecodeBacklogTest, FirstImageAndOneOldUpdateSurviveThenRequestOnce) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  EXPECT_EQ(Feed(9000, false, {Packet(9000, 90), Packet(9000, 85)}), kSkip);
  EXPECT_EQ(calls_, (std::vector<uint32_t>{3000, 6000}));
  EXPECT_EQ(sink_.images, calls_);
  EXPECT_EQ(Count("decode_catchup_discard=1 rtp=9000 blocked_us=1200000 "
                  "waiting_at_resume_us=1110000"), 1u);
  EXPECT_EQ(Count("sim_decode_rejected=1"), 0u);
  // M159 next releases a keyframe. Even a slow recovery IDR must not
  // immediately trigger another request for its following two old deltas.
  EXPECT_EQ(Push(12000, 1240, 1200, true), kOk);
  EXPECT_EQ(Push(15000, 1300), kOk);
  EXPECT_EQ(Push(18000, 1340), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 1u);
  // A separate later local stall is recoverable again.
  EXPECT_EQ(Push(21000, 2520, 1200), kOk);
  EXPECT_EQ(Push(24000, 2600), kOk);
  EXPECT_EQ(Push(27000, 2650), kSkip);
  EXPECT_EQ(Count("decode_catchup_discard="), 2u);
}

TEST_F(DecodeBacklogTest, LastStaticUpdateDoesNotNeedAnotherIdr) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 60), kOk);
  EXPECT_EQ(sink_.images, (std::vector<uint32_t>{3000, 6000}));
  clock_.AdvanceTimeMilliseconds(2000);
  EXPECT_EQ(Push(9000, 3240), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, QueuedStartupIdrKeepsTheOriginalStallWindow) {
  // The second IDR in the peer-stage trace was already complete 2 ms into
  // the first decode. Preserve both IDRs and the first old delta.
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 2, 48, true), kOk);
  ASSERT_EQ(Push(9000, 11), kOk);
  EXPECT_EQ(Push(12000, 28), kSkip);
  EXPECT_EQ(calls_, (std::vector<uint32_t>{3000, 6000, 9000}));
  EXPECT_EQ(sink_.images, calls_);
  EXPECT_EQ(Count("decode_catchup_discard=1 rtp=12000 blocked_us=1200000 "
                  "waiting_at_resume_us=1172000"), 1u);
  EXPECT_EQ(Count("sim_decode_rejected="), 0u);
}

TEST_F(DecodeBacklogTest, OnlyTailAfterQueuedIdrIsAlwaysDelivered) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40, 40, true), kOk);
  ASSERT_EQ(Push(9000, 80), kOk);
  clock_.AdvanceTimeMilliseconds(2000);
  EXPECT_EQ(Push(12000, 3280), kOk);
  EXPECT_EQ(sink_.images, (std::vector<uint32_t>{3000, 6000, 9000, 12000}));
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, CannotPairDeltasAcrossQueuedIdr) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  ASSERT_EQ(Push(9000, 80, 40, true), kOk);
  ASSERT_EQ(Push(12000, 120), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
  EXPECT_EQ(Push(15000, 160), kSkip);
  EXPECT_EQ(sink_.images, (std::vector<uint32_t>{3000, 6000, 9000, 12000}));
  EXPECT_EQ(Count("decode_catchup_discard="), 1u);
}

TEST_F(DecodeBacklogTest, FreshIdrCancelsStallEvenIfLaterDeltasArrivedEarly) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  // One late IDR fragment makes this a fresh picture. The following old
  // deltas were waiting for that fragment, not just for local service.
  ASSERT_EQ(Feed(9000, true, {Packet(9000, 80), Packet(9000, 1230)}), kOk);
  ASSERT_EQ(Push(12000, 120), kOk);
  EXPECT_EQ(Push(15000, 160), kOk);
  EXPECT_EQ(sink_.images.size(), 5u);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, QueuedIdrNeedsTheSameStreamAndTrustedOutput) {
  for (int variant = 0; variant < 3; ++variant) {
    ASSERT_EQ(decoder_->Release(), kOk);
    Configure();
    const int64_t now_ms = clock_.TimeInMilliseconds() - kBaseMs;
    ASSERT_EQ(Push(3000, now_ms, 1200, true), kOk);
    const uint32_t idr = variant == 0 ? 2000u : 6000u;
    const uint32_t ssrc = variant == 1 ? 99u : 7u;
    if (variant == 2) attributed_ = 0;
    ASSERT_EQ(Feed(idr, true, {Packet(idr, now_ms + 40, ssrc)}), kOk);
    ASSERT_EQ(Push(9000, now_ms + 80), kOk);
    EXPECT_EQ(Push(12000, now_ms + 120), kOk);
  }
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, AlreadyBufferedFramesOnlyCountTheLocalOverlap) {
  ASSERT_EQ(Push(3000, -1200, 1200, true), kOk);
  ASSERT_EQ(Push(6000, -900), kOk);
  EXPECT_EQ(Push(9000, -600), kSkip);
  EXPECT_EQ(Count("decode_catchup_discard=1 rtp=9000 blocked_us=1200000 "
                  "waiting_at_resume_us=1200000"), 1u);
}

TEST_F(DecodeBacklogTest, NetworkWaitAndSustainedFortyMsServiceDoNotArm) {
  ASSERT_EQ(Push(3000, -1500, 40, true), kOk);
  for (uint32_t i = 2; i <= 50; ++i)
    ASSERT_EQ(Push(3000 * i, -1400 + int64_t{20} * i), kOk);
  EXPECT_EQ(sink_.images.size(), 50u);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, LatestArrivalAndAgeAreMeasuredAtResume) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  // 500 ms old when the stall ended, 540 ms old now. A repair may be
  // present in any position in the packet list.
  EXPECT_EQ(Feed(9000, false, {Packet(9000, 700), Packet(9000, 80)}), kOk);
  EXPECT_EQ(Push(12000, 120), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, UnknownOrUnrelatedPacketTimesCancelTheEvidence) {
  for (auto packets : std::vector<std::vector<webrtc::RtpPacketInfo>>{
           {}, {Packet(9000, 50, 99)},
           {Packet(9000, 60), Packet(9099, 70)},
           {Packet(9000, 60), Packet(9000, 70, 99)},
           {Packet(9000, 60), Packet(9000, 2000)},
           {webrtc::RtpPacketInfo(7, {}, 9000, webrtc::Timestamp::MinusInfinity())}}) {
    ASSERT_EQ(decoder_->Release(), kOk);
    Configure();
    const int64_t now_ms = clock_.TimeInMilliseconds() - kBaseMs;
    for (auto& packet : packets) {
      if (packet.receive_time().IsFinite()) {
        packet.set_receive_time(
            webrtc::Timestamp::Millis(now_ms + packet.receive_time().ms()));
      }
    }
    ASSERT_EQ(Push(3000, now_ms, 1200, true), kOk);
    ASSERT_EQ(Push(6000, now_ms + 40), kOk);
    EXPECT_EQ(Feed(9000, false, std::move(packets)), kOk);
    EXPECT_EQ(Push(12000, now_ms + 120), kOk);
  }
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, UnattributedRenderSlotIsNotSynchronousProof) {
  attributed_ = 0;
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  ASSERT_EQ(Push(9000, 80), kOk);
  // Even a later slow call cannot arm until reconfiguration.
  ASSERT_EQ(Push(12000, 1280, 1200), kOk);
  ASSERT_EQ(Push(15000, 1320), kOk);
  EXPECT_EQ(Push(18000, 1360), kOk);
  EXPECT_EQ(sink_.images.size(), 6u);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
  ASSERT_EQ(decoder_->Release(), kOk);
  Configure();
  ASSERT_EQ(Push(21000, 2560, 1200, true), kOk);
  ASSERT_EQ(Push(24000, 2600), kOk);
  EXPECT_EQ(Push(27000, 2640), kSkip);
}

TEST_F(DecodeBacklogTest, LocalIdsRequireDeviceAttributionAndKeepOriginalRtp) {
  ASSERT_EQ(Push(0, 0, 40, true), kOk);
  attributed_ = 0;
  ASSERT_EQ(Push(3000, 40), kOk);
  next_result_ = 0;
  ASSERT_EQ(Push(6000, 80), kOk);
  output_rtp_ = 6000;
  ASSERT_EQ(Push(9000, 120), kOk);
  attributed_ = -1;
  ASSERT_EQ(Push(12000, 160), kOk);
  ASSERT_EQ(decoder_->Release(), kOk);
  Configure();
  ASSERT_EQ(Push(15000, 200, 40, true), kOk);
  constexpr auto unset = webrtc::VideoFrame::kNotSetId;
  EXPECT_EQ(sink_.images, (std::vector<uint32_t>{0, 3000, 6000, 12000, 15000}));
  EXPECT_EQ(sink_.ids, (std::vector<uint16_t>{1, unset, 2, unset, 3}));
}

TEST_F(DecodeBacklogTest, AsyncOrReorderedOutputKeepsItsTimestampMap) {
  next_result_ = 0;
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 60), kOk);
  ASSERT_EQ(Push(9000, 100), kOk);
  ASSERT_EQ(decoder_->Release(), kOk);
  Configure();
  ASSERT_EQ(Push(12000, 1280, 1200, true), kOk);
  output_rtp_ = 12000;
  ASSERT_EQ(Push(15000, 1340), kOk);
  EXPECT_EQ(Push(18000, 1400), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
  EXPECT_EQ(Count("sim_decode_rejected="), 0u);
}

TEST_F(DecodeBacklogTest, RepeatedTimestampOrNewKeyBreaksThePair) {
  ASSERT_EQ(Push(3000, 0, 1200, true), kOk);
  ASSERT_EQ(Push(6000, 40), kOk);
  EXPECT_EQ(Push(6000, 80), kOk);
  EXPECT_EQ(Push(9000, 120), kOk);
  ASSERT_EQ(Push(12000, 1320, 1200), kOk);
  ASSERT_EQ(Push(15000, 1360), kOk);
  EXPECT_EQ(Push(18000, 1400, 40, true), kOk);
  EXPECT_EQ(Push(21000, 1440), kOk);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

TEST_F(DecodeBacklogTest, RtpTimestampCanWrap) {
  ASSERT_EQ(Push(0xffffe000u, 0, 1200, true), kOk);
  ASSERT_EQ(Push(0xfffff000u, 60), kOk);
  EXPECT_EQ(Push(0, 100), kSkip);
}

TEST_F(DecodeBacklogTest, RealFailureRemainsCountedAndNeverArms) {
  next_result_ = -1;
  EXPECT_EQ(Push(3000, 0, 1200, true), WEBRTC_VIDEO_CODEC_ERROR);
  EXPECT_EQ(Push(6000, 1200, 40, true), kOk);
  EXPECT_EQ(Push(9000, 1240), kOk);
  sink_.status = WEBRTC_VIDEO_CODEC_ERROR;
  EXPECT_EQ(Push(12000, 1280, 1200), WEBRTC_VIDEO_CODEC_ERROR);
  sink_.status = kOk;
  EXPECT_EQ(Push(15000, 1330), kOk);
  EXPECT_EQ(Push(18000, 1370), kOk);
  EXPECT_EQ(Count("sim_decode_rejected=1"), 2u);
  EXPECT_EQ(Count("decode_catchup_discard="), 0u);
}

}  // namespace
}  // namespace peerdesk
