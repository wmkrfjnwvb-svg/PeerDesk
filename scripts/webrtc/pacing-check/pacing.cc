// Use the same simulated clock and packet sender as the pinned M159 tests.
#include "modules/pacing/pacing_controller_unittest.cc"

namespace webrtc {
namespace {

class ActiveVideoPaddingTest : public PacingControllerTest {
 protected:
  ActiveVideoPaddingTest() {
    pacer_.SetPacerConfig(PacerConfig::Create(
        clock_.CurrentTime(), kTargetRate, DataRate::KilobitsPerSec(100)));
  }

  const FieldTrials active_ =
      CreateTestFieldTrials("PeerDesk-ActiveVideoPadding/Enabled/");
  PacingControllerProbing sender_;
  PacingController pacer_{&clock_, &sender_, active_};
};

TEST_F(ActiveVideoPaddingTest, VideoRenewsPaddingThenQuietStopsBothWakeAndSend) {
  // Each 1000-byte packet covers 80 ms at the native screencast floor.
  for (int i = 0; i < 5; ++i) {
    pacer_.EnqueuePacket(video_.BuildNextPacket());
    pacer_.ProcessPackets();
    ASSERT_EQ(sender_.packets_sent(), i + 1);
    ASSERT_EQ(pacer_.NextSendTime(), clock_.CurrentTime() + TimeDelta::Millis(80));
    AdvanceTimeUntil(pacer_.NextSendTime());
  }
  pacer_.ProcessPackets();
  const int active_padding = sender_.padding_sent();
  ASSERT_GT(active_padding, 0);

  // The pending ordinary wake is already due when the scheduler wakes late.
  clock_.AdvanceTimeMilliseconds(119);
  EXPECT_LE(pacer_.NextSendTime(), clock_.CurrentTime());
  clock_.AdvanceTimeMilliseconds(1);
  EXPECT_GT(pacer_.NextSendTime(), clock_.CurrentTime());
  for (int i = 0; i < 9; ++i) {
    AdvanceTimeUntil(pacer_.NextSendTime());
    pacer_.ProcessPackets();
    ASSERT_EQ(sender_.padding_sent(), active_padding);
    ASSERT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
              PacingController::kPausedProcessInterval);
  }

  // No credit from four seconds of idle time. Resume on the next real frame.
  clock_.AdvanceTimeMilliseconds(25);
  pacer_.EnqueuePacket(video_.BuildNextPacket());
  ASSERT_EQ(pacer_.NextSendTime(), clock_.CurrentTime());
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.packets_sent(), 6);
  EXPECT_EQ(sender_.padding_sent(), active_padding);
  EXPECT_EQ(pacer_.NextSendTime(), clock_.CurrentTime() + TimeDelta::Millis(80));
  AdvanceTimeUntil(pacer_.NextSendTime());
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.padding_sent(), 2 * active_padding);
}

TEST_F(ActiveVideoPaddingTest, RepairsAudioAndEmptyVideoDoNotStartPadding) {
  pacer_.EnqueuePacket(audio_.BuildNextPacket());
  pacer_.EnqueuePacket(BuildPacket(RtpPacketMediaType::kRetransmission,
                                   kVideoSsrc, 1, 1, 100));
  pacer_.EnqueuePacket(BuildPacket(RtpPacketMediaType::kForwardErrorCorrection,
                                   kVideoSsrc, 2, 1, 100));
  pacer_.EnqueuePacket(video_.BuildNextPacket(0));
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.packets_sent(), 4);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
            PacingController::kPausedProcessInterval);
  AdvanceTimeUntil(pacer_.NextSendTime());
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.padding_sent(), 0);
}

TEST_F(ActiveVideoPaddingTest, CongestedKeepaliveDoesNotArmPadding) {
  pacer_.EnqueuePacket(video_.BuildNextPacket());
  pacer_.ProcessPackets();
  pacer_.SetCongested(true);
  pacer_.EnqueuePacket(video_.BuildNextPacket());
  clock_.AdvanceTimeMilliseconds(499);
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.padding_sent(), 0);
  clock_.AdvanceTimeMilliseconds(1);
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.padding_sent(), 1);
  EXPECT_EQ(sender_.packets_sent(), 1);
  EXPECT_EQ(pacer_.QueueSizePackets(), 1u);
  pacer_.RemovePacketsForSsrc(kVideoSsrc);
  pacer_.SetCongested(false);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
            PacingController::kPausedProcessInterval);
}

TEST_F(ActiveVideoPaddingTest, ExplicitProbeWorksBeforeFirstVideo) {
  pacer_.SetAllowProbeWithoutMediaPacket(true);
  std::vector<ProbeClusterConfig> probes = {
      {.at_time = clock_.CurrentTime(),
       .target_data_rate = kFirstClusterRate,
       .target_duration = TimeDelta::Millis(15),
       .target_probe_count = 5,
       .id = 7}};
  pacer_.CreateProbeClusters(probes);
  for (int i = 0; i < 20 && pacer_.IsProbing(); ++i) {
    AdvanceTimeUntil(pacer_.NextSendTime());
    pacer_.ProcessPackets();
  }
  EXPECT_FALSE(pacer_.IsProbing());
  EXPECT_GT(sender_.padding_packets_sent(), 5);
  EXPECT_EQ(sender_.last_pacing_info().probe_cluster_id, 7);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
            PacingController::kPausedProcessInterval);
}

}  // namespace
}  // namespace webrtc
