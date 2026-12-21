#include "peerdesk/rtc_relay.h"

#include <algorithm>
#include <array>
#include <cerrno>
#include <cstddef>
#include <cstring>
#include <iterator>
#include <optional>
#include <span>
#include <string>
#include <utility>
#include <vector>

#include "absl/strings/string_view.h"
#include "api/candidate.h"
#include "api/units/time_delta.h"
#include "p2p/base/basic_packet_socket_factory.h"
#include "p2p/base/connection.h"
#include "p2p/base/p2p_constants.h"
#include "p2p/base/port.h"
#include "p2p/base/port_allocator.h"
#include "p2p/base/port_interface.h"
#include "rtc_base/async_packet_socket.h"
#include "rtc_base/ip_address.h"
#include "rtc_base/net_helper.h"
#include "rtc_base/network.h"
#include "rtc_base/network/received_packet.h"
#include "rtc_base/network/sent_packet.h"
#include "rtc_base/socket.h"
#include "rtc_base/socket_address.h"
#include "rtc_base/socket_server.h"

namespace peerdesk {
namespace {

using webrtc::AsyncPacketSocket;
using webrtc::AsyncSocketPacketOptions;
using webrtc::Candidate;
using webrtc::Connection;
using webrtc::IceCandidateType;
using webrtc::IPAddress;
using webrtc::Port;
using webrtc::ReceivedIpPacket;
using webrtc::SentPacketInfo;
using webrtc::SocketAddress;

// 与 core/src/relay.rs 和 net/src/service.rs 一致。kMaxDatagram 是服务端
// 接收上限；路径 MTU 由上层限制，不能把这个上限直接当成分片目标。
constexpr size_t kRelayHeader = 17;
constexpr size_t kMaxDatagram = 2048;
constexpr uint32_t kTestNet = 0xc0000200u;  // RFC 5737, 192.0.2.0/24
constexpr int kIcePort = 49152;
constexpr auto kKeepalive = webrtc::TimeDelta::Seconds(5);
constexpr std::array kRegistrationDelays{webrtc::TimeDelta::Millis(200),
                                         webrtc::TimeDelta::Millis(400)};
constexpr size_t kPeriodic = kRegistrationDelays.size() + 1;

// 只给 ICE 用的一对逻辑地址。中继没有为两端各开一个 TURN 端口，不能
// 直接公布中继监听地址，更不能公布本机地址。实际 sendto 只用 server。
SocketAddress LogicalAddress(uint8_t side) {
  return SocketAddress(IPAddress(kTestNet + 1u + side), kIcePort);
}

struct Binding {
  webrtc::Environment env;
  webrtc::Thread* network;
  PdrRelay grant;
  PdrCallbacks callbacks;
  SocketAddress server;
  std::shared_ptr<RelayCounters> counters;
  IPAddress local_ip;

  void Error(const std::string& text) const {
    callbacks.event(callbacks.ctx, PDR_ERROR,
                    reinterpret_cast<const uint8_t*>(text.data()), text.size());
  }
};

std::optional<IPAddress> ServerIP(const PdrRelay& relay) {
  if (relay.ip_len == 4) {
    if (relay.ip[0] == 0 || relay.ip[0] >= 224) {
      return std::nullopt;
    }
    in_addr address{};
    std::memcpy(&address, relay.ip, sizeof(address));
    return IPAddress(address);
  }
  if (relay.ip_len == 16 && relay.ip[0] != 0xff) {
    in6_addr address{};
    std::memcpy(&address, relay.ip, sizeof(address));
    const IPAddress ip(address);
    // 票据没有 IPv6 scope id。IPv4 必须按 4 字节规范地址传入。
    if (!webrtc::IPIsAny(ip) && !webrtc::IPIsLinkLocal(ip) &&
        !webrtc::IPIsV4Mapped(ip)) {
      return ip;
    }
  }
  return std::nullopt;
}

class MediaPort final : public Port {
 public:
  MediaPort(PortParametersRef args,
            const Binding& binding,
            std::unique_ptr<AsyncPacketSocket> socket)
      : Port(std::move(args), IceCandidateType::kRelay, 0, 0),
        binding_(binding),
        peer_(LogicalAddress(binding.grant.side ^ 1)),
        socket_(std::move(socket)) {
    // Session 独占端口，生命周期到网络线程上的 Session 析构。不能让
    // Port::DestroyIfDead 的延迟任务在空闲时自行删除这个对象。
    KeepAliveUntilPruned();
    socket_->RegisterReceivedPacketCallback(
        [this](AsyncPacketSocket*, const ReceivedIpPacket& p) { Receive(p); });
    socket_->SubscribeSentPacket(
        this, [this](AsyncPacketSocket* s, const SentPacketInfo& info) {
          OnSentPacket(s, info);
        });
    socket_->SubscribeReadyToSend(this, [this](AsyncPacketSocket*) {
      if (!stopped_) {
        OnReadyToSend();
      }
    });
    socket_->SubscribeCloseEvent(this, [this](AsyncPacketSocket*, int) {
      Fail("relay-socket-closed");
    });
  }

