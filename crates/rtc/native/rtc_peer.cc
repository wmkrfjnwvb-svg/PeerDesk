// One authenticated QUIC picture session, one generation of a single video
// transceiver. The host offers. Changing path policy or relay ticket
// requires a new peer, so a delayed answer can never rebind an old transport.
#include "peerdesk/rtc_peer.h"

#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <functional>
#include <limits>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "absl/strings/string_view.h"
#include "api/audio/audio_device.h"
#include "api/audio/create_audio_device_module.h"
#include "api/audio_codecs/builtin_audio_decoder_factory.h"
#include "api/audio_codecs/builtin_audio_encoder_factory.h"
#include "api/candidate.h"
#include "api/create_modular_peer_connection_factory.h"
#include "api/data_channel_interface.h"
#include "api/enable_media.h"
#include "api/environment/environment.h"
#include "api/environment/environment_factory.h"
#include "api/fec_controller.h"
#include "api/field_trials_view.h"
#include "api/jsep.h"
#include "api/make_ref_counted.h"
#include "api/media_stream_interface.h"
#include "api/rtc_error.h"
#include "api/rtp_parameters.h"
#include "api/rtp_receiver_interface.h"
#include "api/rtp_sender_interface.h"
#include "api/rtp_transceiver_direction.h"
#include "api/rtp_transceiver_interface.h"
#include "api/scoped_refptr.h"
#include "api/set_local_description_observer_interface.h"
#include "api/set_remote_description_observer_interface.h"
#include "api/stats/rtc_stats_collector_callback.h"
#include "api/stats/rtc_stats_report.h"
#include "api/stats/rtcstats_objects.h"
#include "api/transport/bitrate_settings.h"
#include "api/transport/goog_cc_factory.h"
#include "api/transport/network_control.h"
#include "modules/congestion_controller/goog_cc/goog_cc_network_control.h"
#include "api/video/video_frame.h"
#include "api/video/video_sink_interface.h"
#include "api/video/video_source_interface.h"
#include "api/video_codecs/sdp_video_format.h"
#include "modules/video_coding/fec_controller_default.h"
#include "pc/session_description.h"
#include "peerdesk/rtc_codec.h"
#include "peerdesk/rtc_relay.h"
#include "peerdesk/rtc_repair_budget.h"
#include "rtc_base/socket_address.h"
#include "rtc_base/ssl_adapter.h"
#include "system_wrappers/include/clock.h"

namespace peerdesk {
namespace {

using PC = webrtc::PeerConnectionInterface;
using State = PC::PeerConnectionState;
using Direction = webrtc::RtpTransceiverDirection;
using webrtc::scoped_refptr;
constexpr size_t kMaxSdp = 65536;
constexpr size_t kMaxCandidate = 2048;
constexpr size_t kMaxCandidates = 128;

struct RepairCounters {
  std::atomic<uint32_t> samples{0};
  std::atomic<uint64_t> reports{0};
  std::atomic<uint64_t> missing{0};
  std::atomic<uint32_t> allocation{0};
  std::atomic<uint32_t> on{0};
  std::atomic<uint32_t> off{0};
};

// Let WebRTC own packet generation, RTX accounting and both protection
// rates. Only choose between negotiated NACK and NACK + FlexFEC.
class DesktopRepairController final : public webrtc::FecControllerDefault {
 public:
  DesktopRepairController(const webrtc::Environment& env,
                          std::shared_ptr<RepairCounters> counters)
      : FecControllerDefault(env), env_(env), counters_(std::move(counters)) {}

  void SetProtectionMethod(bool fec, bool nack) override {
    std::lock_guard<std::mutex> lock(mutex_);
    adaptive_ = fec && nack;
    budget_ = {};
    FecControllerDefault::SetProtectionMethod(fec && !nack, nack);
  }

  void SetEncodingData(size_t width, size_t height, size_t layers,
                       size_t max_payload_size) override {
    std::lock_guard<std::mutex> lock(mutex_);
    packet_bytes_ = max_payload_size;
    FecControllerDefault::SetEncodingData(width, height, layers, max_payload_size);
  }

  bool UseLossVectorMask() override { return true; }

  uint32_t UpdateFecRates(uint32_t bps, int fps, uint8_t loss,
                          std::vector<bool> mask, int64_t rtt_ms) override {
    {
      std::lock_guard<std::mutex> lock(mutex_);
      if (adaptive_) {
        ++counters_->samples;
        const bool before = budget_.enabled();
        budget_.Observe(env_.clock().TimeInMilliseconds(), bps, rtt_ms, mask,
                        packet_bytes_);
        counters_->reports = budget_.reports();
        counters_->missing = budget_.missing();
        counters_->allocation = bps;
        if (before != budget_.enabled()) {
          FecControllerDefault::SetProtectionMethod(budget_.enabled(), true);
          if (budget_.enabled()) {
            ++counters_->on;
          } else {
            ++counters_->off;
          }
        }
      }
    }
    // Even after disabling FEC, propagate zero rates to the RTP sender.
    // Do not hold our lock across WebRTC's protection callback.
    return FecControllerDefault::UpdateFecRates(bps, fps, loss, std::move(mask),
                                                rtt_ms);
  }

