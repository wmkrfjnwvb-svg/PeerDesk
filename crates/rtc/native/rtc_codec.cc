#include "peerdesk/rtc_codec.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

#include "api/make_ref_counted.h"
#if defined(PEERDESK_SIMULATION)
#include "api/rtp_packet_info.h"
#include "api/rtp_packet_infos.h"
#endif
#include "api/units/time_delta.h"
#include "api/video/encoded_image.h"
#include "api/video/video_frame_buffer.h"
#include "api/video/video_frame_type.h"
#include "api/video/video_timing.h"
#include "api/video_codecs/h264_profile_level_id.h"
#include "api/video_codecs/sdp_video_format.h"
#include "api/video_codecs/video_codec.h"
#include "api/video_codecs/video_decoder.h"
#include "api/video_codecs/video_encoder.h"
#include "common_video/h264/h264_common.h"
#include "common_video/h264/sps_parser.h"
#include "modules/video_coding/codecs/h264/include/h264_globals.h"
#include "modules/video_coding/codecs/interface/common_constants.h"
#include "modules/video_coding/include/video_codec_interface.h"
#include "modules/video_coding/include/video_error_codes.h"
#include "peerdesk/rtc_decode_backlog.h"
#include "system_wrappers/include/clock.h"

namespace peerdesk {
namespace {
using webrtc::VideoFrame;
using webrtc::VideoFrameBuffer;
using webrtc::VideoFrameType;
using Owner = std::unique_ptr<void, void (*)(void*)>;

void Error(const PdrCallbacks& cb, std::string_view message) {
  cb.event(cb.ctx, PDR_ERROR,
           reinterpret_cast<const uint8_t*>(message.data()), message.size());
}

// The only native buffer type in these two private tracks. No CPU readback:
// the Rust codec knows how to import and release the actual GPU resources.
// WebRTC may drop or copy a VideoFrame before invoking the encoder. Releasing
// the last buffer reference in either case must release the box exactly once.
class DesktopBuffer : public VideoFrameBuffer {
 public:
  enum class Kind { kSample, kPicture };

  DesktopBuffer(Owner owner, const void* context, Kind kind,
                int width, int height)
      : owner_(std::move(owner)),
        context_(context),
        kind_(kind),
        width_(width),
        height_(height) {}

  Type type() const override { return Type::kNative; }
  int width() const override { return width_; }
  int height() const override { return height_; }
  std::string storage_representation() const override { return "PeerDesk-v1"; }
  webrtc::scoped_refptr<webrtc::I420BufferInterface> ToI420() override {
    return nullptr;
  }
  webrtc::scoped_refptr<VideoFrameBuffer> CropAndScale(
      int, int, int, int, int, int) override {
    return nullptr;
  }

  static const void* Borrow(const VideoFrame& frame, const void* context,
                            Kind kind) {
    const auto& buffer = frame.video_frame_buffer();
    // The broadcaster may replace a disabled track with an I420 black frame.
    if (!buffer || buffer->type() != Type::kNative ||
        buffer->storage_representation() != "PeerDesk-v1")
      return nullptr;
    const auto* desktop = static_cast<const DesktopBuffer*>(buffer.get());
    return desktop->kind_ == kind && desktop->context_ == context
               ? desktop->owner_.get()
               : nullptr;
  }

