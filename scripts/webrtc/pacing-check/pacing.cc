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
  struct CountingSender : PacingControllerProbing {
    int batches = 0;
    std::vector<std::unique_ptr<RtpPacketToSend>> GeneratePadding(
        DataSize target) override {
      auto packets = PacingControllerProbing::GeneratePadding(target);
      if (!packets.empty()) {
        ++batches;
      }
      return packets;
    }
  };
  CountingSender sender_;
  PacingController pacer_{&clock_, &sender_, active_};

  void Video(bool marker, size_t bytes = 1000) {
    auto packet = video_.BuildNextPacket(bytes);
    packet->SetMarker(marker);
    pacer_.EnqueuePacket(std::move(packet));
    pacer_.ProcessPackets();
  }

  void NextWake() {
    AdvanceTimeUntil(pacer_.NextSendTime());
    pacer_.ProcessPackets();
  }
};

TEST_F(ActiveVideoPaddingTest, OneOrdinaryBatchUntilTheNextFrame) {
  Video(true);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(), TimeDelta::Millis(80));
  NextWake();
  ASSERT_EQ(sender_.batches, 1);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
            PacingController::kPausedProcessInterval);
  clock_.AdvanceTimeMilliseconds(50);
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.batches, 1);
  Video(true);
  NextWake();
  EXPECT_EQ(sender_.batches, 2);
}

TEST_F(ActiveVideoPaddingTest, UnspentWindowExpiresAtTwoHundredMilliseconds) {
  Video(true);
  clock_.AdvanceTimeMicroseconds(199999);
  EXPECT_LE(pacer_.NextSendTime(), clock_.CurrentTime());
  clock_.AdvanceTimeMicroseconds(1);
  EXPECT_GT(pacer_.NextSendTime(), clock_.CurrentTime());
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.batches, 0);
}

TEST_F(ActiveVideoPaddingTest, FragmentsCancelUnspentWindowUntilMarker) {
  Video(true, 100);
  clock_.AdvanceTimeMilliseconds(3);
  Video(false, 100);
  ASSERT_EQ(sender_.packets_sent(), 2);
  EXPECT_GT(pacer_.NextSendTime() - clock_.CurrentTime(), TimeDelta::Millis(200));
  clock_.AdvanceTimeMilliseconds(20);
  Video(true, 100);
  NextWake();
  EXPECT_EQ(sender_.batches, 1);
}

TEST_F(ActiveVideoPaddingTest, EmptyGenerationDoesNotConsumeOpportunity) {
  Video(true);
  sender_.SetCanGeneratePadding(false);
  NextWake();
  EXPECT_EQ(sender_.batches, 0);
  EXPECT_GT(pacer_.NextSendTime(), clock_.CurrentTime());
  sender_.SetCanGeneratePadding(true);
  NextWake();
  EXPECT_EQ(sender_.batches, 1);
}

TEST_F(ActiveVideoPaddingTest, MarkersNeverAccumulateAndBatchCanSpanPackets) {
  pacer_.SetPacerConfig(PacerConfig::Create(
      clock_.CurrentTime(), kTargetRate, kTargetRate));
  Video(true, 100);
  Video(true, 100);
  for (int i = 0; i < 20 && sender_.batches == 0; ++i) {
    NextWake();
  }
  ASSERT_EQ(sender_.packets_sent(), 2);
  ASSERT_EQ(sender_.batches, 1);
  EXPECT_GT(sender_.padding_packets_sent(), 1);
  clock_.AdvanceTimeMilliseconds(25);
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.batches, 1);
}

TEST_F(ActiveVideoPaddingTest, RepairsAudioAndEmptyVideoDoNotStartPadding) {
  pacer_.EnqueuePacket(audio_.BuildNextPacket());
  pacer_.EnqueuePacket(BuildPacket(RtpPacketMediaType::kRetransmission,
                                   kVideoSsrc, 1, 1, 100));
  pacer_.EnqueuePacket(BuildPacket(RtpPacketMediaType::kForwardErrorCorrection,
                                   kVideoSsrc, 2, 1, 100));
  auto empty = video_.BuildNextPacket(0);
  empty->SetMarker(true);
  pacer_.EnqueuePacket(std::move(empty));
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.packets_sent(), 4);
  EXPECT_EQ(pacer_.NextSendTime() - clock_.CurrentTime(),
            PacingController::kPausedProcessInterval);
  AdvanceTimeUntil(pacer_.NextSendTime());
  pacer_.ProcessPackets();
  EXPECT_EQ(sender_.padding_sent(), 0);
}

TEST_F(ActiveVideoPaddingTest, CongestedKeepaliveDoesNotArmPadding) {
  Video(true);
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
