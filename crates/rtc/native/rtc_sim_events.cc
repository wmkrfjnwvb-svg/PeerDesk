#include "peerdesk/rtc_sim_events.h"

#include <cstdint>
#include <memory>
#include <string>
#include <utility>

#include "api/environment/environment.h"
#include "api/rtc_event_log/rtc_event.h"
#include "api/rtc_event_log/rtc_event_log.h"
#include "logging/rtc_event_log/events/rtc_event_rtcp_packet_incoming.h"
#include "logging/rtc_event_log/events/rtc_event_rtcp_packet_outgoing.h"
#include "logging/rtc_event_log/events/rtc_event_rtp_packet_incoming.h"
#include "logging/rtc_event_log/events/rtc_event_rtp_packet_outgoing.h"
#include "modules/rtp_rtcp/source/rtcp_packet/common_header.h"
#include "modules/rtp_rtcp/source/rtcp_packet/nack.h"
#include "system_wrappers/include/clock.h"

namespace peerdesk {
namespace {

// Observe only timing and sequence information in the simulated PC. No
// addresses, data channel messages, media payloads or raw RTCP leave Log().
class SimulationEvents final : public webrtc::RtcEventLog {
 public:
  SimulationEvents(const webrtc::Environment& env, const PdrCallbacks& cb,
                   int64_t epoch_us)
      : env_(env), cb_(cb), epoch_us_(epoch_us) {
    Emit("open");
  }

  bool StartLogging(std::unique_ptr<webrtc::RtcEventLogOutput>, int64_t) override {
    return false;
  }
  void StopLogging() override {}
  using webrtc::RtcEventLog::StopLogging;

  void Log(std::unique_ptr<webrtc::RtcEvent> event) override {
    using namespace webrtc;
    switch (event->GetType()) {
      case RtcEventRtpPacketOutgoing::kType: {
        const auto& packet = static_cast<const RtcEventRtpPacketOutgoing&>(*event);
        Rtp("tx", packet, packet.probe_cluster_id());
        break;
      }
      case RtcEventRtpPacketIncoming::kType:
        Rtp("rx", static_cast<const RtcEventRtpPacketIncoming&>(*event), -1);
        break;
      case RtcEventRtcpPacketOutgoing::kType:
        Feedback(true, static_cast<const RtcEventRtcpPacketOutgoing&>(*event));
        break;
      case RtcEventRtcpPacketIncoming::kType:
        Feedback(false, static_cast<const RtcEventRtcpPacketIncoming&>(*event));
        break;
      default:
        break;
    }
  }

 private:
  void Emit(const std::string& event) const {
    const auto t = env_.clock().TimeInMicroseconds() - epoch_us_;
    const std::string line = "sim_wire=" + event + " observed_us=" + std::to_string(t);
    cb_.event(cb_.ctx, PDR_STATS,
              reinterpret_cast<const uint8_t*>(line.data()), line.size());
  }

  template <typename Event>
  void Rtp(const char* direction, const Event& packet, int probe) const {
    // M159 generally knows the original sequence only on received RTX.
    // RTX may also be padding, so an OSN alone does not prove a repair.
    const auto osn = packet.rtx_original_sequence_number();
    Emit(std::string(direction) + " ssrc=" + std::to_string(packet.Ssrc()) +
         " seq=" + std::to_string(packet.SequenceNumber()) +
         " rtp=" + std::to_string(packet.Timestamp()) +
         " pt=" + std::to_string(packet.PayloadType()) +
         " marker=" + std::to_string(packet.Marker()) +
         " payload=" + std::to_string(packet.payload_length()) +
         " pad=" + std::to_string(packet.padding_length()) +
         " osn=" + (osn ? std::to_string(*osn) : "-") +
         " probe=" + std::to_string(probe));
  }

  template <typename Event>
  void Feedback(bool outgoing, const Event& event) const {
    const auto& packet = event.packet();
    const uint8_t* block = packet.data();
    size_t remaining = packet.size();
    while (remaining) {
      webrtc::rtcp::CommonHeader header;
      if (!header.Parse(block, remaining) ||
          !header.packet_size() || header.packet_size() > remaining) {
        Emit("invalid_rtcp");
        return;
      }
      remaining -= header.packet_size();
      block = header.NextPacket();
      using Nack = webrtc::rtcp::Nack;
      if (header.type() != Nack::kPacketType) continue;
      // RTPFB FMT 11 (RFC 8888) and 15 (transport-wide feedback).
      // Observe header dispatch only, without retaining feedback contents.
      if (header.fmt() == 11 || header.fmt() == 15) {
        const std::string kind = header.fmt() == 11 ? "ccfb" : "twcc";
        Emit(kind + (outgoing ? "_tx" : "_rx") +
             " rtcp_bytes=" + std::to_string(header.packet_size()));
        continue;
      }
      if (header.fmt() != Nack::kFeedbackMessageType) continue;
      Nack nack;
      if (!nack.Parse(header)) {
        Emit("invalid_nack");
        return;
      }
      // One event per RTCP NACK block. Bounded by the received RTCP packet.
      std::string line = std::string(outgoing ? "nack_tx" : "nack_rx") +
                         " ssrc=" + std::to_string(nack.media_ssrc()) + " ids=";
      for (uint16_t seq : nack.packet_ids()) {
        if (line.back() != '=') line.push_back(',');
        line += std::to_string(seq);
      }
      Emit(line);
    }
  }

  const webrtc::Environment env_;
  const PdrCallbacks cb_;
  const int64_t epoch_us_;
};

class Factory final : public webrtc::RtcEventLogFactoryInterface {
 public:
  Factory(const PdrCallbacks& cb, int64_t epoch_us) : cb_(cb), epoch_us_(epoch_us) {}
  std::unique_ptr<webrtc::RtcEventLog> Create(
      const webrtc::Environment& env) const override {
    return std::make_unique<SimulationEvents>(env, cb_, epoch_us_);
  }

 private:
  const PdrCallbacks cb_;
  const int64_t epoch_us_;
};

}  // namespace

std::unique_ptr<webrtc::RtcEventLogFactoryInterface> SimulationEventFactory(
    const PdrCallbacks& callbacks, int64_t epoch_us) {
  return std::make_unique<Factory>(callbacks, epoch_us);
}
}  // namespace peerdesk
