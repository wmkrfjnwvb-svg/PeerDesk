#!/usr/bin/env python3
"""flow-link：用户态的瓶颈链路，给 scripts/flow-lab.sh 用（F4，画面、终端、文件三条连接之间的限速）。

为什么不直接用 tc：
- 这台开发机的内核没有 netem（CONFIG_NET_SCH_NETEM 没开），也没有 fq，tc 加不了延迟；
- 要知道“每个包在瓶颈排了多久”“每条连接各占了多少”，在瓶颈里面记最准，从两端的往返时间倒推不出来。
这里的链路在 CI（有 netem）和本机上行为一样，量尺不随机器变。

模型（每个方向各一条）：速率 R 的链路，前面一个先进先出的队列，上限按排队时间算（超了就丢，和路由器的
尾丢弃一样），后面是固定的传播时延 d（往返的一半）。包长按 IP 包算（UDP 载荷 + 28 字节）。
  包在 t 到达：排队 q = max(0, busy - t)；q 超过上限就丢；否则 busy = t + q + 包长×8/R，送达时刻 = busy + d。
随机丢包（--loss-pct，模拟 Wi-Fi 这类最后一跳的干扰）：包照常占用瓶颈，出了瓶颈按概率丢掉，和排队无关；
随机数有固定种子（--seed），同样的参数每次丢的是同样序号的包。
限速器（--police）：不排队，按令牌桶放行（速率 R，桶深 = 队列上限那么多字节），超出的当场丢掉，没有排队延迟。
运营商的限速、蜂窝网络常是这样：只看延迟的控制器看不到它，只能从“送达跟不上”看出来。
上行的交叉流量（--up-cross-mbps）：模拟别的程序占满上行（例如云盘在备份）：从第 --up-cross-after-s 秒起，
先一下子灌满上行的队列，之后这么多的流量按固定节奏进队，和我们的包一起排队，出了瓶颈就扔掉（不发给任何人）。
比上行速率大时队列一直是满的。晚几秒才开始：基准往返先在干净的链路上量好，交叉流量是中途来的（最难的情况）。
画面、终端、文件三条连接各从自己的前端端口进来（像 NAT 一样，每个控制端地址对应一个连被控端的端口），
共用同一个瓶颈队列。

记录（退出时写 JSON）：每个方向、每条连接、每 100 ms 一格：送达的字节、包数，到达时被丢的包数，
排队时间的直方图（1 ms 一档，按到达的格子记）。另外记本程序自己的“晚到”（实际发出比该发出的时刻晚多少，
本机太忙时会变大，测量就不可信）和回环上各个 UDP 端口的接收缓冲溢出（/proc/net/udp 的 drops，
不是瓶颈造成的丢包，出现了要查）。

用法：flow-link.py --to 127.0.0.1:被控端端口 --front pic --front term --front file
       --rate-mbps 50 --rtt-ms 50 --buffer-ms 200 --ready 端口文件 --out 结果.json
收到 SIGTERM 或 SIGINT 时写结果退出。
"""
import argparse
import collections
import json
import random
import select
import signal
import socket
import time

BIN = 0.1  # 一格多长（秒）
IP_UDP = 28  # IPv4 + UDP 头
SO_RCVBUFFORCE = 33
SO_SNDBUFFORCE = 32
BUF_BYTES = 16 * 1024 * 1024


def big_buffers(sock):
    """接收、发送缓冲开大：突发进来的包排在本程序的模型里，不能先在套接字上溢出。"""
    for force, plain in ((SO_RCVBUFFORCE, socket.SO_RCVBUF), (SO_SNDBUFFORCE, socket.SO_SNDBUF)):
        try:
            sock.setsockopt(socket.SOL_SOCKET, force, BUF_BYTES)
        except OSError:
            sock.setsockopt(socket.SOL_SOCKET, plain, BUF_BYTES)


class Flow:
    """一条连接、一个方向的记录。"""

    def __init__(self):
        self.bytes = collections.defaultdict(int)
        self.pkts = collections.defaultdict(int)
        self.drops = collections.defaultdict(int)
        # 出了瓶颈被随机丢掉的包（占了瓶颈，但没送到）
        self.lost = collections.defaultdict(int)
        # 格子 → {排队毫秒: 包数}
        self.queue = collections.defaultdict(collections.Counter)

    def dump(self):
        cells = sorted(set(self.bytes) | set(self.drops) | set(self.queue) | set(self.lost))
        return {
            "bins": cells,
            "bytes": [self.bytes.get(c, 0) for c in cells],
            "pkts": [self.pkts.get(c, 0) for c in cells],
            "drops": [self.drops.get(c, 0) for c in cells],
            "lost": [self.lost.get(c, 0) for c in cells],
            "queue_ms": [sorted(self.queue.get(c, {}).items()) for c in cells],
        }