  ~MediaPort() override {
    // M159 Port::~Port 先关闭 Connection 再撤销弱引用。提早调用
    // CancelPendingTasks 会令 Connection::Shutdown 失去所需的 port。
    // 析构和保活任务都在同一网络线程，这里只撤下套接字回调。
    Stop();
    socket_->DeregisterReceivedPacketCallback();
    socket_->UnsubscribeSentPacket(this);
    socket_->UnsubscribeReadyToSend(this);
    socket_->UnsubscribeCloseEvent(this);
  }

  void PrepareAddress() override {
    if (stopped_ || !Candidates().empty()) {
      return;
    }
    Register();
    if (!stopped_) {
      const SocketAddress local = LogicalAddress(binding_.grant.side);
      AddAddress(local, local, SocketAddress(), webrtc::UDP_PROTOCOL_NAME,
                 webrtc::UDP_PROTOCOL_NAME, "", IceCandidateType::kRelay,
                 webrtc::ICE_TYPE_PREFERENCE_RELAY_UDP, 0, "", true);
    }
  }

  void Stop() { stopped_ = true; }
  bool active() const { return !stopped_; }

  bool SupportsProtocol(absl::string_view protocol) const override {
    return protocol == webrtc::UDP_PROTOCOL_NAME;
  }

  webrtc::ProtocolType GetProtocol() const override { return webrtc::PROTO_UDP; }

  Connection* CreateConnection(const Candidate& remote,
                               CandidateOrigin origin) override {
    // 对方的 ICE 检查可能比信令候选先到。只有本端口已验证的 STUN
    // 请求可以产生这个 peer-reflexive 候选，不能接受来自 SDP 的任意地址。
    if (stopped_ || Candidates().empty() || remote.address() != peer_ ||
        !SupportsProtocol(remote.protocol()) ||
        !(remote.is_relay() ||
          (remote.is_prflx() && origin == ORIGIN_THIS_PORT))) {
      return nullptr;
    }
    Connection* connection =
        new webrtc::ProxyConnection(env(), NewWeakPtr(), 0, remote);
    AddOrReplaceConnection(connection);
    return connection;
  }

  int SetOption(webrtc::Socket::Option opt, int value) override {
    return socket_->SetOption(opt, value);
  }
  int GetOption(webrtc::Socket::Option opt, int* value) override {
    return socket_->GetOption(opt, value);
  }
  int GetError() override { return error_; }