 private:
  const Owner owner_;
  const void* const context_;
  const Kind kind_;
  const int width_;
  const int height_;
};

// Both ends use a single non-interleaved, no-reordering H.264 stream. High
// 5.2 includes Constrained Baseline and Main. The Rust encoder verifies 8-bit
// 4:2:0 and refuses unsupported hardware profiles before submitting the AU.
webrtc::SdpVideoFormat DesktopFormat() {
  return webrtc::SdpVideoFormat("H264", {{"profile-level-id", "640034"},
                                         {"packetization-mode", "1"},
                                         {"level-asymmetry-allowed", "0"}});
}

struct Resolution {
  uint16_t width;
  uint16_t height;
};

// A key access unit is independently decodable. Only inspect its prefix:
// never allocate a vector of NAL offsets proportional to untrusted video data.
// The desktop protocol places the parameter sets and small metadata SEI
// before the first IDR. A delta picture inherits the last accepted SPS.
std::optional<Resolution> KeyResolution(std::span<const uint8_t> data) {
  constexpr size_t kMaxHeader = 64 * 1024;
  const auto prefix = data.first(std::min(data.size(), kMaxHeader));
  std::optional<Resolution> found;
  bool pps = false;
  for (const auto& range : webrtc::H264::FindNaluIndices(prefix)) {
    auto nal = prefix.subspan(range.payload_start_offset, range.payload_size);
    if (nal.empty())
      return std::nullopt;
    const auto type = webrtc::H264::ParseNaluType(nal.front());
    if (type == webrtc::H264::kSps) {
      if (nal.size() < 5 || found)
        return std::nullopt;
      std::string id;
      constexpr std::string_view hex = "0123456789abcdef";
      for (uint8_t byte : nal.subspan(1, 3)) {
        id.push_back(hex[byte >> 4]);
        id.push_back(hex[byte & 15]);
      }
      webrtc::CodecParameterMap profile;
      profile.emplace("profile-level-id", id);
      if (!webrtc::H264IsProfileSubsetOf(profile, DesktopFormat().parameters))
        return std::nullopt;
      const auto sps = webrtc::SpsParser::ParseSps(nal.subspan(1));
      if (!sps || !sps->frame_mbs_only_flag || sps->chroma_format_idc != 1 ||
          !webrtc::H264::IsValidResolution(sps->width, sps->height) ||
          ((sps->width | sps->height) & 1u) != 0)
        return std::nullopt;
      found = Resolution{static_cast<uint16_t>(sps->width),
                         static_cast<uint16_t>(sps->height)};
    } else if (type == webrtc::H264::kPps) {
      pps = true;
    } else if (type == webrtc::H264::kIdr) {
      return pps ? found : std::nullopt;
    } else if (type == webrtc::H264::kSlice) {
      return std::nullopt;
    }
  }
  return std::nullopt;
}

class DesktopEncoder final : public webrtc::VideoEncoder {
 public:
  explicit DesktopEncoder(const PdrCallbacks& cb) : cb_(cb) {}

  EncoderInfo GetEncoderInfo() const override {
    EncoderInfo info;
    info.implementation_name = "PeerDesk H264";
    info.supports_native_handle = true;
    info.preferred_pixel_formats = {VideoFrameBuffer::Type::kNative};
    info.requested_resolution_alignment = 2;
    // The actual Rust backend can change during the session. Keep WebRTC's
    // conservative defaults for overshoot protection and CPU measurement.
    info.is_hardware_accelerated = false;
    info.has_trusted_rate_controller = false;
    return info;
  }

  int InitEncode(const webrtc::VideoCodec* settings, const Settings&) override {
    if (!settings || settings->codecType != webrtc::kVideoCodecH264 ||
        !settings->IsSinglecast() || !settings->maxFramerate ||
        !webrtc::H264::IsValidResolution(settings->width, settings->height))
      return WEBRTC_VIDEO_CODEC_ERR_PARAMETER;
    max_fps_ = settings->maxFramerate;
    fps_ = max_fps_;
    bps_ = static_cast<uint32_t>(std::min<uint64_t>(
        uint64_t{settings->startBitrate} * 1000,
        std::numeric_limits<uint32_t>::max()));
    bandwidth_ = bps_;
    first_us_.reset();
    previous_us_.reset();
    key_request_us_.reset();
    has_reference_ = false;
    drop_next_ = false;
    return WEBRTC_VIDEO_CODEC_OK;
  }

  int32_t RegisterEncodeCompleteCallback(
      webrtc::EncodedImageCallback* callback) override {
    callback_ = callback;
    return WEBRTC_VIDEO_CODEC_OK;
  }