class Link:
    """一个方向的瓶颈。"""

    def __init__(self, rate_bps, delay_s, limit_s, t0, loss, seed, police=False):
        self.rate = rate_bps
        self.police = police
        # 限速器的令牌（字节），开始时桶是满的
        self.depth = rate_bps / 8 * limit_s
        self.tokens = self.depth
        self.refilled = t0
        self.loss = loss
        self.rng = random.Random(seed)
        self.delay = delay_s
        self.limit = limit_s
        self.t0 = t0
        self.busy = t0
        self.fifo = collections.deque()  # (送达时刻, 套接字, 目的地址或 None, 数据, 连接名)
        self.flows = collections.defaultdict(Flow)
        self.late = collections.Counter()  # 晚到（0.1 ms 一档）

    def cell(self, t):
        return int((t - self.t0) / BIN)

    def offer(self, now, data, sock, dest, name):
        size = len(data) + IP_UDP
        flow = self.flows[name]
        cell = self.cell(now)
        if self.police:
            self.tokens = min(self.depth, self.tokens + (now - self.refilled) * self.rate / 8)
            self.refilled = now
            if size > self.tokens:
                flow.drops[cell] += 1
                return
            self.tokens -= size
            flow.queue[cell][0] += 1
            self.after_bottleneck(now, now, data, sock, dest, name, flow)
            return
        queued = max(0.0, self.busy - now)
        if queued > self.limit:
            flow.drops[cell] += 1
            return
        flow.queue[cell][int(queued * 1000)] += 1
        self.busy = now + queued + size * 8 / self.rate
        self.after_bottleneck(now, self.busy, data, sock, dest, name, flow)

    def after_bottleneck(self, now, out, data, sock, dest, name, flow):
        """出了瓶颈（时刻 out）：随机丢包，或者经过传播时延送达。"""
        if self.loss and self.rng.random() < self.loss:
            # 占了瓶颈，出来以后丢了：按离开瓶颈的时刻记
            flow.lost[self.cell(out)] += 1
            return
        self.fifo.append((out + self.delay, sock, dest, data, name))

    def due(self):
        return self.fifo[0][0] if self.fifo else None

    def release(self, now):
        fifo = self.fifo
        while fifo and fifo[0][0] <= now:
            at, sock, dest, data, name = fifo.popleft()
            try:
                if sock is None:
                    pass  # 交叉流量：出了瓶颈就扔掉
                elif dest is None:
                    sock.send(data)
                else:
                    sock.sendto(data, dest)
            except OSError:
                # 对端已经关了（控制端进程结束）：当作送达后被对端丢弃
                pass
            flow = self.flows[name]
            cell = self.cell(at)
            flow.bytes[cell] += len(data) + IP_UDP
            flow.pkts[cell] += 1
            self.late[int((now - at) * 10000)] += 1