  int SendTo(std::span<const uint8_t> payload,
             const SocketAddress& address,
             const AsyncSocketPacketOptions& options,
             bool /* is_media */) override {
    if (stopped_ || address != peer_ || payload.empty()) {
      error_ = EINVAL;
      return -1;
    }
    if (payload.size() > kMaxDatagram - kRelayHeader) {
      error_ = EMSGSIZE;
      return -1;
    }
    AsyncSocketPacketOptions opts(options);
    CopyPortInformationToPacketInfo(&opts.info_signaled_after_sent);
    opts.info_signaled_after_sent.turn_overhead_bytes = kRelayHeader;
    // PeerDesk 中继未转发 ECN 位，不能让接收端把第二跳当成端到端 ECN。
    opts.ect_1 = false;
    const size_t size = payload.size() + kRelayHeader;
    std::array<uint8_t, kMaxDatagram> packet;
    Wrap(packet, payload);
    sent_.reset();
    const int result =
        socket_->SendTo(packet.data(), size, binding_.server, opts);
    if (result != static_cast<int>(size)) {
      error_ = result < 0 ? socket_->GetError() : EIO;
      sent_.reset();
      return -1;
    }
    binding_.counters->tx_bytes.fetch_add(size, std::memory_order_relaxed);
    binding_.counters->tx_packets.fetch_add(1, std::memory_order_relaxed);
    error_ = 0;
    if (sent_) {
      const auto info = *sent_;
      sent_.reset();
      NotifySentPacket(info);
    }
    return static_cast<int>(payload.size());
  }

  void OnSentPacket(AsyncPacketSocket*, const SentPacketInfo& info) override {
    // 此版本的 AsyncUDPSocket::SendTo 连 sendto 失败时都会同步通知。
    // 仅当实际交网成功才把原始 packet_id 和时间返回给 WebRTC。
    sent_ = info;
  }

 private:
  void Fail(const std::string& reason) {
    if (!stopped_) {
      Stop();
      binding_.Error(reason);
    }
  }

  void Wrap(std::span<uint8_t> packet,
            std::span<const uint8_t> payload) const {
    const auto& grant = binding_.grant;
    std::copy(std::begin(grant.session), std::end(grant.session), packet.begin());
    packet[16] = grant.side;
    std::copy(payload.begin(), payload.end(), packet.subspan(kRelayHeader).begin());
  }

  void ScheduleRegistration(webrtc::TimeDelta delay, size_t attempt) {
    thread()->PostDelayedTask(
        [weak = NewWeakPtr(), attempt] {
          if (weak) {
            static_cast<MediaPort*>(weak.get())->Register(attempt);
          }
        },
        delay);
  }

  void Register(size_t attempt = 0) {
    if (stopped_) {
      return;
    }
    // 登记是单向 UDP，首次丢失不能等 5 秒才恢复。仅在首次登记阶段补发
    // 两次。ICE 已验证对端的响应即停止补发，不能用任意入站包代替验证。
    if (attempt > 0 && attempt < kPeriodic) {
      const Connection* connection = GetConnection(peer_);
      if (connection && connection->writable()) {
        ScheduleRegistration(kKeepalive, kPeriodic);
        return;
      }
    }
    std::array<uint8_t, kRelayHeader + sizeof(PdrRelay::ticket)> packet;
    Wrap(packet, binding_.grant.ticket);
    const int sent = socket_->SendTo(packet.data(), packet.size(),
                                     binding_.server, AsyncSocketPacketOptions());
    sent_.reset();  // 登记包不参与媒体送达率计算。
    if (sent == static_cast<int>(packet.size())) {
      binding_.counters->registration_bytes.fetch_add(
          packet.size(), std::memory_order_relaxed);
    } else if (Candidates().empty()) {
      Fail("relay-register");
      return;
    }
    if (attempt < kRegistrationDelays.size()) {
      ScheduleRegistration(kRegistrationDelays[attempt], attempt + 1);
    } else {
      // 达到补发上限后只做周期保活。能否建连、何时断开仍由 ICE 判定。
      ScheduleRegistration(kKeepalive, kPeriodic);
    }
  }