 private:
  const webrtc::Environment env_;
  const std::shared_ptr<RepairCounters> counters_;
  std::mutex mutex_;
  bool adaptive_ = false;
  size_t packet_bytes_ = 0;
  RepairBudget budget_;
};

class DesktopRepairFactory final : public webrtc::FecControllerFactoryInterface {
 public:
  explicit DesktopRepairFactory(std::shared_ptr<RepairCounters> counters)
      : counters_(std::move(counters)) {}

  std::unique_ptr<webrtc::FecController> CreateFecController(
      const webrtc::Environment& env) override {
    return std::make_unique<DesktopRepairController>(env, counters_);
  }

 private:
  const std::shared_ptr<RepairCounters> counters_;
};

// The producer grants at most one controller tick per fresh picture. Later
// offers overwrite the grant. No pointers into Rust cross the network queue.
struct DemandCounters {
  std::atomic<bool> pulse{false};
  std::atomic<uint32_t> controllers{0};
  std::atomic<uint32_t> requests{0};
  std::atomic<uint32_t> clusters{0};
};
using TextDemand = std::shared_ptr<DemandCounters>;

class OfficeGoogCc final : public webrtc::GoogCcNetworkController {
 public:
  OfficeGoogCc(webrtc::NetworkControllerConfig config, TextDemand demand)
      : GoogCcNetworkController(std::move(config), webrtc::GoogCcConfig{}),
        demand_(std::move(demand)) {
    ++demand_->controllers;
  }

  webrtc::NetworkControlUpdate OnProcessInterval(
      webrtc::ProcessInterval msg) override {
    const bool requested = demand_->pulse.exchange(false);
    auto update = GoogCcNetworkController::OnProcessInterval(msg);
    if (requested && msg.pacer_queue && msg.pacer_queue->IsZero() &&
        update.probe_cluster_configs.empty()) {
      update.probe_cluster_configs = ProbeForDesktop(msg.at_time);
      if (!update.probe_cluster_configs.empty()) ++demand_->clusters;
    }
    return update;
  }

 private:
  const TextDemand demand_;
};

// Keep M159's process interval. Only high-refresh direct senders use this
// factory. Receipt timing and rate control remain entirely within GoogCC.
class OfficeFactory final : public webrtc::GoogCcNetworkControllerFactory {
 public:
  explicit OfficeFactory(TextDemand demand) : demand_(std::move(demand)) {}
  std::unique_ptr<webrtc::NetworkControllerInterface> Create(
      webrtc::NetworkControllerConfig config) override {
    return std::make_unique<OfficeGoogCc>(std::move(config), demand_);
  }

 private:
  const TextDemand demand_;
};

// Assemble H.264 parameter sets with their frame before deciding on repair.
// Keep every other trial, including the simulation environment's test flag.
class FeedbackTrials final : public webrtc::FieldTrialsView {
 public:
  FeedbackTrials(const webrtc::FieldTrialsView& base, bool viewer, bool office)
      : base_(base.CreateCopy()), viewer_(viewer), office_(office) {}

  std::string Lookup(absl::string_view key) const override {
    if (office_ && key == "WebRTC-Bwe-InjectedCongestionController")
      return "Enabled";
    // M159 gates negotiation and repair generation separately.
    if (key == "WebRTC-FlexFEC-03-Advertised" || key == "WebRTC-FlexFEC-03")
      return "Enabled";
    if (key == "WebRTC-RFC8888CongestionControlFeedback")
      return "Enabled,offer:true";
    if (viewer_ && key == "PeerDesk-CoalesceFeedback")
      return "Enabled";
    if (viewer_ && key == "PeerDesk-ReorderFirstNack")
      return "Enabled";
    if (!viewer_ && key == "PeerDesk-MediaSsrcSenderReport")
      return "Enabled";
    if (!viewer_ && key == "PeerDesk-ActiveVideoPadding")
      return "Enabled";
    if (viewer_ && key == "PeerDesk-VerifiedDesktopIdle")
      return "Enabled";
    if (viewer_ && key == "WebRTC-Video-H26xPacketBuffer")
      return "Enabled";
    return base_->Lookup(key);
  }

  bool IsTest() const override { return base_->IsTest(); }

  std::unique_ptr<webrtc::FieldTrialsView> CreateCopy() const override {
    return std::make_unique<FeedbackTrials>(*base_, viewer_, office_);
  }

