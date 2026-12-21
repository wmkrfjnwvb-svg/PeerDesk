// Reuse the pinned upstream fixture in an isolated test-only target.
#include "modules/congestion_controller/goog_cc/loss_based_bwe_v2_test.cc"

namespace webrtc {
namespace {

TEST_F(LossBasedBweV2Test, PeerDeskZeroPaddingRecoversWithoutPaddingState) {
  auto trials = ShortObservationConfig("PaddingDuration:0ms");
  LossBasedBweV2 estimator(&trials);
  ASSERT_TRUE(estimator.IsEnabled());
  estimator.SetBandwidthEstimate(DataRate::KilobitsPerSec(2500));
  estimator.UpdateBandwidthEstimate(
      CreatePacketResultsWith50pPacketLossRate(Timestamp::Zero()),
      DataRate::PlusInfinity(), false);
  ASSERT_EQ(estimator.GetLossBasedResult().state, LossBasedState::kDecreasing);
  for (int i = 1; i <= 100; ++i) {
    estimator.UpdateBandwidthEstimate(
        CreatePacketResultsWithReceivedPackets(Timestamp::Zero() +
                                                kObservationDurationLowerBound * i),
        DataRate::PlusInfinity(), false);
    const auto state = estimator.GetLossBasedResult().state;
    ASSERT_NE(state, LossBasedState::kIncreaseUsingPadding);
    if (state == LossBasedState::kIncreasing)
      return;
  }
  FAIL() << "No unpadded growth after loss";
}

TEST_F(LossBasedBweV2Test, PeerDeskOnlyPaddingDurationStillEnablesEstimator) {
  auto trials = CreateTestFieldTrials("WebRTC-Bwe-LossBasedBweV2/PaddingDuration:0ms/");
  LossBasedBweV2 estimator(&trials);
  EXPECT_TRUE(estimator.IsEnabled());
}
}  // namespace
}  // namespace webrtc
