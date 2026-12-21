// Exercise the actual M159 receive path after RTX has restored the media OSN.
// No peer connection, packet loss generator, clock or decoder is involved.
#include <cstddef>
#include <cstdint>
#include <memory>
#include <span>
#include <utility>
#include <vector>

#include "api/numerics/sequence_number_unwrapper.h"
#include "api/video/video_frame_type.h"
#include "modules/rtp_rtcp/source/video_rtp_depacketizer_h264.h"
#include "modules/video_coding/h26x_packet_buffer.h"
#include "rtc_base/copy_on_write_buffer.h"
#include "test/gtest.h"

namespace webrtc {
namespace {

// SPS/PPS and IDR prefix from PeerDesk's 64x64-I-P-B-P-high.h264. Only the
// slice headers are needed for depacketization, not decodable pixel data.
constexpr uint8_t kSps[] = {0x67, 0x64, 0x00, 0x14, 0xac, 0xe4, 0x10,
                            0x9b, 0x01, 0x6a, 0x0c, 0x0c, 0x0d, 0x4a,
                            0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00,
                            0x03, 0x00, 0x79, 0x1e, 0x28, 0x52, 0x24};
constexpr uint8_t kPps[] = {0x68, 0xeb, 0xec, 0xb2, 0x2c};
constexpr uint8_t kIdr[] = {0x65, 0x88, 0x84, 0x00, 0x67, 0xff};
constexpr uint8_t kDelta[] = {0x41, 0xe0, 0x10};
constexpr auto kKeyFrame = VideoFrameType::kVideoFrameKey;
constexpr auto kDeltaFrame = VideoFrameType::kVideoFrameDelta;
using Result = H26xPacketBuffer::InsertResult;

std::vector<uint8_t> StapIdr(bool include_idr = true) {
  std::vector<uint8_t> payload{0x78};
  for (auto nal : {std::span<const uint8_t>(kSps),
                   std::span<const uint8_t>(kPps),
                   std::span<const uint8_t>(kIdr)}) {
    if (!include_idr && nal.front() == kIdr[0]) continue;
    payload.push_back(0);
    payload.push_back(static_cast<uint8_t>(nal.size()));
    payload.insert(payload.end(), nal.begin(), nal.end());
  }
  return payload;
}

void ExpectEmpty(const Result& result) {
  EXPECT_FALSE(result.buffer_cleared);
  EXPECT_TRUE(result.packets.empty());
}

void ExpectFrame(const Result& result,
                 int64_t first,
                 uint32_t timestamp,
                 VideoFrameType type,
                 size_t count = 1) {
  EXPECT_FALSE(result.buffer_cleared);
  ASSERT_EQ(result.packets.size(), count);
  for (size_t i = 0; i < count; ++i) {
    const auto& packet = result.packets[i];
    ASSERT_TRUE(packet);
    EXPECT_EQ(packet->sequence_number, first + static_cast<int64_t>(i));
    EXPECT_EQ(packet->timestamp, timestamp);
    EXPECT_EQ(packet->is_first_packet_in_frame(), i == 0);
    EXPECT_EQ(packet->is_last_packet_in_frame(), i + 1 == count);
    EXPECT_FALSE(packet->video_payload.empty());
  }
  EXPECT_EQ(result.packets.front()->video_header.frame_type, type);
}

class DuplicatePacketTest : public ::testing::Test {
 protected:
  Result Push(uint16_t osn,
              uint32_t timestamp,
              std::span<const uint8_t> payload,
              bool marker = true) {
    auto parsed = depacketizer_.Parse(CopyOnWriteBuffer(payload));
    if (!parsed) {
      ADD_FAILURE() << "H.264 payload rejected at media sequence " << osn;
      return {};
    }
    auto packet = std::make_unique<H26xPacketBuffer::Packet>();
    packet->sequence_number = sequence_.Unwrap(osn);
    packet->timestamp = timestamp;
    packet->marker_bit = marker;
    packet->video_header = std::move(parsed->video_header);
    packet->video_header.is_last_packet_in_frame |= marker;
    packet->video_payload = std::move(parsed->video_payload);
    return buffer_.InsertPacket(std::move(packet));
  }