  int32_t Release() override {
    callback_ = nullptr;
    max_fps_ = 0;
    return WEBRTC_VIDEO_CODEC_OK;
  }

  void SetRates(const RateControlParameters& rates) override {
    // Use the actual adjusted video allocation. The link allocation is useful
    // for estimating burst cost but does not grant additional encoder bits.
    bps_ = rates.bitrate.get_sum_bps();
    bandwidth_ = static_cast<uint32_t>(std::clamp<int64_t>(
        rates.bandwidth_allocation.bps_or(bps_), bps_,
        std::numeric_limits<uint32_t>::max()));
    fps_ = std::isfinite(rates.framerate_fps) && rates.framerate_fps > 0
               ? std::min(rates.framerate_fps, max_fps_)
               : max_fps_;
  }

  int32_t Encode(const VideoFrame& frame,
                 const std::vector<VideoFrameType>* types) override {
    if (!callback_ || max_fps_ == 0)
      return WEBRTC_VIDEO_CODEC_UNINITIALIZED;
    auto type = types && !types->empty() ? types->front()
                                         : VideoFrameType::kVideoFrameDelta;
    if (type == VideoFrameType::kVideoFrameKey ||
        (!has_reference_ && !key_request_us_))
      key_request_us_ = frame.timestamp_us();
    const void* sample =
        DesktopBuffer::Borrow(frame, cb_.ctx, DesktopBuffer::Kind::kSample);
    const bool skip = std::exchange(drop_next_, false) && !key_request_us_;
    // FrameEncodeMetadataWriter also accounts for skipped submissions below.
    if (!sample || !bps_ || skip || type == VideoFrameType::kEmptyFrame)
      return WEBRTC_VIDEO_CODEC_OK;

    if (!first_us_)
      first_us_ = frame.timestamp_us();
    PdrEncoded out{};
    const int rc = cb_.encode(cb_.ctx, sample, frame.rtp_timestamp(),
                              frame.timestamp_us(), key_request_us_.has_value(),
                              bps_, fps_, bandwidth_, &out);
    Owner packet(out.owner, cb_.free_encoded);
    // A hardware encoder can complete A while submitting B. WebRTC's bounded
    // FrameEncodeMetadataWriter matches B later by timestamp and accounts for
    // skipped submissions once a newer output arrives. Don't double-count or
    // announce B as lost while it is still in flight.
    if (rc == 0)
      return WEBRTC_VIDEO_CODEC_OK;
    if (rc != 1 || !packet || !out.data || !out.len ||
        !webrtc::H264::IsValidResolution(out.width, out.height)) {
      Error(cb_, "h264-encode");
      return WEBRTC_VIDEO_CODEC_ERROR;
    }
    if (out.capture_us < *first_us_ || out.capture_us > frame.timestamp_us() ||
        (previous_us_ && out.capture_us <= *previous_us_)) {
      // The old backend can still be finishing a frame across an encoder
      // rebuild. Never reference that frame in this new stream.
      RecoverReference(frame.timestamp_us());
      return WEBRTC_VIDEO_CODEC_OK;
    }
    if (out.key) {
      const auto size = KeyResolution({out.data, out.len});
      if (!size || size->width != out.width || size->height != out.height) {
        Error(cb_, "h264-sps");
        return WEBRTC_VIDEO_CODEC_ERROR;
      }
    } else if (!has_reference_) {
      RecoverReference(frame.timestamp_us());
      return WEBRTC_VIDEO_CODEC_OK;
    }

    webrtc::EncodedImage image;
    image.SetEncodedData(webrtc::EncodedImageBuffer::Create(out.data, out.len));
    image.SetRtpTimestamp(out.rtp_timestamp);
    image.capture_time_ms_ = out.capture_us / 1000;
    image._encodedWidth = out.width;
    image._encodedHeight = out.height;
    image.qp_ = out.qp >= 0 && out.qp <= 51 ? out.qp : -1;
    image.set_frame_type(out.key ? VideoFrameType::kVideoFrameKey
                                : VideoFrameType::kVideoFrameDelta);
    // M159 treats a zero minimum and a small positive maximum as an
    // interactive stream. Its RTP sender retains the hint across deltas.
    // Re-arm on every IDR, including after codec and stream restarts.
    if (out.key) {
      image.SetPlayoutDelay(webrtc::VideoPlayoutDelay(
          webrtc::TimeDelta::Zero(), webrtc::TimeDelta::Millis(20)));
    }
    image.SetSimulcastIndex(0);
    image.set_end_of_temporal_unit(true);
    webrtc::CodecSpecificInfo info{};
    info.codecType = webrtc::kVideoCodecH264;
    auto& h264 = info.codecSpecific.H264;
    h264.packetization_mode = webrtc::H264PacketizationMode::NonInterleaved;
    h264.temporal_idx = webrtc::kNoTemporalIdx;
    h264.idr_frame = out.key != 0;
    h264.base_layer_sync = false;
    const auto result = callback_->OnEncodedImage(image, &info);
    if (result.error != webrtc::EncodedImageCallback::Result::OK) {
      RecoverReference(frame.timestamp_us());
    } else {
      // M159's RtpVideoSender returns a frame id with StartTimestamp added.
      // Rust tracks the original RTP timestamp, before that stream offset.
      const uint32_t stamp = out.rtp_timestamp;
      const uint8_t accepted[] = {
          static_cast<uint8_t>(stamp >> 24), static_cast<uint8_t>(stamp >> 16),
          static_cast<uint8_t>(stamp >> 8), static_cast<uint8_t>(stamp)};
      cb_.event(cb_.ctx, PDR_ACCEPTED, accepted, sizeof(accepted));
      previous_us_ = out.capture_us;
      has_reference_ = true;
      // A request received while an earlier IDR is in flight must survive
      // that completion. Rust merges requests for the same pending IDR.
      if (out.key && key_request_us_ && out.capture_us >= *key_request_us_)
        key_request_us_.reset();
      drop_next_ = result.drop_next_frame;
    }
    return WEBRTC_VIDEO_CODEC_OK;
  }

