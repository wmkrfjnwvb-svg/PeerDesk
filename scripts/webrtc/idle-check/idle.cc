// Exercise the sender report inputs and receive policy in the staged M159.
// Timeout decisions alone cannot establish pixel visibility.
#include <cstdint>
#include <optional>

#include "api/units/timestamp.h"
#include "modules/rtp_rtcp/include/receive_statistics.h"
#include "modules/rtp_rtcp/include/rtp_rtcp_defines.h"
#include "modules/rtp_rtcp/source/rtp_rtcp_impl2.h"
#include "modules/rtp_rtcp/source/rtp_rtcp_interface.h"
#include "system_wrappers/include/clock.h"
#include "test/create_test_environment.h"
#include "test/gtest.h"
#include "test/mock_transport.h"
#include "test/run_loop.h"
#include "video/video_receive_stream2.h"

namespace webrtc::internal {
namespace {

using Decision = VerifiedDesktopIdle::Decision;

class VerifiedDesktopIdleTest : public ::testing::Test {
 protected:
  void Picture(uint32_t stamp) {
    state_.Complete(stamp);
    // The renderer callback can run synchronously inside Decode().
    state_.Delivered(stamp, Timestamp::Millis(105), 1);
    state_.Decoded(stamp, true, false);
  }

  Decision Timeout() {
    return state_.Check(now_, recovering_, latest_, packet_, sr_, local_);
  }

  void ReportAt(int64_t now_ms) {
    now_ = Timestamp::Millis(now_ms);
    sr_.arrival = Timestamp::Millis(now_ms - 200);
    ++sr_.remote_ntp;
  }

  void MissingTail() {
    Picture(*latest_);
    ASSERT_EQ(Timeout(), Decision::kIdle);
    ReportAt(6100);
    ++sr_.sent.packets;
    sr_.sent.payload_bytes += 850;
    ASSERT_EQ(Timeout(), Decision::kMissing);
    state_.Requested(now_);
  }