  const std::vector<uint8_t> idr_ = StapIdr();
  RtpSequenceNumberUnwrapper sequence_;
  VideoRtpDepacketizerH264 depacketizer_;
  H26xPacketBuffer buffer_{/*h264_idr_only_keyframes_allowed=*/false};
};

// Match the sequence numbers of the failing office capture. The original
// wire log records lengths, not NALs. Exercise one valid packetization with
// fragmented slices and an in-band STAP-A carrying both parameter sets.
constexpr uint8_t kFuFirst[] = {0x7c, 0x85, 0x88, 0x84, 0x00, 0x67};
constexpr uint8_t kFuNext[] = {0x7c, 0x05, 0x56, 0x12};
constexpr uint8_t kFuLast[] = {0x7c, 0x45, 0xff};

TEST_F(DuplicatePacketTest, LateStapRestoresWholeFragmentedIdr) {
  ExpectFrame(Push(2402, 3000, idr_), 2402, 3000, kKeyFrame);
  ExpectEmpty(Push(2404, 6000, kFuFirst, false));
  for (uint16_t seq = 2405; seq < 2413; ++seq)
    ExpectEmpty(Push(seq, 6000, kFuNext, false));
  ExpectEmpty(Push(2413, 6000, kFuLast));
  ExpectFrame(Push(2403, 6000, StapIdr(false), false), 2403, 6000, kKeyFrame, 11);
  ExpectEmpty(Push(2403, 6000, StapIdr(false), false));
  ExpectFrame(Push(2414, 9000, kDelta), 2414, 9000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, PreviousModeReleasesOrphanUsingCachedParameters) {
  buffer_.SetH264IdrOnlyKeyframesAllowed(true);
  ExpectFrame(Push(2402, 3000, idr_), 2402, 3000, kKeyFrame);
  ExpectEmpty(Push(2404, 6000, kFuFirst, false));
  ExpectFrame(Push(2405, 6000, kFuLast), 2404, 6000, kKeyFrame, 2);
}

TEST_F(DuplicatePacketTest, WholeKeyframeDoesNotWaitForPreviousPicture) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectEmpty(Push(101, 6000, kDelta, false));
  // The missing packet 102 belongs to the older picture.
  ExpectEmpty(Push(103, 9000, StapIdr(false), false));
  ExpectEmpty(Push(104, 9000, kFuFirst, false));
  ExpectFrame(Push(105, 9000, kFuLast), 103, 9000, kKeyFrame, 3);
}

TEST_F(DuplicatePacketTest, WholeKeyframeReplacesUnrecoverablePrefix) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectEmpty(Push(102, 6000, kFuFirst, false));
  ExpectEmpty(Push(103, 6000, kFuLast));
  ExpectFrame(Push(104, 9000, idr_), 104, 9000, kKeyFrame);
  ExpectFrame(Push(105, 12000, kDelta), 105, 12000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, ParameterSetsRecoveredAcrossSequenceWrap) {
  ExpectFrame(Push(65534, 3000, idr_), 65534, 3000, kKeyFrame);
  ExpectEmpty(Push(0, 6000, kFuFirst, false));
  ExpectEmpty(Push(1, 6000, kFuLast));
  ExpectFrame(Push(65535, 6000, StapIdr(false), false), 65535, 6000, kKeyFrame, 3);
  ExpectFrame(Push(2, 9000, kDelta), 65538, 9000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, NoReplayControl) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(101, 6000, kDelta), 101, 6000, kDeltaFrame);
  ExpectFrame(Push(102, 9000, kDelta), 102, 9000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, ReplayedStapCannotEvictTheActiveSequence) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(101, 6000, kDelta), 101, 6000, kDeltaFrame);
  // Exceed all five M159 continuity slots. Keep both assertions observable
  // on a failing build: duplicate output AND loss of the following P frame.
  size_t duplicates_emitted = 0;
  for (int i = 0; i < 8; ++i) {
    auto result = Push(100, 3000, idr_);
    EXPECT_FALSE(result.buffer_cleared);
    duplicates_emitted += result.packets.size();
  }
  EXPECT_EQ(duplicates_emitted, 0u);
  ExpectFrame(Push(102, 9000, kDelta), 102, 9000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, OutOfOrderMultiPacketIdrCompletesOnce) {
  ExpectEmpty(Push(42, 3000, kIdr));
  ExpectEmpty(Push(42, 3000, kIdr));
  ExpectEmpty(Push(40, 3000, kSps, false));
  ExpectEmpty(Push(40, 3000, kSps, false));
  ExpectFrame(Push(41, 3000, kPps, false), 40, 3000, kKeyFrame, 3);
  ExpectEmpty(Push(40, 3000, kSps, false));
  ExpectEmpty(Push(41, 3000, kPps, false));
  ExpectEmpty(Push(42, 3000, kIdr));
  ExpectFrame(Push(43, 6000, kDelta), 43, 6000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, EarlierMissingDeltaReleasesBothInOrder) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectEmpty(Push(102, 9000, kDelta));
  ExpectEmpty(Push(102, 9000, kDelta));
  const auto result = Push(101, 6000, kDelta);
  EXPECT_FALSE(result.buffer_cleared);
  ASSERT_EQ(result.packets.size(), 2u);
  for (size_t i = 0; i < 2; ++i) {
    const auto& packet = result.packets[i];
    ASSERT_TRUE(packet);
    EXPECT_EQ(packet->sequence_number, 101 + static_cast<int64_t>(i));
    EXPECT_EQ(packet->timestamp, i == 0 ? 6000u : 9000u);
    EXPECT_TRUE(packet->is_first_packet_in_frame());
    EXPECT_TRUE(packet->is_last_packet_in_frame());
    EXPECT_EQ(packet->video_header.frame_type, kDeltaFrame);
  }
}

TEST_F(DuplicatePacketTest, PaddingBridgesMediaSequenceWithoutAFrame) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectEmpty(buffer_.InsertPadding(101));
  ExpectFrame(Push(102, 6000, kDelta), 102, 6000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, SequenceWrapAndLatePreWrapReplay) {
  ExpectFrame(Push(65534, 3000, idr_), 65534, 3000, kKeyFrame);
  ExpectFrame(Push(65535, 6000, kDelta), 65535, 6000, kDeltaFrame);
  ExpectFrame(Push(0, 9000, kDelta), 65536, 9000, kDeltaFrame);
  ExpectEmpty(Push(65534, 3000, idr_));
  ExpectFrame(Push(1, 12000, kDelta), 65537, 12000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, NewIdrAfterGapCanReuseBufferSlot) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(101, 6000, kDelta), 101, 6000, kDeltaFrame);
  // Same 2048-slot ring position, different unwrapped OSN and timestamp.
  ExpectFrame(Push(2148, 30000, idr_), 2148, 30000, kKeyFrame);
  ExpectFrame(Push(2149, 33000, kDelta), 2149, 33000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, PayloadPaddingAtMaximumHistoryDistance) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  for (uint16_t i = 1; i <= 8192; ++i) {
    auto frame = Push(100 + i, 3000 * (i + 1), kDelta);
    ASSERT_EQ(frame.packets.size(), 1u);
  }
  ExpectEmpty(Push(100, 3000, idr_));
  ExpectFrame(Push(8293, 3000 * 8194, kDelta), 8293, 3000 * 8194, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, NewTimestampAfterSequenceRestart) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(100, 6000, idr_), 100, 6000, kKeyFrame);
}