 private:
  void RecoverReference(int64_t capture_us) {
    // For a still screen no new source change may arrive. Invalidate queued
    // deltas and wake the same source to service the IDR request.
    has_reference_ = false;
    if (!key_request_us_)
      key_request_us_ = capture_us;
    cb_.event(cb_.ctx, PDR_REFRESH, nullptr, 0);
  }

  const PdrCallbacks cb_;
  webrtc::EncodedImageCallback* callback_ = nullptr;
  double max_fps_ = 0;
  double fps_ = 0;
  uint32_t bps_ = 0;
  uint32_t bandwidth_ = 0;
  bool has_reference_ = false;
  bool drop_next_ = false;
  std::optional<int64_t> key_request_us_;
  std::optional<int64_t> first_us_;
  std::optional<int64_t> previous_us_;
};

#if defined(PEERDESK_SIMULATION)
// M159 records receiver payload processing, including any recovery, on
// this peer's clock. Missing metadata must not look like zero wait.
std::string PacketTiming(const webrtc::EncodedImage& input, int64_t entry_us) {
  const auto& infos = input.PacketInfos();
  size_t valid = 0;
  size_t tails = 0;
  uint32_t tail_ssrc = 0;
  uint16_t tail_seq = 0;
  int64_t first = std::numeric_limits<int64_t>::max();
  int64_t last = std::numeric_limits<int64_t>::min();
  for (const auto& packet : infos) {
    if (packet.rtp_timestamp() != input.RtpTimestamp() ||
        !packet.receive_time().IsFinite())
      continue;
    const int64_t t = packet.receive_time().us();
    if (t > entry_us) continue;
    ++valid;
    first = std::min(first, t);
    if (t > last) {
      tails = 1;
      last = t;
      tail_ssrc = packet.ssrc();
      tail_seq = packet.sequence_number();
    } else if (t == last) {
      ++tails;
    }
  }
  std::string fields = " decode_in_us=" + std::to_string(entry_us) +
                       " packet_infos=" + std::to_string(infos.size()) +
                       " packet_valid=" + std::to_string(valid);
  if (valid > 0 && valid == infos.size()) {
    fields += " rx_first_us=" + std::to_string(first) +
              " rx_last_us=" + std::to_string(last) +
              " tail_count=" + std::to_string(tails);
    // FlexFEC can recover multiple packets on one clock tick. Only a
    // unique latest packet identifies a tail; its repair path is unknown.
    if (tails == 1) {
      fields += " tail_ssrc=" + std::to_string(tail_ssrc) +
                " tail_seq=" + std::to_string(tail_seq);
    }
  }
  return fields;
}
#endif

// Decoder-local only. The idle check uses presence, never equality, across
// frames. This 16-bit ID wraps independently of the sender's stamp and RTP.
constexpr uint16_t NextDecodedId(uint16_t last) {
  uint16_t id = static_cast<uint16_t>(last + 1);
  if (id == VideoFrame::kNotSetId) ++id;
  return id;
}
static_assert(NextDecodedId(std::numeric_limits<uint16_t>::max()) == 1);

class DesktopDecoder final : public webrtc::VideoDecoder {
 public:
  DesktopDecoder(const PdrCallbacks& cb, const webrtc::Environment& env)
      : cb_(cb), env_(env) {}

