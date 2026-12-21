// Exercise the exact M159 receiver on its own simulated queue and clock.
#include <cstdint>
#include <memory>
#include <vector>

#include "api/task_queue/task_queue_base.h"
#include "api/units/time_delta.h"
#include "api/units/timestamp.h"
#include "modules/include/module_common_types.h"
#include "modules/video_coding/nack_requester.h"
#include "test/create_test_field_trials.h"
#include "test/gtest.h"
#include "test/time_controller/simulated_time_controller.h"

namespace webrtc {
namespace {

class FirstRequest : public ::testing::Test, public NackSender,
                     public KeyFrameRequestSender {
 protected:
  GlobalSimulatedTimeController time{Timestamp::Seconds(1)};
  NackPeriodicProcessor processor{TimeDelta::Millis(20)};
  std::vector<uint16_t> sent;
  std::unique_ptr<NackRequester> receiver = std::make_unique<NackRequester>(
      TaskQueueBase::Current(), &processor, time.GetClock(), this, this,
      CreateTestFieldTrials("PeerDesk-ReorderFirstNack/Enabled/"));

  void SendNack(const std::vector<uint16_t>& ids, bool) override {
    sent.insert(sent.end(), ids.begin(), ids.end());
  }
  void RequestKeyFrame() override { ADD_FAILURE(); }
  void advance(int us) { time.AdvanceTime(TimeDelta::Micros(us)); }
};

TEST_F(FirstRequest, GapAcrossWrapAndRetry) {
  receiver->UpdateRtt(20);
  receiver->OnReceivedPacket(65534);
  receiver->OnReceivedPacket(1);
  advance(999);
  receiver->ProcessNacks();
  EXPECT_TRUE(sent.empty());
  advance(1);
  EXPECT_EQ(sent, (std::vector<uint16_t>{65535,0}));
  receiver->ProcessNacks();
  advance(19999);
  receiver->ProcessNacks();
  EXPECT_EQ(sent.size(), 2u);
  advance(1);
  receiver->ProcessNacks();
  EXPECT_EQ(sent, (std::vector<uint16_t>{65535,0,65535,0}));
}

TEST_F(FirstRequest, OriginalAndRepairBeforeDeadline) {
  receiver->OnReceivedPacket(10);
  receiver->OnReceivedPacket(13);
  advance(100);
  EXPECT_EQ(receiver->OnReceivedPacket(11),0);
  EXPECT_EQ(receiver->OnReceivedPacket(12,true),0);
  advance(50000);
  EXPECT_TRUE(sent.empty());
}

TEST_F(FirstRequest, ClearedGapAndPendingTaskDuringDestruction) {
  receiver->OnReceivedPacket(10);
  receiver->OnReceivedPacket(12);
  receiver->ClearUpTo(12);
  advance(2000);
  EXPECT_TRUE(sent.empty());
  receiver->OnReceivedPacket(14);
  receiver.reset();
  advance(50000);
  EXPECT_TRUE(sent.empty());
}

TEST_F(FirstRequest, GapsDoNotDelayOneAnotherOrRetryEarly) {
  receiver->UpdateRtt(30);
  receiver->OnReceivedPacket(1);
  receiver->OnReceivedPacket(3);
  advance(600);
  receiver->OnReceivedPacket(5);
  advance(400);
  EXPECT_EQ(sent, (std::vector<uint16_t>{2}));
  advance(599);
  EXPECT_EQ(sent.size(),1u);
  advance(401);
  EXPECT_EQ(sent, (std::vector<uint16_t>{2,4}));
  EXPECT_EQ(receiver->OnReceivedPacket(4,true),1);
  EXPECT_EQ(receiver->OnReceivedPacket(2),1);
}

TEST_F(FirstRequest, PeriodicAndOneShotAtSameInstant) {
  receiver->UpdateRtt(20);
  advance(19000);
  receiver->OnReceivedPacket(10);
  receiver->OnReceivedPacket(12);
  advance(1000);
  EXPECT_EQ(sent, (std::vector<uint16_t>{11}));
  receiver->ProcessNacks();
  EXPECT_EQ(sent.size(),1u);
}

}  // namespace
}  // namespace webrtc