 private:
  const std::unique_ptr<webrtc::FieldTrialsView> base_;
  const bool viewer_;
  const bool office_;
};

// No media, addresses, credentials, fingerprints or remote error strings go
// into local status events. SDP and candidates are solely for authenticated
// signaling and must not be logged by the consumer.
void Emit(const PdrCallbacks& cb, uint32_t kind, std::string_view msg) {
  cb.event(cb.ctx, kind, reinterpret_cast<const uint8_t*>(msg.data()), msg.size());
}

class LocalObserver : public webrtc::SetLocalDescriptionObserverInterface {
 public:
  explicit LocalObserver(std::function<void(bool)> done)
      : done_(std::move(done)) {}
  void OnSetLocalDescriptionComplete(webrtc::RTCError result) override {
    done_(result.ok());
  }
 private:
  const std::function<void(bool)> done_;
};

class RemoteObserver : public webrtc::SetRemoteDescriptionObserverInterface {
 public:
  explicit RemoteObserver(std::function<void(bool)> done)
      : done_(std::move(done)) {}
  void OnSetRemoteDescriptionComplete(webrtc::RTCError result) override {
    done_(result.ok());
  }
 private:
  const std::function<void(bool)> done_;
};

class StatsObserver : public webrtc::RTCStatsCollectorCallback {
 public:
  explicit StatsObserver(std::function<void(const webrtc::RTCStatsReport&)> done)
      : done_(std::move(done)) {}
  void OnStatsDelivered(
      const scoped_refptr<const webrtc::RTCStatsReport>& report) override {
    done_(*report);
  }
 private:
  const std::function<void(const webrtc::RTCStatsReport&)> done_;
};

// M159's RTCP transport-cc attribute alone
// is unusable without a matching transport-wide sequence-number extension.
// Extension IDs are assigned during SDP negotiation and are not fixed.
uint32_t FeedbackModes(const webrtc::MediaContentDescription& media) {
  constexpr uint32_t kRfc8888 = 1;
  constexpr uint32_t kTransportCc = 2;
  constexpr uint32_t kTransportCcV2 = 4;
  uint32_t modes = media.rtcp_fb_ack_ccfb() ? kRfc8888 : 0;
  if (media.rtcp_fb_ack_transport_cc()) {
    for (const auto& extension : media.rtp_header_extensions()) {
      if (extension.uri == webrtc::RtpExtension::kTransportSequenceNumberUri)
        modes |= kTransportCc;
      if (extension.uri == webrtc::RtpExtension::kTransportSequenceNumberV2Uri)
        modes |= kTransportCcV2;
    }
  }
  return modes;
}

// Require the same offer/answer contract on both sides. This also prevents an
// embedded candidate from bypassing the policy checks on the trickle channel.
bool ValidDescription(const webrtc::SessionDescriptionInterface& sdp,
                      bool offer, uint32_t& offered_feedback) {
  if (sdp.GetType() != (offer ? webrtc::SdpType::kOffer
                              : webrtc::SdpType::kAnswer) ||
      sdp.number_of_mediasections() != 1 || !sdp.candidates(0) ||
      !sdp.candidates(0)->empty()) {
    return false;
  }
  const auto& description = *sdp.description();
  if (description.transport_infos().size() != 1) return false;
  const auto& transport = description.transport_infos().front();
  const auto& content = description.contents().front();
  const auto* media = content.media_description();
  if (content.rejected || content.mid() != "0" || transport.content_name != "0" ||
      !transport.description.secure() || transport.description.ice_ufrag.empty() ||
      transport.description.ice_pwd.empty() || !media || !media->as_video() ||
      media->protocol() != "UDP/TLS/RTP/SAVPF" || !media->rtcp_mux() ||
      media->direction() != (offer ? Direction::kSendOnly : Direction::kRecvOnly)) {
    return false;
  }
  // WebRTC can add constrained baseline to a decoder's list. Require our
  // actual profile and packetization mode, not just the H264 codec name.
  bool compatible = false;
  for (const auto& codec : media->codecs()) {
    if (codec.IsResiliencyCodec()) continue;
    if (codec.name != "H264" || codec.clockrate != 90000) return false;
    compatible = compatible || SupportsDesktopFormat(
        webrtc::SdpVideoFormat(codec.name, codec.params));
  }
  if (!compatible) return false;
  // M159 may offer both formats, but selects just one in an answer.
  // A mixed answer would prefer RFC 8888 even to a TWCC-only offer.
  if (!offer && media->rtcp_fb_ack_ccfb() && media->rtcp_fb_ack_transport_cc())
    return false;
  const uint32_t feedback = FeedbackModes(*media);
  if (offer) offered_feedback = feedback;
  return (offered_feedback & feedback) != 0;
}

bool AllowedCandidate(const webrtc::Candidate& c, std::optional<uint8_t> side) {
  if (c.component() != 1 || c.generation() != 0 || c.address().port() == 0)
    return false;
  if (!side) return c.is_local() || c.is_stun();
  // The private relay allocator exposes synthetic endpoints only. In
  // particular, a related address must never expose an actual interface.
  return c.is_relay() && c.protocol() == "udp" &&
         c.address() == webrtc::SocketAddress(
             *side == 0 ? "192.0.2.1" : "192.0.2.2", 49152) &&
         (c.related_address().IsNil() ||
          (c.related_address().IsAnyIP() && !c.related_address().port()));
}

template <typename Integer>
void AddCounter(std::string& line, const char* key, Integer value) {
  if (!line.empty()) line += ' ';
  line += key;
  line += '=';
  line += std::to_string(value);
}

void AddMeasurement(std::string& line, const char* key, double value) {
  if (value >= 0 && value < static_cast<double>(std::numeric_limits<int64_t>::max()))
    AddCounter(line, key, static_cast<uint64_t>(std::llround(value)));
}

// Direct counts come from ICE transport stats including SRTP/SRTCP/DTLS.
// Relay counts measure actual UDP payloads including the 17 byte shim. Relay
// registrations are separate. Neither accounting domain includes IP/UDP.
std::string Summarize(const webrtc::RTCStatsReport& report,
                      const RelayCounters* relay) {
  std::string line = relay ? "path=relay" : "path=direct";
  for (const auto* s : report.GetStatsOfType<webrtc::RTCTransportStats>()) {
    if (!relay) {
      if (s->bytes_sent) AddCounter(line, "tx_bytes", *s->bytes_sent);
      if (s->bytes_received) AddCounter(line, "rx_bytes", *s->bytes_received);
      if (s->packets_sent) AddCounter(line, "tx_packets", *s->packets_sent);
      if (s->packets_received) AddCounter(line, "rx_packets", *s->packets_received);
    }
    if (!s->selected_candidate_pair_id) continue;
    const auto* pair = report.GetAs<webrtc::RTCIceCandidatePairStats>(
        *s->selected_candidate_pair_id);
    if (!pair) continue;
    if (pair->current_round_trip_time) {
      AddMeasurement(line, "rtt_ms", *pair->current_round_trip_time * 1000);
    }
    if (pair->available_outgoing_bitrate) {
      AddMeasurement(line, "available_bps", *pair->available_outgoing_bitrate);
    }
  }
  if (relay) {
    AddCounter(line, "tx_bytes", relay->tx_bytes.load());
    AddCounter(line, "rx_bytes", relay->rx_bytes.load());
    AddCounter(line, "tx_packets", relay->tx_packets.load());
    AddCounter(line, "rx_packets", relay->rx_packets.load());
    AddCounter(line, "registration_bytes", relay->registration_bytes.load());
  }
  for (const auto* s : report.GetStatsOfType<webrtc::RTCOutboundRtpStreamStats>()) {
    if (s->frames_sent) AddCounter(line, "frames_sent", *s->frames_sent);
    if (s->nack_count) AddCounter(line, "nacks_rx", *s->nack_count);
    if (s->pli_count) AddCounter(line, "pli_rx", *s->pli_count);
    if (s->retransmitted_packets_sent)
      AddCounter(line, "rtx_sent", *s->retransmitted_packets_sent);
    if (s->total_packet_send_delay)
      AddMeasurement(line, "total_send_delay_us",
                     *s->total_packet_send_delay * 1000000);
  }
  for (const auto* s : report.GetStatsOfType<webrtc::RTCInboundRtpStreamStats>()) {
    // These counters are for the inbound RTP stream, not ICE datagrams.
    // RFC 3550 cumulative lost is signed: duplicates can make it negative.
    if (s->packets_lost) AddCounter(line, "packets_lost", *s->packets_lost);
    if (s->packets_received)
      AddCounter(line, "packets_received", *s->packets_received);
    if (s->frames_decoded) AddCounter(line, "frames_decoded", *s->frames_decoded);
    if (s->frames_dropped) AddCounter(line, "frames_dropped", *s->frames_dropped);
    if (s->nack_count) AddCounter(line, "nacks_tx", *s->nack_count);
    if (s->pli_count) AddCounter(line, "pli_tx", *s->pli_count);
    if (s->retransmitted_packets_received)
      AddCounter(line, "rtx_received", *s->retransmitted_packets_received);
    if (s->fec_packets_received)
      AddCounter(line, "fec_received", *s->fec_packets_received);
    if (s->fec_bytes_received)
      AddCounter(line, "fec_payload_bytes", *s->fec_bytes_received);
    if (s->jitter_buffer_delay)
      AddMeasurement(line, "total_jitter_buffer_us",
                     *s->jitter_buffer_delay * 1000000);
    if (s->jitter_buffer_emitted_count)
      AddCounter(line, "jitter_buffer_emitted", *s->jitter_buffer_emitted_count);
  }
  return line;
}

}  // namespace

// All operations except Push are serialized on the signaling thread. Observer
// completions keep a weak reference only: Close may run while creation of an
// answer, a pending stats request or a candidate is still in flight.
class DesktopPeer final : public webrtc::PeerConnectionObserver,
                          public std::enable_shared_from_this<DesktopPeer> {
 public:
  DesktopPeer(const PdrCallbacks& callbacks, bool sender)
      : cb_(callbacks), sender_(sender) {}

  bool Start(const PdrConfig& config, PeerRuntime& runtime) {
    auto& deps = runtime.factory;
    if (!deps.env) return Fail("missing_environment");
    // Both peers negotiate RFC 8888. Preserve the injected environment.
    webrtc::EnvironmentFactory environment(*deps.env);
    const bool office = sender_ && !config.relay && config.fps > 30;
    environment.Set(std::make_unique<FeedbackTrials>(
        deps.env->field_trials(), !sender_, office));
    deps.env = environment.Create();
    if (sender_) {
      if (office) {
        demand_ = std::make_shared<DemandCounters>();
        deps.network_controller_factory = std::make_unique<OfficeFactory>(demand_);
      }
      repair_ = std::make_shared<RepairCounters>();
      deps.fec_controller_factory = std::make_unique<DesktopRepairFactory>(repair_);
    }
    const auto env = *deps.env;
    auto* network = runtime.network_thread();
    deps.network_thread = network;
    deps.signaling_thread = runtime.signaling.get();
    // EnableMedia constructs WebRtcVoiceEngine even when no audio transceiver
    // exists. Keep it disconnected from hardware. System audio stays on QUIC.
    deps.adm = webrtc::CreateAudioDeviceModule(
        env, webrtc::AudioDeviceModule::kDummyAudio);
    if (!deps.adm) return Fail("dummy_audio_device");
    deps.audio_encoder_factory = webrtc::CreateBuiltinAudioEncoderFactory();
    deps.audio_decoder_factory = webrtc::CreateBuiltinAudioDecoderFactory();
    deps.video_encoder_factory = MakeEncoders(env, cb_);
    deps.video_decoder_factory = MakeDecoders(env, cb_);
    webrtc::EnableMedia(deps);
    factory_ = webrtc::CreateModularPeerConnectionFactory(std::move(deps));
    if (!factory_) return Fail("pc_factory");

    PC::RTCConfiguration rtc;
    rtc.sdp_semantics = webrtc::SdpSemantics::kUnifiedPlan;
    rtc.bundle_policy = PC::kBundlePolicyMaxBundle;
    rtc.rtcp_mux_policy = PC::kRtcpMuxPolicyRequire;
    rtc.ice_candidate_pool_size = 0;
    rtc.continual_gathering_policy = PC::GATHER_ONCE;
#if defined(PEERDESK_SIMULATION)
    // M159 FakeNetworkSocketServer implements UDP only.
    rtc.tcp_candidate_policy = PC::kTcpCandidatePolicyDisabled;
    remote_ip_ = runtime.remote_ip;
#endif
    webrtc::PeerConnectionDependencies pc_deps(this);
    if (config.relay) {
      relay_ = std::make_shared<RelayCounters>();
      side_ = config.relay->side;
      if (!ConfigureRelay(env, network, *config.relay, cb_, rtc, pc_deps,
                          relay_, runtime.relay_bind) || !pc_deps.allocator) {
        return Fail("relay_allocator");
      }
    } else if (config.stun_uri && *config.stun_uri) {
      // No implicit public STUN and no TURN credentials on direct sessions.
      const std::string_view uri(config.stun_uri);
      if (uri.size() > 512 || uri.size() <= 5 || uri.substr(0, 5) != "stun:")
        return Fail("stun_uri");
      rtc.servers.emplace_back().urls.emplace_back(uri);
    }

    auto created = factory_->CreatePeerConnectionOrError(rtc, std::move(pc_deps));
    if (!created.ok()) return Fail("create_pc");
    pc_ = created.MoveValue();
    if (!sender_) {
      sink_ = MakeSink(env, cb_);
      return sink_ || Fail("video_sink");
    }
    webrtc::BitrateSettings limits;
    limits.start_bitrate_bps = static_cast<int>(config.start_bps);
    limits.max_bitrate_bps = static_cast<int>(config.max_bps);
    if (!pc_->SetBitrate(limits).ok()) return Fail("bandwidth_limits");
    source_ = MakeSource(env, cb_);
    if (!source_) return Fail("video_source");
    auto track = factory_->CreateVideoTrack(source_, "desktop");
    if (!track) return Fail("video_track");
    webrtc::RtpTransceiverInit init;
    init.direction = Direction::kSendOnly;
    init.stream_ids.emplace_back("peerdesk");
    auto& encoding = init.send_encodings.emplace_back();
    encoding.max_framerate = static_cast<double>(config.fps);
    encoding.max_bitrate_bps = *limits.max_bitrate_bps;
    auto added = pc_->AddTransceiver(track, init);
    if (!added.ok()) return Fail("add_video");
    auto sender = added.value()->sender();
    auto parameters = sender->GetParameters();
    parameters.degradation_preference =
        webrtc::DegradationPreference::MAINTAIN_FRAMERATE;
    if (!sender->SetParameters(parameters).ok()) return Fail("video_policy");
    SetLocal();
    return !ended_;
  }

  bool Push(void* sample, uint16_t width, uint16_t height, bool demand) {
    // The ABI requires an exclusive close and a single ordered producer.
    // source_ is immutable between creation and close.
    if (!sample) return false;
    if (!connected_.load() || !source_ || !width || !height) {
      cb_.free_sample(sample);
      return false;
    }
    const bool pushed = source_->Push(sample, width, height);
    if (demand_) {
      if (pushed && demand) ++demand_->requests;
      demand_->pulse.store(pushed && demand);
    }
    return pushed;
  }

  bool Signal(uint32_t kind, const std::string& body) {
    if (ended_) return false;
    if (body.find('\0') != std::string::npos) return Fail("invalid_signal");
    if (kind == PDR_ICE) return Candidate(body);
    if (remote_started_ || kind != (sender_ ? PDR_ANSWER : PDR_OFFER) ||
        (sender_ && !local_ready_)) return Fail("unexpected_sdp");
    auto sdp = webrtc::CreateSessionDescription(
        sender_ ? webrtc::SdpType::kAnswer : webrtc::SdpType::kOffer, body);
    if (!sdp || !ValidDescription(*sdp, !sender_, offered_feedback_))
      return Fail("invalid_remote_description");
    remote_started_ = true;
    remote_ufrag_ = sdp->description()->transport_infos().front()
                        .description.ice_ufrag;
    pc_->SetRemoteDescription(
        std::move(sdp),
        webrtc::make_ref_counted<RemoteObserver>([weak = weak_from_this()](bool ok) {
          if (auto self = weak.lock(); self && !self->ended_)
            self->RemoteInstalled(ok);
        }));
    return !ended_;
  }

  void Stats() {
    if (ended_ || stats_pending_) return;
    stats_pending_ = true;
    auto observer = webrtc::make_ref_counted<StatsObserver>(
        [weak = weak_from_this()](const webrtc::RTCStatsReport& report) {
          if (auto self = weak.lock(); self && !self->ended_) {
            self->stats_pending_ = false;
            auto line = Summarize(report, self->relay_.get());
            if (self->demand_) {
              AddCounter(line, "text_controllers", self->demand_->controllers.load());
              AddCounter(line, "text_requests", self->demand_->requests.load());
              AddCounter(line, "text_clusters", self->demand_->clusters.load());
            }
            if (self->repair_) {
              AddCounter(line, "repair_samples", self->repair_->samples.load());
              AddCounter(line, "repair_reports", self->repair_->reports.load());
              AddCounter(line, "repair_missing", self->repair_->missing.load());
              AddCounter(line, "repair_allocation", self->repair_->allocation.load());
              AddCounter(line, "repair_on", self->repair_->on.load());
              AddCounter(line, "repair_off", self->repair_->off.load());
            }
            Emit(self->cb_, PDR_STATS, line);
          }
        });
    pc_->GetStats(observer.get());
  }

  void Shutdown() {
    ended_ = true;
    connected_.store(false);
    if (remote_track_) remote_track_->RemoveSink(sink_.get());
    remote_track_ = nullptr;
    if (pc_) pc_->Close();
    pc_ = nullptr;
    source_ = nullptr;
    sink_.reset();
    factory_ = nullptr;
  }

 private:
  bool Fail(const char* reason) {
    if (!ended_) {
      ended_ = true;
      connected_.store(false);
      Emit(cb_, PDR_ERROR, reason);
    }
    return false;
  }

  void SetLocal() {
    // In this revision the modern observer runs before MaybeStartGathering.
    // Thus a local candidate can never precede its SDP on the reliable stream.
    pc_->SetLocalDescription(webrtc::make_ref_counted<LocalObserver>(
        [weak = weak_from_this()](bool ok) {
          auto self = weak.lock();
          if (!self || self->ended_) return;
          const auto* sdp = self->pc_->local_description();
          if (!ok || !sdp ||
              !ValidDescription(*sdp, self->sender_, self->offered_feedback_)) {
            self->Fail("invalid_local_description");
            return;
          }
          const std::string text = sdp->ToString();
          if (text.empty() || text.size() > kMaxSdp) {
            self->Fail("local_sdp_length");
            return;
          }
          self->local_ready_ = true;
          Emit(self->cb_, self->sender_ ? PDR_OFFER : PDR_ANSWER, text);
        }));
  }

  void RemoteInstalled(bool ok) {
    if (!ok) {
      Fail("set_remote_description");
      return;
    }
    remote_ready_ = true;
    if (!sender_) {
      const auto transceivers = pc_->GetTransceivers();
      if (transceivers.size() != 1 ||
          !transceivers.front()->SetDirectionWithError(Direction::kRecvOnly).ok()) {
        Fail("receive_direction");
        return;
      }
      SetLocal();
    }
    for (auto& candidate : pending_) {
      if (ended_) break;
      Add(std::move(candidate));
    }
    pending_.clear();
  }

  bool Candidate(const std::string& body) {
    if (!remote_started_ || ++remote_candidates_ > kMaxCandidates ||
        body.find_first_of("\r\n") != std::string::npos)
      return Fail("unexpected_candidate");
    auto candidate = webrtc::IceCandidate::Create("0", 0, body);
    std::optional<uint8_t> remote_side;
    if (side_) remote_side = *side_ == 0 ? 1 : 0;
    if (!candidate || !AllowedCandidate(candidate->candidate(), remote_side) ||
        candidate->candidate().username() != remote_ufrag_)
      return Fail("invalid_remote_candidate");
#if defined(PEERDESK_SIMULATION)
    // No DNS lookups or destinations outside the emulated endpoint pair.
    if (!remote_side &&
        (candidate->candidate().protocol() != "udp" ||
         candidate->candidate().address().ipaddr() != remote_ip_))
      return Fail("non_emulated_candidate");
#endif
    if (!remote_ready_) {
      pending_.push_back(std::move(candidate));
    } else {
      Add(std::move(candidate));
    }
    return !ended_;
  }

  void Add(std::unique_ptr<webrtc::IceCandidate> candidate) {
    pc_->AddIceCandidate(std::move(candidate), [weak = weak_from_this()](
                                                   webrtc::RTCError result) {
      if (auto self = weak.lock(); self && !result.ok())
        self->Fail("add_candidate");
    });
  }

  void OnSignalingChange(PC::SignalingState) override {}
  void OnDataChannel(scoped_refptr<webrtc::DataChannelInterface>) override {
    Fail("unexpected_data_channel");
  }
  void OnIceGatheringChange(PC::IceGatheringState state) override {
    if (state == PC::kIceGatheringComplete && !local_candidates_)
      Fail("no_local_candidates");
  }
  void OnIceCandidate(const webrtc::IceCandidate* candidate) override {
    if (ended_) return;
    if (!local_ready_ || !candidate || candidate->sdp_mline_index() != 0 ||
        ++local_candidates_ > kMaxCandidates ||
        !AllowedCandidate(candidate->candidate(), side_)) {
      Fail("invalid_local_candidate");
      return;
    }
    const std::string text = candidate->ToString();
    if (text.empty() || text.size() > kMaxCandidate) {
      Fail("candidate_length");
      return;
    }
    Emit(cb_, PDR_ICE, text);
  }

  void OnConnectionChange(State state) override {
    if (ended_) return;
    connected_.store(state == State::kConnected);
    // M159 publishes standardized ICE before the combined state on the same
    // signaling queue. The legacy ice_connection_state() also covers DTLS.
    // Only an actual network failure may trigger the caller's relay retry.
    if (state == State::kFailed &&
        (!pc_ || pc_->standardized_ice_connection_state() !=
                     PC::kIceConnectionFailed)) {
      Fail("dtls_or_transport_failure");
      return;
    }
    if (state == State::kFailed || state == State::kClosed) ended_ = true;
    const auto name = PC::AsString(state);
    Emit(cb_, PDR_STATE, std::string_view(name.data(), name.size()));
  }
  void OnTrack(scoped_refptr<webrtc::RtpTransceiverInterface> transceiver) override {
    if (ended_) return;
    auto track = transceiver->receiver()->track();
    if (sender_ || remote_track_ || !track ||
        track->kind() != webrtc::MediaStreamTrackInterface::kVideoKind) {
      Fail("unexpected_track");
      return;
    }
    remote_track_ = static_cast<webrtc::VideoTrackInterface*>(track.get());
    remote_track_->AddOrUpdateSink(sink_.get(), webrtc::VideoSinkWants{});
  }

  const PdrCallbacks cb_;
  const bool sender_;
  std::atomic<bool> connected_{false};
  scoped_refptr<DesktopVideoSource> source_;
  scoped_refptr<webrtc::PeerConnectionFactoryInterface> factory_;
  scoped_refptr<PC> pc_;
  scoped_refptr<webrtc::VideoTrackInterface> remote_track_;
  std::unique_ptr<webrtc::VideoSinkInterface<webrtc::VideoFrame>> sink_;
  std::optional<uint8_t> side_;
#if defined(PEERDESK_SIMULATION)
  webrtc::IPAddress remote_ip_;
#endif
  std::shared_ptr<RelayCounters> relay_;
  std::shared_ptr<RepairCounters> repair_;
  TextDemand demand_;
  bool ended_ = false;
  bool local_ready_ = false;
  bool remote_started_ = false;
  bool remote_ready_ = false;
  bool stats_pending_ = false;
  uint32_t offered_feedback_ = 0;
  size_t local_candidates_ = 0;
  size_t remote_candidates_ = 0;
  std::string remote_ufrag_;
  std::vector<std::unique_ptr<webrtc::IceCandidate>> pending_;
};

}  // namespace peerdesk

