// Exercise RFC 8888 feedback on M159's own simulated network queue and clock.
#include <cstdint>
#include <map>
#include <memory>
#include <utility>
#include <vector>

#include "api/units/time_delta.h"
#include "api/units/timestamp.h"
#include "modules/remote_bitrate_estimator/congestion_control_feedback_generator.h"
#include "modules/rtp_rtcp/source/rtcp_packet.h"
#include "modules/rtp_rtcp/source/rtcp_packet/common_header.h"
#include "modules/rtp_rtcp/source/rtcp_packet/congestion_control_feedback.h"
#include "modules/rtp_rtcp/source/rtp_packet_received.h"
#include "rtc_base/buffer.h"
#include "system_wrappers/include/clock.h"
#include "test/create_test_environment.h"
#include "test/gtest.h"
#include "test/time_controller/simulated_time_controller.h"

namespace webrtc {
namespace {

constexpr uint32_t kMedia = 1234;
constexpr uint32_t kRtx = 5678;
using Reception = std::map<std::pair<uint32_t, uint16_t>, bool>;

class CoalesceFeedback : public ::testing::Test {
 protected:
  GlobalSimulatedTimeController time{Timestamp::Seconds(1)};
  std::vector<Timestamp> sent;
  std::vector<Reception> reports;
  std::unique_ptr<CongestionControlFeedbackGenerator> generator;

  void SetUp() override {
    generator = std::make_unique<CongestionControlFeedbackGenerator>(
        CreateTestEnvironment({.field_trials = "PeerDesk-CoalesceFeedback/Enabled/",
                               .time = &time}),
        [this](std::vector<std::unique_ptr<rtcp::RtcpPacket>> packets) {
          ASSERT_EQ(packets.size(), 1u);
          Buffer bytes = packets.front()->Build();
          rtcp::CommonHeader header;
          ASSERT_TRUE(header.Parse(bytes.data(), bytes.size()));
          rtcp::CongestionControlFeedback parsed;
          ASSERT_TRUE(parsed.Parse(header));
          Reception received;
          for (const auto& info : parsed.packets()) {
            EXPECT_TRUE(received.emplace(
                std::make_pair(info.ssrc, info.sequence_number),
                info.received()).second);
          }
          reports.push_back(std::move(received));
          sent.push_back(Now());
        });
  }