  bool Configure(const Settings& settings) override {
    size_.reset();
    backlog_ = {};
    configured_ = settings.codec_type() == webrtc::kVideoCodecH264;
    return configured_;
  }

  int32_t RegisterDecodeCompleteCallback(
      webrtc::DecodedImageCallback* callback) override {
    callback_ = callback;
    return WEBRTC_VIDEO_CODEC_OK;
  }

  int32_t Release() override {
    configured_ = false;
    callback_ = nullptr;
    size_.reset();
    backlog_ = {};
    return WEBRTC_VIDEO_CODEC_OK;
  }

  DecoderInfo GetDecoderInfo() const override {
    DecoderInfo info;
    info.implementation_name = "PeerDesk H264";
    return info;
  }

  int32_t Decode(const webrtc::EncodedImage& input,
                 int64_t render_time_ms) override {
#if defined(PEERDESK_SIMULATION)
    const int64_t entry_us = env_.clock().TimeInMicroseconds();
#endif
    const int32_t status = DecodeFrame(input, render_time_ms);
#if defined(PEERDESK_SIMULATION)
    // Observe the actual received header extension independently of SDP.
    // Delta frames may omit it. Preserve the native decode result below.
    const auto hint = input.PlayoutDelay();
    const std::string observation =
        "sim_playout=" + std::to_string(input.RtpTimestamp()) +
        " min_ms=" + std::to_string(hint ? hint->min().ms() : -1) +
        " max_ms=" + std::to_string(hint ? hint->max().ms() : -1) +
        " render_ms=" + std::to_string(render_time_ms) +
        " decode_status=" + std::to_string(status) + PacketTiming(input, entry_us);
    cb_.event(cb_.ctx, PDR_STATS,
              reinterpret_cast<const uint8_t*>(observation.data()),
              observation.size());
    // Count at the one native return boundary. This includes failures before
    // the Rust call, Rust errors, and rejected output. An asynchronous decoder
    // that accepted the input without yielding a picture returns OK.
    if (status < 0) {
      constexpr std::string_view rejected = "sim_decode_rejected=1";
      cb_.event(cb_.ctx, PDR_STATS,
                reinterpret_cast<const uint8_t*>(rejected.data()),
                rejected.size());
    }
#endif
    return status;
  }