  void Receive(const ReceivedIpPacket& incoming) {
    const auto bytes = incoming.payload();
    const auto& grant = binding_.grant;
    if (stopped_ || incoming.source_address() != binding_.server ||
        bytes.size() <= kRelayHeader || bytes.size() > kMaxDatagram ||
        bytes[16] != (grant.side ^ 1) ||
        !std::equal(std::begin(grant.session), std::end(grant.session),
                    bytes.begin())) {
      return;
    }
    const auto payload = bytes.subspan(kRelayHeader);
    if (payload.size() == 13 && std::memcmp(payload.data(), "PDNOTE01", 8) == 0) {
      uint32_t seconds = 0;
      for (const uint8_t byte : payload.subspan(9)) {
        seconds = (seconds << 8) | byte;
      }
      Fail(payload[8] == 1
               ? "relay-quota retry_seconds=" + std::to_string(seconds)
               : "relay-unknown-notice");
      return;
    }
    binding_.counters->rx_bytes.fetch_add(bytes.size(), std::memory_order_relaxed);
    binding_.counters->rx_packets.fetch_add(1, std::memory_order_relaxed);
    const ReceivedIpPacket logical(payload, peer_, incoming.arrival_time());
    if (Connection* connection = GetConnection(peer_)) {
      connection->OnReadPacket(logical);
    } else {
      Port::OnReadPacket(logical, webrtc::PROTO_UDP);
    }
  }

  const Binding& binding_;
  const SocketAddress peer_;
  std::unique_ptr<AsyncPacketSocket> socket_;
  std::optional<SentPacketInfo> sent_;
  bool stopped_ = false;
  int error_ = 0;
};

class MediaSession final : public webrtc::PortAllocatorSession {
 public:
  MediaSession(std::shared_ptr<const Binding> binding,
               absl::string_view name,
               int component,
               absl::string_view username,
               absl::string_view password,
               uint32_t flags,
               uint64_t tiebreaker,
               bool first)
      : PortAllocatorSession(name, component, username, password, flags),
        binding_(std::move(binding)),
        tiebreaker_(tiebreaker),
        first_(first),
        sockets_(binding_->network->socketserver()),
        interface_("peerdesk", "PeerDesk relay", IPAddress(kTestNet), 24) {
    interface_.AddIP(LogicalAddress(binding_->grant.side).ipaddr());
  }

  void SetCandidateFilter(uint32_t filter) override {
    allowed_ = filter == webrtc::CF_RELAY;
    if (!allowed_ && port_) {
      port_->Stop();
    }
  }

  void StartGettingPorts() override {
    if (done_) {
      return;
    }
    if (!first_ || !allowed_ || component() != webrtc::ICE_CANDIDATE_COMPONENT_DEFAULT) {
      Abort("relay-requires-new-grant");
      return;
    }
    // Real UDP uses the system route. The emulated socket server needs its
    // actual local endpoint address, separate from the virtual ICE candidate.
    const SocketAddress local(binding_->local_ip, 0);
    auto socket = sockets_.CreateUdpSocket(binding_->env, local, 0, 0);
    if (!socket) {
      Abort("relay-bind");
      return;
    }

    Port::PortParametersRef args{
        .env = binding_->env,
        .network_thread = binding_->network,
        .socket_factory = &sockets_,
        .network = &interface_,
        .ice_username_fragment = ice_ufrag(),
        .ice_password = ice_pwd(),
        .content_name = content_name(),
        .component = component(),
        .generation = generation(),
        .ice_tiebreaker = tiebreaker_,
        .callbacks = {},
    };
    port_ = std::make_unique<MediaPort>(std::move(args), *binding_, std::move(socket));
    port_->PrepareAddress();
    done_ = true;
    if (Ready()) {
      NotifyPortReady(this, port_.get());
      NotifyCandidatesReady(this, port_->Candidates());
    }
    NotifyCandidatesAllocationDone(this);
  }

  void ClearGettingPorts() override { StopGettingPorts(); }
  void StopGettingPorts() override { done_ = true; }
  bool IsGettingPorts() override { return false; }  // 同步分配，不做后台搜集。
  bool IsStopped() const override { return done_; }
  bool CandidatesAllocationDone() const override { return done_; }

  void PruneAllPorts() override {
    if (port_) {
      port_->Stop();
    }
  }

  std::vector<webrtc::PortInterface*> ReadyPorts() const override {
    if (Ready()) {
      return {port_.get()};
    }
    return {};
  }

  std::vector<Candidate> ReadyCandidates() const override {
    if (Ready()) {
      return port_->Candidates();
    }
    return {};
  }