def udp_drops():
    """回环上各个 UDP 端口的接收缓冲溢出次数（端口 → 次数）。"""
    drops = {}
    try:
        with open("/proc/net/udp") as f:
            next(f)
            for line in f:
                cols = line.split()
                port = int(cols[1].split(":")[1], 16)
                drops[port] = max(drops.get(port, 0), int(cols[-1]))
    except (OSError, ValueError, IndexError, StopIteration):
        pass
    return drops


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--to", required=True, help="被控端的 地址:端口")
    ap.add_argument("--front", action="append", required=True, help="前端端口的名字（画面、终端、文件各一个）")
    ap.add_argument("--rate-mbps", type=float, required=True, help="被控端 → 控制端方向的速率")
    ap.add_argument("--up-rate-mbps", type=float, default=0, help="控制端 → 被控端方向的速率（默认同上）")
    ap.add_argument("--rtt-ms", type=float, required=True, help="基础往返时间（两个方向各一半）")
    ap.add_argument("--buffer-ms", type=float, default=200, help="瓶颈队列上限（按排队时间算）")
    ap.add_argument("--loss-pct", type=float, default=0, help="被控端 → 控制端方向出了瓶颈的随机丢包（百分比）")
    ap.add_argument("--up-loss-pct", type=float, default=None, help="控制端 → 被控端方向的随机丢包（默认同上）")
    ap.add_argument("--seed", type=int, default=1, help="随机丢包的种子")
    ap.add_argument("--police", action="store_true", help="两个方向都用限速器（令牌桶，桶深 = --buffer-ms），不排队")
    ap.add_argument("--up-cross-mbps", type=float, default=0, help="上行的交叉流量（别的程序占上行），Mbps")
    ap.add_argument("--up-cross-after-s", type=float, default=3, help="交叉流量从第几秒开始")
    ap.add_argument("--ready", required=True, help="开始监听后把各前端端口写到这个文件（JSON）")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    host, port = args.to.rsplit(":", 1)
    target = (host, int(port))
    t0 = time.monotonic()
    wall0 = time.time()
    delay = args.rtt_ms / 2000
    up_loss = args.loss_pct if args.up_loss_pct is None else args.up_loss_pct
    down = Link(args.rate_mbps * 1e6, delay, args.buffer_ms / 1000, t0, args.loss_pct / 100, args.seed,
                args.police)
    up = Link((args.up_rate_mbps or args.rate_mbps) * 1e6, delay, args.buffer_ms / 1000, t0, up_loss / 100,
              args.seed + 1, args.police)
    # 交叉流量：按速率定时进队（1200 字节一个包）
    cross_pkt = b"\0" * 1200
    cross_every = (len(cross_pkt) + IP_UDP) * 8 / (args.up_cross_mbps * 1e6) if args.up_cross_mbps else None
    cross_next = t0 + args.up_cross_after_s
    cross_fill = True

    ep = select.epoll()
    fronts = {}  # fd → (名字, 套接字)
    ports = {}
    for name in args.front:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        big_buffers(s)
        s.bind(("127.0.0.1", 0))
        s.setblocking(False)
        fronts[s.fileno()] = (name, s)
        ports[name] = s.getsockname()[1]
        ep.register(s.fileno(), select.EPOLLIN)
    uplinks = {}  # (名字, 控制端地址) → 连被控端的套接字
    backs = {}  # fd → (连被控端的套接字, 前端套接字, 控制端地址, 名字)

    stop = []
    signal.signal(signal.SIGTERM, lambda *_: stop.append(1))
    signal.signal(signal.SIGINT, lambda *_: stop.append(1))
    with open(args.ready, "w") as f:
        json.dump({"ports": ports, "wall0": wall0}, f)

    drops = {}
    next_drops = t0
    while not stop:
        now = time.monotonic()
        dues = [d for d in (down.due(), up.due(), cross_next if cross_every else None) if d is not None]
        timeout = min(0.05, max(0.0, min(dues) - now)) if dues else 0.05
        try:
            events = ep.poll(timeout)
        except InterruptedError:
            events = []
        now = time.monotonic()
        for fd, _ in events:
            if fd in fronts:
                name, s = fronts[fd]
                for _ in range(512):
                    try:
                        data, addr = s.recvfrom(65536)
                    except BlockingIOError:
                        break
                    key = (name, addr)
                    back = uplinks.get(key)
                    if back is None:
                        back = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                        big_buffers(back)
                        back.bind(("127.0.0.1", 0))
                        back.connect(target)
                        back.setblocking(False)
                        uplinks[key] = back
                        backs[back.fileno()] = (back, s, addr, name)
                        ep.register(back.fileno(), select.EPOLLIN)
                    up.offer(now, data, back, None, name)
            elif fd in backs:
                back, s, addr, name = backs[fd]
                for _ in range(512):
                    try:
                        data = back.recv(65536)
                    except BlockingIOError:
                        break
                    except OSError:
                        break
                    down.offer(now, data, s, addr, name)
        now = time.monotonic()
        while cross_every and cross_next <= now:
            if cross_fill:
                cross_fill = False
                for _ in range(int(up.limit * up.rate / 8 / (len(cross_pkt) + IP_UDP))):
                    up.offer(cross_next, cross_pkt, None, None, "cross")
            up.offer(cross_next, cross_pkt, None, None, "cross")
            cross_next += cross_every
        down.release(now)
        up.release(now)
        if now >= next_drops:
            for p, n in udp_drops().items():
                drops[p] = max(drops.get(p, 0), n)
            next_drops = now + 1.0

    result = {
        "wall0": wall0,
        "bin_s": BIN,
        "rate_mbps": args.rate_mbps,
        "up_rate_mbps": args.up_rate_mbps or args.rate_mbps,
        "rtt_ms": args.rtt_ms,
        "buffer_ms": args.buffer_ms,
        "loss_pct": args.loss_pct,
        "up_loss_pct": up_loss,
        "police": args.police,
        "up_cross_mbps": args.up_cross_mbps,
        "up_cross_after_s": args.up_cross_after_s,
        "ports": ports,
        "down": {n: f.dump() for n, f in down.flows.items()},
        "up": {n: f.dump() for n, f in up.flows.items()},
        "late_tenth_ms": {"down": sorted(down.late.items()), "up": sorted(up.late.items())},
        "udp_drops": {str(p): n for p, n in drops.items() if n},
    }
    with open(args.out, "w") as f:
        json.dump(result, f)


if __name__ == "__main__":
    main()