  Timestamp Now() { return time.GetClock()->CurrentTime(); }
  void Advance(int us) { time.AdvanceTime(TimeDelta::Micros(us)); }
  void Receive(uint16_t sequence, bool marker, uint32_t ssrc = kMedia) {
    RtpPacketReceived packet;
    packet.SetSsrc(ssrc);
    packet.SetSequenceNumber(sequence);
    packet.SetMarker(marker);
    packet.set_arrival_time(Now());
    generator->OnReceivedPacket(packet);
  }
};

TEST_F(CoalesceFeedback, NoGapSendsImmediatelyAcrossWrap) {
  Receive(65535, false);
  Receive(0, true);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(sent.front(), Now());
  EXPECT_EQ(reports.front(),
            (Reception{{{kMedia, 65535}, true}, {{kMedia, 0}, true}}));
}

TEST_F(CoalesceFeedback, ReorderedFrameSendsOnLastMissingPacket) {
  // Arrival order and offsets from office-lan frame 57. The RTX marker must
  // not flush the pending media gap before 2610 and 2609 have arrived.
  Receive(2608, false);
  Advance(14);
  Receive(2611, true);
  Advance(22);
  Receive(24464, true, kRtx);
  Advance(25);
  Receive(2610, false);
  EXPECT_TRUE(sent.empty());
  Advance(4);
  Receive(2609, false);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(sent.front(), Now());
  EXPECT_EQ(reports.front(),
            (Reception{{{kMedia, 2608}, true}, {{kMedia, 2609}, true},
                       {{kMedia, 2610}, true}, {{kMedia, 2611}, true},
                       {{kRtx, 24464}, true}}));
  Advance(30000);
  generator->Process(Now());
  EXPECT_EQ(sent.size(), 1u);
}

TEST_F(CoalesceFeedback, RealGapWakesOnceWithoutMoreTrafficOrPolling) {
  Receive(65535, false);
  Receive(1, true);
  Advance(999);
  EXPECT_TRUE(sent.empty());
  Advance(1);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(sent.front(), Now());
  EXPECT_EQ(reports.front(),
            (Reception{{{kMedia, 65535}, true}, {{kMedia, 0}, false},
                       {{kMedia, 1}, true}}));
  generator->Process(Now());
  Advance(25000);
  EXPECT_EQ(sent.size(), 1u);
}

TEST_F(CoalesceFeedback, MultipleSsrcsAndPollingCannotRenewFirstDeadline) {
  Receive(100, false);
  Receive(102, true);
  Advance(500);
  Receive(10, false, kRtx);
  Receive(12, true, kRtx);
  Advance(100);
  Receive(101, false);
  Advance(399);
  generator->Process(Now());
  EXPECT_TRUE(sent.empty());
  Advance(1);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(sent.front(), Now());
  EXPECT_EQ(reports.front(),
            (Reception{{{kMedia, 100}, true}, {{kMedia, 101}, true},
                       {{kMedia, 102}, true}, {{kRtx, 10}, true},
                       {{kRtx, 11}, false}, {{kRtx, 12}, true}}));
}

TEST_F(CoalesceFeedback, DestructionCancelsPendingWakeup) {
  Receive(20, false);
  Receive(22, true);
  Advance(500);
  generator.reset();
  Advance(50000);
  EXPECT_TRUE(sent.empty());
}

TEST_F(CoalesceFeedback, EarlyRecoveryRespectsMinimumSendInterval) {
  Receive(1, true);
  ASSERT_EQ(sent.size(), 1u);
  Advance(1000);
  Receive(3, true);
  Advance(50);
  Receive(2, false);
  Advance(23949);
  generator->Process(Now());
  EXPECT_EQ(sent.size(), 1u);
  Advance(1);
  generator->Process(Now());
  ASSERT_EQ(sent.size(), 2u);
  EXPECT_EQ(sent.back() - sent.front(), TimeDelta::Millis(25));
  EXPECT_EQ(reports.back(),
            (Reception{{{kMedia, 2}, true}, {{kMedia, 3}, true}}));
}

TEST_F(CoalesceFeedback, NoMarkerKeepsOriginalTimeoutEvenWithGap) {
  Receive(10, false);
  Receive(12, false);
  Advance(24999);
  generator->Process(Now());
  EXPECT_TRUE(sent.empty());
  Advance(1);
  generator->Process(Now());
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(sent.front(), Now());
  EXPECT_EQ(reports.front(),
            (Reception{{{kMedia, 10}, true}, {{kMedia, 11}, false},
                       {{kMedia, 12}, true}}));
}

TEST_F(CoalesceFeedback, ReorderedMediaAndEstablishedRtxAtFractionalTime) {
  Receive(24460, true, kRtx);
  Advance(33300);
  Receive(2608, false);
  Advance(14);
  Receive(2611, true);
  Advance(22);
  Receive(24464, true, kRtx);
  Advance(19);
  Receive(24465, true, kRtx);
  Advance(6);
  Receive(2610, false);
  Advance(2);
  Receive(24461, false, kRtx);
  Advance(2);
  Receive(2609, false);
  Advance(15);
  Receive(24463, true, kRtx);
  ASSERT_EQ(sent.size(), 1u);
  Advance(18);
  Receive(24462, true, kRtx);
  ASSERT_EQ(sent.size(), 2u);
  EXPECT_EQ(sent.back(), Now());
  EXPECT_EQ(reports.back().size(), 9u);
  for (const auto& item : reports.back()) EXPECT_TRUE(item.second);
  Advance(25000);
  EXPECT_EQ(sent.size(), 2u);
}

TEST_F(CoalesceFeedback, StopAndResumeDropsOldDeadline) {
  Receive(1, false);
  Receive(3, true);
  Advance(314);
  generator->CancelPendingFeedback();
  Advance(2000);
  ASSERT_TRUE(sent.empty());
  Receive(40, true);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_EQ(reports.front(), (Reception{{{kMedia, 40}, true}}));
}

TEST_F(CoalesceFeedback, AlreadyReportedLossDoesNotDelayCorrections) {
  Receive(1, false);
  Receive(4, true);
  Advance(1000);
  ASSERT_EQ(sent.size(), 1u);
  Advance(26000);
  Receive(2, true);
  ASSERT_EQ(sent.size(), 2u);
  EXPECT_EQ(sent.back(), Now());
  EXPECT_TRUE(reports.back().at({kMedia, 2}));
  EXPECT_FALSE(reports.back().at({kMedia, 3}));
}

TEST_F(CoalesceFeedback, NonIntegralStartNeverSendsBeforeGrace) {
  Advance(314);
  Receive(1, false);
  Receive(3, true);
  const auto begin = Now();
  Advance(999);
  generator->Process(Now());
  EXPECT_TRUE(sent.empty());
  Advance(1001);
  ASSERT_EQ(sent.size(), 1u);
  EXPECT_GE(sent.front() - begin, TimeDelta::Millis(1));
  EXPECT_LE(sent.front() - begin, TimeDelta::Millis(2));
}

}  // namespace
}  // namespace webrtc