 private:
  int32_t DecodeFrame(const webrtc::EncodedImage& input, int64_t render_time_ms) {
    if (!configured_ || !callback_)
      return WEBRTC_VIDEO_CODEC_UNINITIALIZED;
    if (!input.data() || !input.size() || input.size() > 32 * 1024 * 1024)
      return LostReference();
    if (input.IsKey())
      size_ = KeyResolution({input.data(), input.size()});
    if (!size_ || (input._encodedWidth && input._encodedWidth != size_->width) ||
        (input._encodedHeight && input._encodedHeight != size_->height))
      return LostReference();

    const int64_t begin_us = env_.clock().TimeInMicroseconds();
    if (const auto discarded = backlog_.Inspect(input, begin_us)) {
      // M159 clears the decoder timestamp map on NO_OUTPUT, asks for a key
      // and drains dependent deltas. Do not also send our own PLI. No codec
      // was invoked, so report this separately from real decode failures.
      size_.reset();
      const std::string event =
          "decode_catchup_discard=1 rtp=" + std::to_string(input.RtpTimestamp()) +
          " blocked_us=" + std::to_string(discarded->blocked_us) +
          " waiting_at_resume_us=" +
          std::to_string(discarded->waiting_at_resume_us);
      cb_.event(cb_.ctx, PDR_STATS,
                reinterpret_cast<const uint8_t*>(event.data()), event.size());
      return WEBRTC_VIDEO_CODEC_NO_OUTPUT;
    }

    PdrDecoded out{};
    const int rc = cb_.decode(cb_.ctx, input.data(), input.size(), size_->width,
                              size_->height, input.RtpTimestamp(), input.IsKey(),
                              render_time_ms, &out);
    const int64_t end_us = env_.clock().TimeInMicroseconds();
    Owner picture(out.owner, cb_.free_picture);
    // Keep WebRTC's capture-to-render mapping for asynchronous decoders. A
    // subsequent output may belong to the previous access unit. NO_OUTPUT
    // would flush all pending decoder timestamps in VCMGenericDecoder.
    if (rc == 0) {
      backlog_.Completed(input, begin_us, end_us, std::nullopt);
      return WEBRTC_VIDEO_CODEC_OK;
    }
    if (rc != 1 || !picture || out.width != size_->width ||
        out.height != size_->height)
      return LostReference();

    auto buffer = webrtc::make_ref_counted<DesktopBuffer>(
        std::move(picture), cb_.ctx, DesktopBuffer::Kind::kPicture, out.width,
        out.height);
    // An untracked device output can share the current render slot without
    // belonging to it. A known delayed output retains its original RTP time.
    const bool attributed = out.attributed == 1;
    if (attributed) last_decoded_id_ = NextDecodedId(last_decoded_id_);
    VideoFrame frame = VideoFrame::Builder()
                           .set_video_frame_buffer(buffer)
                           .set_rtp_timestamp(out.rtp_timestamp)
                           .set_id(attributed ? last_decoded_id_
                                              : VideoFrame::kNotSetId)
                           .build();
    const int32_t status = callback_->Decoded(frame);
    if (status == WEBRTC_VIDEO_CODEC_OK) {
      std::optional<uint32_t> origin;
      if (attributed) origin = out.rtp_timestamp;
      backlog_.Completed(input, begin_us, end_us, origin);
    } else {
      backlog_.LostReference();
    }
    return status;
  }

  int32_t LostReference() {
    // Let the receive stream schedule recovery. Never display a delta based
    // on a damaged reference or terminate the entire session on a lost AU.
    size_.reset();
    backlog_.LostReference();
    return WEBRTC_VIDEO_CODEC_ERROR;
  }

  const PdrCallbacks cb_;
  const webrtc::Environment env_;
  DecodeBacklog backlog_;
  uint16_t last_decoded_id_ = VideoFrame::kNotSetId;
  webrtc::DecodedImageCallback* callback_ = nullptr;
  bool configured_ = false;
  std::optional<Resolution> size_;
};

template <typename Factory, typename Codec, typename Adapter>
class DesktopFactory final : public Factory {
 public:
  explicit DesktopFactory(const PdrCallbacks& callbacks) : cb_(callbacks) {}
  std::vector<webrtc::SdpVideoFormat> GetSupportedFormats() const override {
    return {DesktopFormat()};
  }
  std::unique_ptr<Codec> Create(const webrtc::Environment& env,
                                const webrtc::SdpVideoFormat& format) override {
    if (!SupportsDesktopFormat(format))
      return nullptr;
    if constexpr (std::is_same_v<Adapter, DesktopDecoder>) {
      return std::make_unique<Adapter>(cb_, env);
    } else {
      return std::make_unique<Adapter>(cb_);
    }
  }

