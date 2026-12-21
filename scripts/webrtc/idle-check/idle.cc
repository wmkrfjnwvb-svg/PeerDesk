// Exercise the exact receive-side policy from the staged M159 source.
// This tests timeout decisions only. It cannot establish pixel visibility.
#include <cstdint>
#include <optional>

#include "api/units/timestamp.h"
#include "test/gtest.h"
#include "video/video_receive_stream2.h"

namespace webrtc::internal {
namespace {

using Decision = VerifiedDesktopIdle::Decision;

class VerifiedDesktopIdleTest : public ::testing::Test {
 protected:
  void Picture(uint32_t stamp) {
    state_.Complete(stamp);
    // The renderer callback can run synchronously inside Decode().
    state_.Delivered(stamp, Timestamp::Millis(105));
    state_.Decoded(stamp, true);
  }

  Decision Timeout() {
    return state_.Check(now_, recovering_, latest_, packet_, sr_, local_);
  }

  VerifiedDesktopIdle state_;
  Timestamp now_ = Timestamp::Millis(3100);
  Timestamp packet_ = Timestamp::Millis(100);
  bool recovering_ = false;
  std::optional<uint32_t> latest_ = 9000;
  VerifiedDesktopIdle::Counts local_{46, 45810};
  VerifiedDesktopIdle::Report sr_{Timestamp::Millis(2120), 17, local_};
};

TEST_F(VerifiedDesktopIdleTest, WaitForActualRendererCallback) {
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Complete(9000);
  state_.Decoded(9000, true);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(6000, Timestamp::Millis(105));
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(9000, Timestamp::Millis(106));
  EXPECT_EQ(Timeout(), Decision::kIdle);
}

TEST_F(VerifiedDesktopIdleTest, RecoveryAndDecodeFailureAlwaysUseNativePolicy) {
  Picture(9000);
  recovering_ = true;
  EXPECT_EQ(Timeout(), Decision::kDefault);
  recovering_ = false;
  state_.Decoded(9000, false);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(9000, Timestamp::Millis(107));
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
  state_.Decoded(12000, true);
  EXPECT_EQ(Timeout(), Decision::kDefault);
  state_.Delivered(12000, Timestamp::Millis(2100));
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
  state_.Delivered(9000, sr_.arrival);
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

}  // namespace
}  // namespace webrtc::internal