struct PdrPeer {
  std::unique_ptr<webrtc::Thread> network;
  webrtc::Thread* worker = nullptr;
  std::unique_ptr<webrtc::Thread> signaling;
  std::shared_ptr<peerdesk::DesktopPeer> session;
#if defined(PEERDESK_SIMULATION)
  peerdesk::SimulationGate* gate = nullptr;
  void (*free_sample)(void*) = nullptr;
#endif

  ~PdrPeer() {
    // No Rust callbacks can outlive their context. Withdraw observers and
    // release thread-affine objects first, then drain the posted destruction
    // of the media engine on the combined network/worker thread.
    signaling->BlockingCall([this] {
      session->Shutdown();
      session.reset();
    });
    worker->BlockingCall([] {});
    signaling->Stop();
    if (network) network->Stop();
#if defined(PEERDESK_SIMULATION)
    --gate->peers;
#endif
  }
};

namespace peerdesk {

PdrPeer* CreatePeer(const PdrConfig& config, const PdrCallbacks& callbacks,
                    PeerRuntime runtime) {
  // SSL setup is process-wide in this WebRTC revision. It must not be torn
  // down when just one of several remote desktops disconnects.
  static const bool ssl = webrtc::InitializeSSL();
  if (!ssl || !runtime.network_thread() || !runtime.signaling ||
      config.abi != PDR_ABI || config.sender > 1 || !callbacks.ctx ||
      !callbacks.event || !callbacks.encode || !callbacks.decode ||
      !callbacks.present || !callbacks.free_sample || !callbacks.free_encoded ||
      !callbacks.free_picture) {
    return nullptr;
  }
#if defined(PEERDESK_SIMULATION)
  if (!runtime.gate || runtime.network || config.stun_uri) return nullptr;
#endif
  if (config.sender && (!config.fps || config.fps > 60 || !config.start_bps ||
                        config.start_bps > config.max_bps ||
                        config.max_bps >
                            static_cast<uint32_t>(std::numeric_limits<int>::max()))) {
    return nullptr;
  }
  auto peer = std::make_unique<PdrPeer>();
  peer->worker = runtime.network_thread();
#if defined(PEERDESK_SIMULATION)
  peer->gate = runtime.gate;
  ++peer->gate->peers;
  peer->free_sample = callbacks.free_sample;
#endif
  peer->session = std::make_shared<DesktopPeer>(callbacks, config.sender != 0);
  const bool started = runtime.signaling->BlockingCall(
      [&] { return peer->session->Start(config, runtime); });
  peer->signaling = std::move(runtime.signaling);
  peer->network = std::move(runtime.network);
  return started ? peer.release() : nullptr;
}

}  // namespace peerdesk