 private:
  const PdrCallbacks cb_;
};

class DesktopSink final : public webrtc::VideoSinkInterface<VideoFrame> {
 public:
  explicit DesktopSink(const PdrCallbacks& cb) : cb_(cb) {}

  void OnFrame(const VideoFrame& frame) override {
    if (const auto* picture = DesktopBuffer::Borrow(
            frame, cb_.ctx, DesktopBuffer::Kind::kPicture)) {
      // The Rust sink clones a shared picture before returning. There is no
      // additional playout timer or unbounded output queue here.
      cb_.present(cb_.ctx, picture);
    }
  }

 private:
  const PdrCallbacks cb_;
};

}  // namespace

bool SupportsDesktopFormat(const webrtc::SdpVideoFormat& format) {
  const auto expected = DesktopFormat();
  return expected.IsSameCodec(format) &&
         webrtc::H264IsSameProfileAndLevel(expected.parameters,
                                           format.parameters);
}

DesktopVideoSource::DesktopVideoSource(const webrtc::Environment& env,
                                       const PdrCallbacks& callbacks)
    : webrtc::VideoTrackSource(false), env_(env), callbacks_(callbacks) {
  SetState(kLive);
}

void DesktopVideoSource::RequestRefreshFrame() {
  callbacks_.event(callbacks_.ctx, PDR_REFRESH, nullptr, 0);
}

bool DesktopVideoSource::Push(void* sample, uint16_t width, uint16_t height) {
  Owner owned(sample, callbacks_.free_sample);
  if (!owned || !width || !height || !broadcaster_.frame_wanted())
    return false;

  // The source clock is also the PeerConnection clock. WebRTC computes the
  // RTP timestamp from capture NTP in whole milliseconds. Reject a duplicate
  // slot before enqueueing, leaving the newest pending desktop at the source.
  const auto now = env_.clock().CurrentTime();
  if (last_submission_ms_ && now.ms() <= *last_submission_ms_)
    return false;
  auto buffer = webrtc::make_ref_counted<DesktopBuffer>(
      std::move(owned), callbacks_.ctx, DesktopBuffer::Kind::kSample, width,
      height);
  last_submission_ms_ = now.ms();
  broadcaster_.OnFrame(VideoFrame::Builder()
                           .set_video_frame_buffer(buffer)
                           .set_timestamp_us(now.us())
                           .build());
  return true;
}

webrtc::scoped_refptr<DesktopVideoSource> MakeSource(
    const webrtc::Environment& env,
    const PdrCallbacks& callbacks) {
  return webrtc::make_ref_counted<DesktopVideoSource>(env, callbacks);
}

std::unique_ptr<webrtc::VideoEncoderFactory> MakeEncoders(
    const webrtc::Environment&,
    const PdrCallbacks& callbacks) {
  return std::make_unique<DesktopFactory<webrtc::VideoEncoderFactory,
                                         webrtc::VideoEncoder, DesktopEncoder>>(
      callbacks);
}

std::unique_ptr<webrtc::VideoDecoderFactory> MakeDecoders(
    const webrtc::Environment&,
    const PdrCallbacks& callbacks) {
  return std::make_unique<DesktopFactory<webrtc::VideoDecoderFactory,
                                         webrtc::VideoDecoder, DesktopDecoder>>(
      callbacks);
}

std::unique_ptr<webrtc::VideoSinkInterface<webrtc::VideoFrame>> MakeSink(
    const webrtc::Environment&,
    const PdrCallbacks& callbacks) {
  return std::make_unique<DesktopSink>(callbacks);
}

}  // namespace peerdesk