  void GetCandidateStatsFromReadyPorts(webrtc::CandidateStatsList* out) const override {
    for (const auto& c : ReadyCandidates()) {
      out->emplace_back(c);
    }
  }

 private:
  void Abort(const std::string& reason) {
    done_ = true;
    binding_->Error(reason);
    NotifyCandidatesAllocationDone(this);
  }

  bool Ready() const {
    return allowed_ && port_ && port_->active() && !port_->Candidates().empty();
  }

  std::shared_ptr<const Binding> binding_;
  const uint64_t tiebreaker_;
  const bool first_;
  webrtc::BasicPacketSocketFactory sockets_;
  webrtc::Network interface_;
  // Port 析构时仍会访问 Network 和 socket factory，因此必须最后构造。
  std::unique_ptr<MediaPort> port_;
  bool allowed_ = false;
  bool done_ = false;
};

// PeerConnection 会重设 allocator 的服务器、共享端口和候选策略。
// 不依赖默认 TURN 分配器或候选过滤来阻止额外地址的探测。
class MediaAllocator final : public webrtc::PortAllocator {
 public:
  explicit MediaAllocator(std::shared_ptr<const Binding> binding)
      : binding_(std::move(binding)) {
    set_flags(webrtc::PORTALLOCATOR_DISABLE_STUN |
              webrtc::PORTALLOCATOR_DISABLE_TCP |
              webrtc::PORTALLOCATOR_DISABLE_UDP |
              webrtc::PORTALLOCATOR_DISABLE_ADAPTER_ENUMERATION |
              webrtc::PORTALLOCATOR_DISABLE_DEFAULT_LOCAL_CANDIDATE);
  }

  void SetNetworkIgnoreMask(int /* mask */) override {}

  webrtc::PortAllocatorSession* CreateSessionInternal(
      absl::string_view name,
      int component,
      absl::string_view username,
      absl::string_view password) override {
    // 中继节点只为每个方向锁定一个地址。切路和重绑归上层重新鉴权，
    // ICE 重启不得把旧票交给新地址。
    return new MediaSession(binding_, name, component, username, password,
                            flags(), ice_tiebreaker(), !std::exchange(allocated_, true));
  }

 private:
  std::shared_ptr<const Binding> binding_;
  bool allocated_ = false;
};

}  // namespace

bool ConfigureRelay(const webrtc::Environment& env,
                    webrtc::Thread* network,
                    const PdrRelay& relay,
                    const PdrCallbacks& callbacks,
                    webrtc::PeerConnectionInterface::RTCConfiguration& config,
                    webrtc::PeerConnectionDependencies& deps,
                    std::shared_ptr<RelayCounters> counters,
                    std::optional<webrtc::IPAddress> local_ip) {
  using PC = webrtc::PeerConnectionInterface;
  auto ip = ServerIP(relay);
  if (!network || !network->socketserver() || !callbacks.event || !counters ||
      !ip || (local_ip && local_ip->family() != ip->family()) ||
      relay.port == 0 || relay.side > 1 ||
      std::memcmp(relay.ticket, "PDTKT001", 8) != 0 ||
      !std::ranges::equal(relay.session,
                          std::span(relay.ticket).subspan<8, sizeof(relay.session)>())) {
    return false;
  }

  config.type = PC::kRelay;
  config.bundle_policy = PC::kBundlePolicyMaxBundle;
  config.rtcp_mux_policy = PC::kRtcpMuxPolicyRequire;
  config.tcp_candidate_policy = PC::kTcpCandidatePolicyDisabled;
  config.ice_candidate_pool_size = 0;
  config.continual_gathering_policy = PC::GATHER_ONCE;
  config.presume_writable_when_fully_relayed = false;
  config.servers.clear();
  auto binding = std::make_shared<Binding>(Binding{
      env, network, relay, callbacks, SocketAddress(*ip, relay.port),
      std::move(counters), local_ip.value_or(webrtc::GetAnyIP(ip->family()))});
  deps.allocator = std::make_unique<MediaAllocator>(std::move(binding));
  return true;
}

}  // namespace peerdesk
