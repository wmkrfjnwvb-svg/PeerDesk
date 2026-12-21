#include "modules/congestion_controller/goog_cc/goog_cc_network_control.h"

#include "api/units/data_rate.h"
#include "api/units/time_delta.h"
#include "api/units/timestamp.h"
#include "modules/congestion_controller/goog_cc/loss_based_bwe_v2.h"
#include "modules/congestion_controller/goog_cc/trendline_estimator.h"
#include "test/create_test_field_trials.h"
#include "test/gtest.h"

namespace webrtc {
namespace {
constexpr auto kRecovery = LossBasedState::kIncreaseUsingPadding;
constexpr auto kBase = DataRate::KilobitsPerSec(120);
constexpr auto kTarget = DataRate::KilobitsPerSec(1000);
constexpr auto kBound = DataRate::KilobitsPerSec(800);
constexpr auto kLow = TimeDelta::Millis(100);
constexpr auto kHigh = TimeDelta::Millis(150);
constexpr auto kStart = Timestamp::Millis(2000);

TEST(DesktopPaddingRttTest, PinnedTrendlineParserHonorsTenSamples) {
  const TrendlineEstimatorSettings stock{CreateTestFieldTrials()};
  const TrendlineEstimatorSettings shorter(CreateTestFieldTrials(
      "WebRTC-Bwe-TrendlineEstimatorSettings/window_size:10/"));
  EXPECT_EQ(stock.window_size, 20u);
  EXPECT_EQ(shorter.window_size, 10u);
  EXPECT_EQ(shorter.enable_sort, stock.enable_sort);
  EXPECT_EQ(shorter.enable_cap, stock.enable_cap);
}

TEST(DesktopPaddingRttTest, OnlyExtraRecoveryPaddingChanges) {
  DesktopPaddingRtt rtt;
  EXPECT_EQ(rtt.Rate(kRecovery, kBase, kTarget, kBound), kBound);
  EXPECT_EQ(rtt.Rate(LossBasedState::kIncreasing, kBase, kTarget, kBound), kBase);
  EXPECT_EQ(rtt.Rate(kRecovery, kBound, kBase, kTarget), kBound);
  EXPECT_FALSE(rtt.Observe(kStart, kLow));
  EXPECT_TRUE(rtt.Observe(kStart + kLow, kHigh));
  EXPECT_EQ(rtt.Rate(kRecovery, kBase, kTarget, kBound), kBase);
  EXPECT_EQ(rtt.Rate(kRecovery, kBound, kTarget, kBase), kBase);
  EXPECT_EQ(rtt.Rate(kRecovery, DataRate::Zero(), kTarget, kBound), DataRate::Zero());
  EXPECT_EQ(rtt.Rate(LossBasedState::kIncreasing, kBase, kTarget, kBound), kBase);
}

TEST(DesktopPaddingRttTest, ExactFrameBoundaryAndRenewal) {
  DesktopPaddingRtt rtt;
  EXPECT_FALSE(rtt.Observe(kStart, kLow));
  EXPECT_FALSE(rtt.Observe(kStart + kLow, kLow + TimeDelta::Micros(33333)));
  EXPECT_TRUE(rtt.Observe(kStart + kLow * 2, kLow + TimeDelta::Micros(33334)));
  EXPECT_FALSE(rtt.Observe(kStart + kLow * 3, kHigh));
  const Timestamp expiry = kStart + kLow * 3 + kHigh;
  EXPECT_FALSE(rtt.Observe(expiry - TimeDelta::Micros(1), kLow));
  EXPECT_TRUE(rtt.paused());
  EXPECT_TRUE(rtt.Observe(expiry, kLow));
  EXPECT_EQ(rtt.Rate(kRecovery, kBase, kTarget, kBound), kBound);
}

TEST(DesktopPaddingRttTest, RejectMissingAndOutOfOrderReports) {
  DesktopPaddingRtt rtt;
  EXPECT_FALSE(rtt.Observe(kStart, TimeDelta::Zero()));
  EXPECT_FALSE(rtt.Observe(kStart, TimeDelta::Micros(-1)));
  EXPECT_FALSE(rtt.Observe(kStart, kLow));
  EXPECT_FALSE(rtt.Observe(kStart - kLow, kHigh));
  EXPECT_TRUE(rtt.Observe(kStart + kLow, kHigh));
  EXPECT_FALSE(rtt.Observe(kStart + kHigh * 3, TimeDelta::MinusInfinity()));
  EXPECT_FALSE(rtt.Observe(Timestamp::PlusInfinity(), kLow));
  EXPECT_TRUE(rtt.paused());
}

TEST(DesktopPaddingRttTest, RollingFloorAndRouteChange) {
  DesktopPaddingRtt rtt;
  EXPECT_FALSE(rtt.Observe(kStart, kLow));
  EXPECT_TRUE(rtt.Observe(kStart + kHigh, kHigh));
  for (int i = 2; i <= 31; ++i)
    EXPECT_FALSE(rtt.Observe(kStart + kHigh * i, kHigh));
  EXPECT_TRUE(rtt.Observe(kStart + kHigh * 32, kHigh));
  EXPECT_FALSE(rtt.paused());
  EXPECT_TRUE(rtt.Observe(kStart + kHigh * 33, kHigh * 2));
  EXPECT_TRUE(rtt.Reset());
  EXPECT_FALSE(rtt.paused());
  EXPECT_FALSE(rtt.Observe(kStart, kHigh * 3));
  EXPECT_FALSE(rtt.Reset());
}
}  // namespace
}  // namespace webrtc