TEST_F(DuplicatePacketTest, DefaultModeProtectsTheActiveSequence) {
  buffer_.SetH264IdrOnlyKeyframesAllowed(true);
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(101, 6000, kDelta), 101, 6000, kDeltaFrame);
  for (int i = 0; i < 8; ++i) ExpectEmpty(Push(100, 3000, idr_));
  ExpectFrame(Push(102, 9000, kDelta), 102, 9000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, FailedIdrDoesNotBlockLateParameterSets) {
  buffer_.SetH264IdrOnlyKeyframesAllowed(true);
  auto no_pps = Push(42, 3000, kIdr);
  EXPECT_TRUE(no_pps.buffer_cleared);
  ExpectEmpty(Push(40, 3000, kSps, false));
  ExpectFrame(Push(41, 3000, kPps, false), 40, 3000, kKeyFrame, 3);
  ExpectFrame(Push(43, 6000, kDelta), 43, 6000, kDeltaFrame);
}

TEST_F(DuplicatePacketTest, TimestampWrapRejectsStalePacket) {
  ExpectFrame(Push(100, 0xfffffff0, idr_), 100, 0xfffffff0, kKeyFrame);
  ExpectFrame(Push(100, 0x20, idr_), 100, 0x20, kKeyFrame);
  ExpectEmpty(Push(100, 0xfffffff0, idr_));
}

TEST_F(DuplicatePacketTest, HistorySlotCanHoldANewSequence) {
  ExpectFrame(Push(100, 3000, idr_), 100, 3000, kKeyFrame);
  ExpectFrame(Push(8293, 9000, idr_), 8293, 9000, kKeyFrame);
  ExpectEmpty(Push(100, 3000, idr_));
  ExpectEmpty(Push(8293, 9000, idr_));
  ExpectFrame(Push(8294, 12000, kDelta), 8294, 12000, kDeltaFrame);
}

}  // namespace
}  // namespace webrtc