extern "C" {

PdrPeer* pdr_create(const PdrConfig* config, const PdrCallbacks* callbacks) {
  if (!config || !callbacks) return nullptr;
#if defined(PEERDESK_SIMULATION)
  // Never allow a real socket or a real task queue to share the fake clock.
  return nullptr;
#else
  peerdesk::PeerRuntime runtime;
  runtime.network = webrtc::Thread::CreateWithSocketServer();
  runtime.signaling = webrtc::Thread::Create();
  if (!runtime.network || !runtime.signaling || !runtime.network->Start() ||
      !runtime.signaling->Start()) {
    return nullptr;
  }
  runtime.factory.env = webrtc::CreateEnvironment();
  return peerdesk::CreatePeer(*config, *callbacks, std::move(runtime));
#endif
}

int32_t pdr_signal(PdrPeer* peer, uint32_t type, const uint8_t* data, size_t len) {
  if (!peer || !data || !len ||
      (type != PDR_OFFER && type != PDR_ANSWER && type != PDR_ICE) ||
      len > (type == PDR_ICE ? peerdesk::kMaxCandidate : peerdesk::kMaxSdp)) {
    return 0;
  }
  // Synchronous admission bounds foreign input. WebRTC's asynchronous
  // completion errors are separately delivered to the consumer as PDR_ERROR.
#if defined(PEERDESK_SIMULATION)
  peerdesk::SimulationCall call(peer->gate);
  if (!call) return 0;
#endif
  const std::string body(reinterpret_cast<const char*>(data), len);
  return peer->signaling->BlockingCall([&] {
    return peer->session->Signal(type, body);
  }) ? 1 : 0;
}

int32_t pdr_push(PdrPeer* peer, void* sample, uint16_t width, uint16_t height,
                 uint32_t text_demand) {
#if defined(PEERDESK_SIMULATION)
  if (!peer) return 0;
  peerdesk::SimulationCall call(peer->gate);
  if (!call) {
    if (sample) peer->free_sample(sample);
    return 0;
  }
#endif
  return peer && peer->session->Push(sample, width, height, text_demand == 1) ? 1 : 0;
}

void pdr_stats(PdrPeer* peer) {
  if (!peer) return;
#if defined(PEERDESK_SIMULATION)
  peerdesk::SimulationCall call(peer->gate);
  if (!call) return;
#endif
  peer->signaling->BlockingCall([peer] { peer->session->Stats(); });
}

void pdr_close(PdrPeer* peer) {
#if defined(PEERDESK_SIMULATION)
  if (!peer) return;
  peerdesk::SimulationCall call(peer->gate);
  // A void close cannot report rejection. Returning to the owner here would
  // free Rust's callback context while the simulated peer still refers to it.
  if (!call) std::abort();
#endif
  delete peer;
}

}  // extern "C"
