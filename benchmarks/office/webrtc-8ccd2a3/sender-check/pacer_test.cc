// Reuse the pinned upstream fixture in an isolated test-only target.
#include "modules/pacing/pacing_controller_unittest.cc"

namespace webrtc {
namespace {
TEST_F(PacingControllerTest, PeerDeskCongestedFastRepairPreservesVideoDebt) {
  auto trials = CreateTestFieldTrials("WebRTC-Pacer-FastRetransmissions/Enabled/");
  PacingController pacer(&clock_, &callback_, trials);
  pacer.SetPacerConfig(PacerConfig::Create(clock_.CurrentTime(), kTargetRate,
                                           DataRate::Zero()));
  EXPECT_CALL(callback_, SendPadding).Times(0);
  EXPECT_CALL(callback_, SendPacket(kVideoSsrc, 1, ::testing::_, false, false)).Times(1);
  pacer.EnqueuePacket(BuildPacket(RtpPacketMediaType::kVideo, kVideoSsrc, 1, 1, 1000));
  pacer.ProcessPackets();
  const auto before = pacer.CurrentBufferLevel();
  ASSERT_EQ(before, DataSize::Bytes(1000));
  pacer.SetCongested(true);
  pacer.EnqueuePacket(BuildPacket(RtpPacketMediaType::kVideo, kVideoSsrc, 2, 2, 1000));
  EXPECT_CALL(callback_, SendPacket(kVideoSsrc, ::testing::_, ::testing::_, true, false)).Times(2);
  for (uint16_t i = 1; i <= 2; ++i) {
    pacer.EnqueuePacket(BuildPacket(RtpPacketMediaType::kRetransmission,
                                    kVideoSsrc, i, 1, 1000));
    pacer.ProcessPackets();
  }
  EXPECT_EQ(pacer.QueueSizePackets(), 1u);
  pacer.SetCongested(false);
  EXPECT_EQ(pacer.CurrentBufferLevel(), before + DataSize::Bytes(2000));
}
}  // namespace
}  // namespace webrtc