  VerifiedDesktopIdle state_;
  Timestamp now_ = Timestamp::Millis(3100);
  Timestamp packet_ = Timestamp::Millis(100);
  bool recovering_ = false;
  std::optional<uint32_t> latest_ = 9000;
  VerifiedDesktopIdle::Counts local_{46, 45810};
  VerifiedDesktopIdle::Report sr_{Timestamp::Millis(2120), 17, local_, true};
};

TEST_F(VerifiedDesktopIdleTest, WaitForActualRendererCallback) {
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Complete(9000);
  state_.Decoded(9000, true, false);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(6000, Timestamp::Millis(105), 1);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(9000, Timestamp::Millis(106), 1);
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, RecoveryAndDecodeFailureAlwaysUseNativePolicy) {
  Picture(9000);
  recovering_ = true;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  recovering_ = false;
  state_.Decoded(9000, false, false);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(9000, Timestamp::Millis(107), 1);
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, IncompleteOrUndeliveredTailKeepsPli) {
  Picture(9000);
  latest_.reset();
  EXPECT_EQ(Timeout(), Decision::kDefault);
  latest_ = 12000;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Complete(12000);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Decoded(12000, true, false);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(12000, Timestamp::Millis(2100), 1);
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, TimestampZeroIsARealFrameAfterWrap) {
  latest_ = 0;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  Picture(0);
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, NeedFreshReportAfterBothDeliveryAndMedia) {
  Picture(9000);
  sr_.remote_ntp = 0;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.remote_ntp = 17;
  sr_.arrival = Timestamp::Millis(1099);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.arrival = Timestamp::Millis(3101);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.arrival = Timestamp::Millis(2200);
  packet_ = sr_.arrival;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  packet_ = Timestamp::Millis(110);
  state_.Delivered(9000, sr_.arrival, 1);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.arrival = Timestamp::Millis(2201);
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, BothAbsoluteTotalsMustMatch) {
  Picture(9000);
  --local_.packets;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ++local_.packets;
  --local_.payload_bytes;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ++local_.payload_bytes;
  local_.payload_bytes += uint64_t{1} << 32;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  local_ = sr_.sent;
  local_.packets += uint64_t{1} << 32;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  local_ = {0, 0};
  sr_.sent = local_;
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, EntirePictureLostAfterTheLastMatchingReport) {
  Picture(9000);
  ASSERT_EQ(Timeout(), Decision::kIdle);
  now_ = Timestamp::Millis(6100);
  sr_.arrival = Timestamp::Millis(5900);
  sr_.remote_ntp = 18;
  EXPECT_EQ(Timeout(), Decision::kIdle);
  now_ = Timestamp::Millis(9100);
  sr_.arrival = Timestamp::Millis(8900);
  ++sr_.sent.packets;
  sr_.sent.payload_bytes += 850;
  // An old report cannot trigger a request on an inactive stream.
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ++sr_.remote_ntp;
  EXPECT_EQ(Timeout(), Decision::kMissing);
  ++sr_.remote_ntp;
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, PaddingAloneCannotWakeAnInactiveStream) {
  Picture(9000);
  ASSERT_EQ(Timeout(), Decision::kIdle);
  now_ = Timestamp::Millis(6100);
  sr_.arrival = Timestamp::Millis(5900);
  ++sr_.remote_ntp;
  ++sr_.sent.packets;
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, ANewPictureInvalidatesPriorIdleProof) {
  Picture(9000);
  ASSERT_EQ(Timeout(), Decision::kIdle);
  Picture(12000);
  latest_ = 12000;
  ++sr_.remote_ntp;
  ++sr_.sent.packets;
  sr_.sent.payload_bytes += 499;
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, UnknownHardwareOutputCannotProveIdle) {
  Picture(9000);
  state_.Delivered(9000, Timestamp::Millis(120), 0);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(9000, Timestamp::Millis(130), 5);
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, NoProofForUnknownOrCombinedReportScope) {
  Picture(9000);
  sr_.media_ssrc_known = false;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.media_ssrc_known = true;
  sr_.sent.packets += 43;
  sr_.sent.payload_bytes += 43000;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ReportAt(6100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, ReversePliLossThenLostIdrRetriesAreBounded) {
  MissingTail();
  // The reverse PLI was lost. SR packets and octets remain unchanged.
  ReportAt(9099);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ReportAt(9100);
  EXPECT_EQ(Timeout(), Decision::kMissing);
  state_.Requested(now_);
  // The entire response was lost. A subsequent SR counts the missing IDR.
  ReportAt(12100);
  sr_.sent.packets += 7;
  sr_.sent.payload_bytes += 6432;
  EXPECT_EQ(Timeout(), Decision::kMissing);
  state_.Requested(now_);
  ReportAt(15100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ReportAt(18100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, RecoveryNeedsFreshSrAndRespectsNativeRequest) {
  MissingTail();
  now_ = Timestamp::Millis(9100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  sr_.arrival = Timestamp::Millis(9000);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Requested(now_);
  ReportAt(10100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  ReportAt(12100);
  EXPECT_EQ(Timeout(), Decision::kMissing);
}

TEST_F(VerifiedDesktopIdleTest, TrustedKeyDeliveredBeforeDecodeReturnRecovers) {
  MissingTail();
  state_.Complete(12000);
  state_.Delivered(12000, Timestamp::Millis(6380), 3);
  state_.Decoded(12000, true, true);
  ReportAt(9100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, DecodeBeforeTrustedDeliveryRecoversAcrossWrap) {
  latest_ = 0xfffffff0u;
  MissingTail();
  state_.Complete(0);
  state_.Decoded(0, true, true);
  state_.Delivered(0, Timestamp::Millis(6380), 3);
  ReportAt(9100);
  EXPECT_EQ(Timeout(), Decision::kDefault);
}

TEST_F(VerifiedDesktopIdleTest, UnknownOrMismatchedRenderCannotEndRecovery) {
  MissingTail();
  state_.Complete(12000);
  state_.Decoded(12000, true, true);
  state_.Delivered(12000, Timestamp::Millis(6380), 0);
  ReportAt(9100);
  EXPECT_EQ(Timeout(), Decision::kMissing);
  state_.Requested(now_);
  state_.Complete(15000);
  state_.Decoded(15000, true, true);
  state_.Delivered(12000, Timestamp::Millis(9400), 2);
  ReportAt(12100);
  EXPECT_EQ(Timeout(), Decision::kMissing);
}

TEST_F(VerifiedDesktopIdleTest, DeltasFailedKeyAndOldIdrCannotEndRecovery) {
  MissingTail();
  state_.Complete(12000);
  state_.Decoded(12000, true, false);
  state_.Delivered(12000, Timestamp::Millis(6200), 2);
  state_.Complete(15000);
  state_.Delivered(15000, Timestamp::Millis(6300), 3);
  state_.Decoded(15000, false, true);
  state_.Complete(9000);
  state_.Decoded(9000, true, true);
  state_.Delivered(9000, Timestamp::Millis(6400), 4);
  ReportAt(9100);
  EXPECT_EQ(Timeout(), Decision::kMissing);
}

class SsrcCounters final : public StreamDataCountersCallback {
 public:
  StreamDataCounters GetDataCounters(uint32_t ssrc) const override {
    EXPECT_TRUE(ssrc == 7 || ssrc == 8);
    StreamDataCounters result;
    result.transmitted.packets = ssrc == 7 ? 3 : rtx;
    result.transmitted.payload_bytes = ssrc == 7 ? 2800 : 1000 * rtx;
    return result;
  }
  void DataCountersUpdated(const StreamDataCounters&, uint32_t) override {
    ADD_FAILURE() << "Forming a report must not mutate RTP counters";
  }
  uint32_t rtx = 43;
};

TEST_F(VerifiedDesktopIdleTest, NativeReportSeparatesRtxPayloadPadding) {
  test::RunLoop main_thread;
  SimulatedClock clock(1335900000);
  MockTransport transport;
  SsrcCounters counters;
  auto received = ReceiveStatistics::Create(&clock);
  RtpRtcpInterface::Configuration config;
  config.local_media_ssrc = 7;
  config.rtx_send_ssrc = 8;
  config.rtp_stats_callback = &counters;
  config.receive_statistics = received.get();
  config.outgoing_transport = &transport;
  const auto standard = CreateTestEnvironment({.time = &clock});
  const auto scoped = CreateTestEnvironment(
      {.field_trials = "PeerDesk-MediaSsrcSenderReport/Enabled/",
       .time = &clock});
  auto base = ModuleRtpRtcpImpl2::CreateSendModule(standard, config);
  auto trial = ModuleRtpRtcpImpl2::CreateSendModule(scoped, config);
  Picture(9000);
  local_ = {3, 2800};
  for (uint32_t rtx : {43u, 84u}) {
    counters.rtx = rtx;
    const auto aggregate = base->GetFeedbackState();
    const auto primary = trial->GetFeedbackState();
    EXPECT_EQ(aggregate.packets_sent, 3u + rtx);
    EXPECT_EQ(aggregate.media_bytes_sent, 2800u + 1000u * rtx);
    EXPECT_EQ(primary.packets_sent, 3u);
    EXPECT_EQ(primary.media_bytes_sent, 2800u);
    EXPECT_EQ(primary.send_bitrate, aggregate.send_bitrate);
    EXPECT_EQ(counters.GetDataCounters(8).transmitted.packets, rtx);
    sr_.sent = {primary.packets_sent, primary.media_bytes_sent};
    EXPECT_EQ(Timeout(), Decision::kIdle);
    ReportAt(6100);
  }
}

}  // namespace
}  // namespace webrtc::internal
