#include "peerdesk/rtc_sim_events.h"

#include <cstdint>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <utility>

#include "api/environment/environment.h"
#include "api/rtc_event_log/rtc_event.h"
#include "api/rtc_event_log/rtc_event_log.h"
#include "api/transport/rtp/dependency_descriptor.h"
#include "logging/rtc_event_log/events/rtc_event_bwe_update_delay_based.h"
#include "logging/rtc_event_log/events/rtc_event_bwe_update_loss_based.h"
#include "logging/rtc_event_log/events/rtc_event_rtcp_packet_incoming.h"
#include "logging/rtc_event_log/events/rtc_event_rtcp_packet_outgoing.h"
#include "logging/rtc_event_log/events/rtc_event_rtp_packet_incoming.h"
#include "logging/rtc_event_log/events/rtc_event_rtp_packet_outgoing.h"
#include "modules/rtp_rtcp/source/rtcp_packet/common_header.h"
#include "modules/rtp_rtcp/source/rtcp_packet/congestion_control_feedback.h"
#include "modules/rtp_rtcp/source/rtcp_packet/nack.h"
#include "modules/rtp_rtcp/source/rtp_dependency_descriptor_extension.h"
#include "system_wrappers/include/clock.h"

namespace peerdesk {
namespace {

// Each run is SSRC:first_sequence:received_bits in parser order. Advance
// modulo 65536 per bit. A zero can be corrected by a subsequent report.
// Never emit a partial map that could be mistaken for a complete report.
std::string CcfbMetadata(const webrtc::rtcp::CommonHeader& header) {
  constexpr size_t kLimit = 4096;
  if (header.packet_size() > kLimit) return " ccfb_status=oversize";
  webrtc::rtcp::CongestionControlFeedback feedback;
  if (!feedback.Parse(header)) return " ccfb_status=invalid";
  std::string runs;
  uint32_t ssrc = 0;
  uint16_t next = 0;
  for (const auto& p : feedback.packets()) {
    if (runs.empty() || p.ssrc != ssrc || p.sequence_number != next) {
      if (!runs.empty()) runs.push_back(',');
      ssrc = p.ssrc;
      runs += std::to_string(ssrc) + ":" +
              std::to_string(p.sequence_number) + ":";
    }
    runs.push_back(p.received() ? '1' : '0');
    if (runs.size() > kLimit) return " ccfb_status=oversize";
    next = static_cast<uint16_t>(p.sequence_number + 1);
  }
  return " ccfb_status=ok reports=" + (runs.empty() ? std::string("-") : runs);
}

// Observe timing, packet metadata and BWE events in the simulated PC. No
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
      case RtcEventBweUpdateDelayBased::kType: {
        const auto& update =
            static_cast<const RtcEventBweUpdateDelayBased&>(*event);
        Emit("bwe_delay bitrate_bps=" + std::to_string(update.bitrate_bps()) +
             " detector_state=" +
             std::to_string(static_cast<int>(update.detector_state())));
        break;
      }
      case RtcEventBweUpdateLossBased::kType: {
        // M159 logs the bounded sender target and the last Q8 report loss.
        // LossBasedBweV2's weighted observation ratio is internal.
        const auto& update =
            static_cast<const RtcEventBweUpdateLossBased&>(*event);
        Emit("bwe_loss target_bps=" + std::to_string(update.bitrate_bps()) +
             " fraction_loss=" + std::to_string(update.fraction_loss()) +
             " expected_packets=" + std::to_string(update.total_packets()));
        break;
      }
      case RtcEventRtpPacketOutgoing::kType: {
        const auto& packet = static_cast<const RtcEventRtpPacketOutgoing&>(*event);
        Rtp("tx", packet, packet.probe_cluster_id(), Descriptor(packet));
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

  // Only report descriptors actually carried on outgoing RTP. Never infer
  // dependencies from SDP, the encoder's intent, sequence numbers or timing.
  // RTX can copy a descriptor without having sent the original template on
  // that SSRC. Keep its context separate from the single media stream.
  std::string Descriptor(const webrtc::RtcEventRtpPacketOutgoing& packet) {
    using Extension = webrtc::RtpDependencyDescriptorExtension;
    if (!packet.HasExtension<Extension>()) return " dd=none";
    webrtc::DependencyDescriptor dd;
    const auto ssrc = packet.Ssrc();
    bool attached = false;
    {
      std::lock_guard<std::mutex> lock(dd_mutex_);
      const auto it = structures_.find(ssrc);
      const auto* structure = it == structures_.end() ? nullptr : it->second.get();
      if (!packet.GetExtension<Extension>(structure, &dd)) return " dd=unresolved";
      if (dd.attached_structure) {
        if (!dd.first_packet_in_frame) return " dd=invalid";
        if (!structure && structures_.size() >= 2) return " dd=unresolved";
        attached = true;
        structures_[ssrc] = std::move(dd.attached_structure);
      }
    }
    std::string fields = " dd=ok dd_frame=" + std::to_string(dd.frame_number) +
                         " dd_first=" + std::to_string(dd.first_packet_in_frame) +
                         " dd_last=" + std::to_string(dd.last_packet_in_frame);
    if (!dd.first_packet_in_frame) return fields;
    const auto& frame = dd.frame_dependencies;
    fields += " dd_structure=" + std::to_string(attached) +
              " dd_tid=" + std::to_string(frame.temporal_id) +
              " dd_targets=" + std::to_string(frame.decode_target_indications.size()) +
              " dd_diffs=";
    if (frame.frame_diffs.empty()) fields += '-';
    for (int diff : frame.frame_diffs) {
      if (fields.back() != '=') fields += ',';
      fields += std::to_string(diff);
    }
    return fields;
  }

  template <typename Event>
  void Rtp(const char* direction, const Event& packet, int probe,
           const std::string& extra = {}) const {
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
         " probe=" + std::to_string(probe) + extra);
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
      using Ccfb = webrtc::rtcp::CongestionControlFeedback;
      const bool ccfb = header.fmt() == Ccfb::kFeedbackMessageType;
      if (ccfb || header.fmt() == 15) {
        const std::string kind = ccfb ? "ccfb" : "twcc";
        Emit(kind + (outgoing ? "_tx" : "_rx") +
             " rtcp_bytes=" + std::to_string(header.packet_size()) +
             (ccfb ? CcfbMetadata(header) : ""));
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
  std::mutex dd_mutex_;
  std::map<uint32_t, std::unique_ptr<webrtc::FrameDependencyStructure>> structures_;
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
