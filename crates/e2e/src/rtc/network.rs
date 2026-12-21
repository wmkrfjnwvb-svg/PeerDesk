//! Shared last-mile queues for QUIC and WebRTC. The path model handles IDs
//! and wire bytes. Only the relay sees complete WebRTC UDP payloads.
use crate::{NetworkPlan, PathStep, SegmentStep};
use peerdesk_core::path::{
    segments::{Segment, Segmented},
    Dir, Path, PathConfig,
};
use peerdesk_core::relay::{self, wrap};
use peerdesk_core::sim::{Link, Net, Network};
use peerdesk_core::Time;
use peerdesk_net::service::sim::SimRelay;
use peerdesk_rtc::{
    simulation::{self, Datagram, Delivery},
    Relay, Route,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    rc::Rc,
};

#[cfg(test)]
mod tests;

const QUIC_PORT: u16 = 41522;
// Same cadence as net::rendezvous::run_shim. Media has its own native lease.
const SHIM_KEEPALIVE_US: u64 = 5_000_000;
type Incoming = (bool, Vec<u8>);
type Dropped = Rc<RefCell<Vec<(usize, Option<u64>)>>>;

// One row per physical leg. Media IDs belong to the simulation interface,
// not RTP. Control includes relay registration and keepalives. Never retain
// a packet body, address, grant, or application input in this trace.
struct Observation {
    measured: bool,
    route: usize,
    ordinal: u64,
    media_id: Option<u64>,
    bytes: u32,
    sent: u64,
    result: Outcome,
    retired: Option<u64>,
}

enum Outcome {
    Pending,
    Delivered(u64),
    // The model reports loss through Drop. Only the first drain time is
    // observable here, not the instant or internal hop of the loss.
    DropObserved(u64),
}

enum Data {
    Media(u64),
    Control(Vec<u8>),
}

struct Packet {
    trace: usize,
    data: Option<Data>,
    lost: Dropped,
}

impl Drop for Packet {
    fn drop(&mut self) {
        // On a successful delivery the consumer has taken the payload. A loss
        // can occur at any later hop, after the native link accepted the ID.
        let id = match self.data.take() {
            Some(Data::Media(id)) => Some(id),
            Some(Data::Control(_)) => None,
            None => return,
        };
        self.lost.borrow_mut().push((self.trace, id));
    }
}

enum Model {
    Simple(Box<Net<Packet>>, VecDeque<(u64, Link)>),
    Layered(Box<Path<Packet>>, VecDeque<(u64, PathStep)>),
    Segments(Box<Segmented<Packet>>, VecDeque<(u64, SegmentStep)>),
}

fn due<T>(steps: &mut VecDeque<(u64, T)>, now: Time) -> Option<(u64, T)> {
    if steps.front()?.0 > now.0 {
        return None;
    }
    steps.pop_front()
}

impl Model {
    fn new(plan: &NetworkPlan, seed: u64, first: Option<bool>) -> Self {
        // A single-link path lives entirely on A-R. R-B is transparent.
        if first == Some(false) && !matches!(plan, NetworkPlan::Segmented(_)) {
            return Self::Simple(
                Box::new(Net::new(seed)),
                VecDeque::from([(0, Link::ideal())]),
            );
        }
        match plan {
            NetworkPlan::Layout1(steps) => {
                let mut steps = steps.clone();
                steps.sort_by_key(|(t, _)| *t);
                Self::Simple(Box::new(Net::new(seed)), steps.into())
            }
            NetworkPlan::Layout2(cfg) => {
                let mut net = Path::new(seed, cfg.start.clone());
                for route in &cfg.routes {
                    net.schedule_route_change(route.clone());
                }
                for (dir, cross) in &cfg.cross {
                    let _ = net.add_cross(*dir, cross.clone());
                }
                let mut steps = cfg.steps.clone();
                steps.sort_by_key(|(t, _)| *t);
                Self::Layered(Box::new(net), steps.into())
            }
            NetworkPlan::Segmented(cfg) => {
                // Keep original segment indices and RNG streams. Only one
                // physical leg owns a segment, its changes and cross traffic.
                let keeps =
                    |s: Segment| first.is_none_or(|a| a == (s.index() <= Segment::Public.index()));
                let mut start = cfg.start.clone();
                for s in Segment::ALL {
                    if !keeps(s) {
                        *start.segment_mut(s) = PathConfig::default();
                    }
                }
                let mut net = Segmented::new(seed, start);
                for mut r in cfg.routes.clone() {
                    r.down.retain(|s| keeps(*s));
                    r.new.retain(|(s, _)| keeps(*s));
                    if !r.new.is_empty() || !r.down.is_empty() {
                        net.schedule_route_change(r);
                    }
                }
                for c in &cfg.cross {
                    if keeps(c.segment) {
                        let _ = net.add_cross_with(c.segment, c.dir, c.spec.clone(), c.opts);
                    }
                }
                let mut steps = cfg.steps.clone();
                steps.retain(|(_, s)| keeps(s.segment));
                steps.sort_by_key(|(t, _)| *t);
                Self::Segments(Box::new(net), steps.into())
            }
        }
    }

    fn wire(&mut self) -> &mut dyn Network<Packet> {
        match self {
            Self::Simple(n, _) => n.as_mut(),
            Self::Layered(n, _) => n.as_mut(),
            Self::Segments(n, _) => n.as_mut(),
        }
    }

    fn next(&self) -> Option<Time> {
        match self {
            Self::Simple(n, _) => n.peek_time(),
            Self::Layered(n, _) => n.peek_time(),
            Self::Segments(n, _) => n.peek_time(),
        }
    }

    fn advance(&mut self, now: Time) {
        match self {
            Self::Simple(n, steps) => {
                while let Some((t, link)) = due(steps, now) {
                    n.advance_to(Time(t));
                    n.set_link(0, 1, link);
                }
            }
            Self::Layered(n, steps) => {
                while let Some((t, s)) = due(steps, now) {
                    n.advance_to(Time(t));
                    n.set_dir(Dir::Forward, s.config.forward);
                    n.set_dir(Dir::Reverse, s.config.reverse);
                    n.set_up(s.up);
                }
            }
            Self::Segments(n, steps) => {
                while let Some((t, s)) = due(steps, now) {
                    n.advance_to(Time(t));
                    n.set_dir(s.segment, Dir::Forward, s.config.forward);
                    n.set_dir(s.segment, Dir::Reverse, s.config.reverse);
                    n.set_up(s.segment, s.up);
                }
            }
        }
        self.wire().advance_to(now);
    }
}

// pdr_sim_network.h: A→B, B→A, A→R, R→A, B→R, R→B.
// The forward direction on the second leg is R→B, not B→R.
fn leg(route: usize) -> usize {
    usize::from(matches!(route, 4 | 5))
}

fn forward(route: usize) -> bool {
    matches!(route, 0 | 2 | 5)
}

fn address(peer: u32, port: u16, ipv6: bool) -> Option<SocketAddr> {
    let end = match peer {
        0 => 1,
        1 => 2,
        _ => return None,
    };
    Some(if ipv6 {
        SocketAddr::from(([0x2001, 0xdb8, 0, 0, 0, 0, 0, u16::from(end)], port))
    } else {
        SocketAddr::from(([198, 18, 0, end], port))
    })
}

fn peer_index(ip: IpAddr, ipv6: bool) -> Option<u32> {
    (0..2).find(|&p| address(p, 0, ipv6).is_some_and(|a| a.ip() == ip))
}

#[derive(Default)]
struct Counter {
    bytes: u64,
    datagrams: u64,
    media_delivered: u64,
    quic_delivered: u64,
    media_drops: u64,
    control_drops: u64,
    media_bytes: u64,
    control_bytes: u64,
    pending: u64,
    ready: VecDeque<(usize, Delivery)>,
}

struct State {
    #[cfg(test)]
    block_media_before: [u64; 2],
    legs: Vec<Model>,
    relay: Option<SimRelay>,
    control: Option<[Relay; 2]>,
    base: Option<u64>,
    now: u64,
    next_registration: Option<u64>,
    ipv6: bool,
    dropped: Dropped,
    counts: [Counter; 6],
    incoming: VecDeque<(usize, Incoming)>,
    trace: Vec<Observation>,
    fault: Option<&'static str>,
}

impl State {
    fn idle(&self) -> bool {
        self.fault.is_none()
            && self.incoming.is_empty()
            && self.legs.iter().all(|model| model.next().is_none())
            && self.counts.iter().all(|c| c.pending == 0)
    }

    fn register(&mut self) {
        let Some(grants) = &self.control else {
            return;
        };
        let [host, viewer] = grants
            .each_ref()
            .map(|g| wrap(&g.session, g.side, &g.ticket));
        self.quic(2, host);
        self.quic(4, viewer);
        self.next_registration = self.now.checked_add(SHIM_KEEPALIVE_US);
    }

    fn next_event(&self, base: u64) -> Option<Time> {
        let tick = self.next_registration.map(|t| Time(t - base));
        self.legs.iter().filter_map(Model::next).chain(tick).min()
    }

    fn send(&mut self, route: usize, data: Data, bytes: u32) {
        if self.fault.is_some() {
            return;
        }
        let (Some(totals), Some(model)) =
            (self.counts.get_mut(route), self.legs.get_mut(leg(route)))
        else {
            self.fault = Some("unknown simulation route");
            return;
        };
        if (route >= 2) != self.relay.is_some() {
            self.fault = Some("packet outside the selected path");
            return;
        }
        let Ok(size) = usize::try_from(bytes) else {
            self.fault = Some("wire byte count overflow");
            return;
        };
        match &data {
            Data::Control(_) => totals.control_bytes += u64::from(bytes),
            Data::Media(_) => {
                totals.media_bytes += u64::from(bytes);
                totals.pending += 1;
            }
        }
        totals.bytes += u64::from(bytes);
        totals.datagrams += 1;
        let trace = self.trace.len();
        self.trace.push(Observation {
            measured: self.base.is_some(),
            route,
            ordinal: totals.datagrams,
            media_id: match &data {
                Data::Media(id) => Some(*id),
                Data::Control(_) => None,
            },
            bytes,
            sent: self.now,
            result: Outcome::Pending,
            retired: None,
        });
        let pkt = Packet {
            trace,
            data: Some(data),
            lost: self.dropped.clone(),
        };
        // Retire lost IDs through Packet::drop. Leave QUIC signaling alone.
        #[cfg(test)]
        if self.base.is_none()
            && route < 2
            && self.now < self.block_media_before[route]
            && matches!(&pkt.data, Some(Data::Media(_)))
        {
            return;
        }
        let src = usize::from(!forward(route));
        model.wire().send(src, 1 - src, size, pkt);
    }

    fn quic(&mut self, route: usize, payload: Vec<u8>) {
        // A relay wrapper is already in payload. WebRTC supplies its own
        // complete IP size, so only QUIC needs explicit UDP and IP headers.
        let size = payload
            .len()
            .saturating_add(if self.ipv6 { 48 } else { 28 });
        if let Ok(bytes) = u32::try_from(size) {
            self.send(route, Data::Control(payload), bytes);
        } else {
            self.fault = Some("QUIC datagram too large");
        }
    }

    fn route_control(&mut self, trace: usize, route: usize, payload: Vec<u8>) {
        match route {
            0 | 1 => self.incoming.push_back((trace, (route == 0, payload))),
            2 | 4 => {
                self.trace[trace].retired = Some(self.now);
                let Some(src) = address(u32::from(route == 4), QUIC_PORT, self.ipv6) else {
                    self.fault = Some("unknown QUIC endpoint");
                    return;
                };
                let Some(relay) = &mut self.relay else {
                    self.fault = Some("missing relay");
                    return;
                };
                for (to, bytes) in relay.on_packet(self.now, src, &payload) {
                    match (to.port(), peer_index(to.ip(), self.ipv6)) {
                        (QUIC_PORT, Some(0)) => self.quic(3, bytes),
                        (QUIC_PORT, Some(1)) => self.quic(5, bytes),
                        _ => self.fault = Some("invalid QUIC relay destination"),
                    }
                }
            }
            3 | 5 => {
                let Some(grant) = self
                    .control
                    .as_ref()
                    .and_then(|g| g.get(usize::from(route == 5)))
                else {
                    self.fault = Some("missing QUIC grant");
                    return;
                };
                if let Some((session, side, bytes)) = relay::unwrap(&payload) {
                    if session == grant.session && grant.side != side {
                        if relay::parse_notice(bytes).is_some() {
                            self.fault = Some("relay rejected session");
                        } else {
                            self.incoming
                                .push_back((trace, (route == 5, bytes.to_vec())));
                        }
                    }
                }
            }
            _ => self.fault = Some("unknown control route"),
        }
    }

    fn deliver(&mut self, mut d: peerdesk_core::sim::Delivery<Packet>, base: u64) {
        let trace = d.payload.trace;
        let route = self.trace[trace].route;
        let delivered = base.saturating_add(d.at.0);
        self.trace[trace].result = Outcome::Delivered(delivered);
        let Some(count) = self.counts.get_mut(route) else {
            self.fault = Some("invalid delivery route");
            return;
        };
        // Count physical deliveries at this hop, independent of when WebRTC
        // polls its native id or QUIC consumes the received datagram.
        match d.payload.data.take() {
            Some(Data::Media(id)) => {
                count.media_delivered += 1;
                count.ready.push_back((
                    trace,
                    Delivery {
                        id,
                        received_us: Some(delivered),
                    },
                ));
            }
            Some(Data::Control(data)) => {
                count.quic_delivered += 1;
                self.route_control(trace, route, data);
            }
            None => self.fault = Some("network delivered the same packet twice"),
        }
    }

    // Drive both legs together. Each timestamp can include intermediate hops
    // without a delivery and a forwarded datagram can re-enter the other leg.
    fn advance(&mut self, us: u64) {
        if us < self.now {
            self.fault = Some("network clock moved backwards");
            return;
        }
        let base = self.base.unwrap_or(0);
        let to = Time(us - base);
        while let Some(at) = self.next_event(base).filter(|t| *t <= to) {
            self.now = base + at.0;
            for model in &mut self.legs {
                model.advance(at);
            }
            if self.next_registration == Some(self.now) {
                self.register();
            }
            for i in 0..self.legs.len() {
                while let Some(model) = self
                    .legs
                    .get_mut(i)
                    .filter(|m| m.next().is_some_and(|t| t <= at))
                {
                    let Some(d) = model.wire().pop() else {
                        self.fault = Some("path reported a delivery but returned no packet");
                        return;
                    };
                    self.deliver(d, base);
                }
            }
        }
        self.now = us;
        for model in &mut self.legs {
            model.advance(to);
        }
        for (trace, id) in self.dropped.borrow_mut().drain(..) {
            let route = self.trace[trace].route;
            self.trace[trace].result = Outcome::DropObserved(us);
            let Some(count) = self.counts.get_mut(route) else {
                self.fault = Some("invalid loss route");
                return;
            };
            if let Some(id) = id {
                count.media_drops += 1;
                count.ready.push_back((
                    trace,
                    Delivery {
                        id,
                        received_us: None,
                    },
                ));
            } else {
                count.control_drops += 1;
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Fabric(Rc<RefCell<State>>);

impl Fabric {
    pub fn new(relayed: bool, ipv6: bool) -> (Self, [Route; 2]) {
        let relay = relayed.then(|| SimRelay::new(0, ipv6));
        let routes = relay.as_ref().map_or_else(
            || [Route::Direct { stun: None }, Route::Direct { stun: None }],
            |r| r.grants().map(Route::Relay),
        );
        let control = relay.as_ref().map(SimRelay::control_grants);
        let warmup = NetworkPlan::Layout1(vec![(0, Link::ideal())]);
        let legs = (0..=usize::from(relayed))
            .map(|_| Model::new(&warmup, 0, None))
            .collect();
        let mut state = State {
            #[cfg(test)]
            block_media_before: [0; 2],
            legs,
            relay,
            control,
            ipv6,
            base: None,
            now: 0,
            next_registration: None,
            counts: Default::default(),
            dropped: Default::default(),
            incoming: VecDeque::new(),
            trace: Vec::new(),
            fault: None,
        };
        // Bind the initial links before either endpoint can submit a datagram.
        state.advance(0);
        (Self(Rc::new(RefCell::new(state))), routes)
    }

    #[cfg(test)]
    pub(super) fn block_direct_media_before(&self, until: [u64; 2]) {
        let mut s = self.0.borrow_mut();
        assert!(s.base.is_none() && s.relay.is_none());
        assert!(s.trace.iter().all(|o| o.media_id.is_none()));
        s.block_media_before = until;
    }

    #[cfg(test)]
    pub(super) fn handshake_counts(&self) -> [(u64, u64); 2] {
        let s = self.0.borrow();
        assert!(s.base.is_none() && s.relay.is_none() && s.fault.is_none());
        [0, 1].map(|i| {
            let c = &s.counts[i];
            assert_eq!(c.control_drops, 0);
            assert!(c.quic_delivered > 0);
            assert_eq!(c.pending, 0);
            (c.media_drops, c.media_delivered)
        })
    }

    pub fn idle(&self) -> bool {
        let mut s = self.0.borrow_mut();
        let now = s.now;
        s.advance(now);
        s.idle()
    }

    /// Keep both peers, QUIC state and relay leases. Replace only empty
    /// bootstrap queues. The first trace sample starts at the common epoch.
    pub fn begin(&self, now: u64, plan: &NetworkPlan, seed: u64) -> Result<(), String> {
        let mut s = self.0.borrow_mut();
        s.advance(now);
        if let Some(reason) = s.fault {
            return Err(reason.into());
        }
        if s.base.is_some() || !s.idle() {
            return Err("bootstrap still in flight or already measured".into());
        }
        s.legs = if s.relay.is_some() {
            vec![
                Model::new(plan, seed, Some(true)),
                Model::new(plan, seed, Some(false)),
            ]
        } else {
            vec![Model::new(plan, seed, None)]
        };
        s.base = Some(now);
        s.counts = Default::default();
        s.advance(now);
        Ok(())
    }

    /// Read the actual unloaded leg configurations immediately after begin.
    /// This includes changes scheduled at t=0, before a trace packet is sent.
    pub fn initial_rtt_us(&self) -> Result<u64, String> {
        let s = self.0.borrow();
        if s.base != Some(s.now) {
            return Err("RTT baseline outside trace start".into());
        }
        fn both<T>(p: &Path<T>) -> u64 {
            [Dir::Forward, Dir::Reverse]
                .into_iter()
                .map(|dir| p.dir(dir).config().delay.nominal_us(Time::ZERO))
                .fold(0, u64::saturating_add)
        }
        Ok(s.legs
            .iter()
            .map(|model| match model {
                Model::Simple(net, _) => net.link(0, 1).map_or(0, |l| l.delay_us.saturating_mul(2)),
                Model::Layered(path, _) => both(path),
                Model::Segments(net, _) => Segment::ALL
                    .into_iter()
                    .map(|leg| both(net.segment(leg)))
                    .fold(0, u64::saturating_add),
            })
            .fold(0, u64::saturating_add))
    }

    pub fn incoming(&self, now: u64) -> Result<Vec<Incoming>, String> {
        let mut s = self.0.borrow_mut();
        s.advance(now);
        if let Some(reason) = s.fault {
            return Err(reason.into());
        }
        let State {
            trace, incoming, ..
        } = &mut *s;
        Ok(incoming
            .drain(..)
            .map(|(index, data)| {
                trace[index].retired = Some(now);
                data
            })
            .collect())
    }

    pub fn register(&self) {
        let mut s = self.0.borrow_mut();
        if s.next_registration.is_none() {
            s.register();
        }
    }

    pub fn send(&self, from_host: bool, bytes: Vec<u8>) {
        let mut s = self.0.borrow_mut();
        let role = usize::from(!from_host);
        if let Some(grants) = &s.control {
            // Same datagram size constraint as run_shim.
            if bytes.is_empty() || bytes.len() > 2048 - relay::RELAY_HEADER {
                return;
            }
            if let Some(g) = grants.get(role) {
                let pkt = wrap(&g.session, g.side, &bytes);
                s.quic(2 + role * 2, pkt);
            }
        } else {
            s.quic(role, bytes);
        }
    }

    // Snapshot after write() accounts for pending drops. Do not drive time,
    // dequeue extra packets or touch the network's random streams here.
    pub fn write_datagrams(&self, mut out: impl Write) -> io::Result<()> {
        let s = self.0.borrow();
        writeln!(out, "seq\tmeasured\troute\tordinal\tkind\tmedia_id\tbytes\tsend_us\tresult\tobserved_us\tretired_us")?;
        for (seq, o) in s.trace.iter().enumerate() {
            let kind = if o.media_id.is_some() {
                "media"
            } else {
                "control"
            };
            let (status, observed) = match o.result {
                Outcome::Delivered(at) => ("delivered", Some(at)),
                Outcome::DropObserved(at) => ("drop", Some(at)),
                Outcome::Pending => ("pending", None),
            };
            write!(
                out,
                "{seq}\t{}\t{}\t{}\t{kind}\t",
                u8::from(o.measured),
                o.route,
                o.ordinal
            )?;
            if let Some(id) = o.media_id {
                write!(out, "{id}")?;
            }
            write!(out, "\t{}\t{}\t{status}\t", o.bytes, o.sent)?;
            if let Some(at) = observed {
                write!(out, "{at}")?;
            }
            write!(out, "\t")?;
            if let Some(at) = o.retired {
                write!(out, "{at}")?;
            }
            writeln!(out)?;
        }
        out.flush()
    }

    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let mut s = self.0.borrow_mut();
        let now = s.now;
        s.advance(now);
        if let Some(reason) = s.fault {
            return Err(io::Error::other(reason));
        }
        writeln!(out, "route\twire_bytes\tdatagrams\tdelivered\tmedia_drops\tquic_drops\tmedia_wire_bytes\tquic_wire_bytes\tmedia_pending\tmedia_delivered\tquic_delivered")?;
        for (i, c) in s.counts.iter().enumerate() {
            writeln!(
                out,
                "{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                c.bytes,
                c.datagrams,
                c.media_delivered + c.quic_delivered,
                c.media_drops,
                c.control_drops,
                c.media_bytes,
                c.control_bytes,
                c.pending
                    .checked_sub(u64::try_from(c.ready.len()).map_err(io::Error::other)?)
                    .ok_or_else(|| io::Error::other(
                        "retired network ids exceed outstanding ids"
                    ))?,
                c.media_delivered,
                c.quic_delivered,
            )?;
        }
        Ok(())
    }
}

impl simulation::Network for Fabric {
    fn enqueue(&mut self, route: u32, id: u64, us: u64, bytes: u32, _ecn: u32) -> bool {
        let mut s = self.0.borrow_mut();
        let Ok(route) = usize::try_from(route) else {
            s.fault = Some("invalid media route");
            return false;
        };
        s.advance(us);
        s.send(route, Data::Media(id), bytes);
        s.advance(us);
        s.fault.is_none()
    }

    fn next(&mut self, route: u32) -> Option<u64> {
        let s = self.0.borrow();
        let r = usize::try_from(route).ok()?;
        let count = s.counts.get(r)?;
        if count.pending == 0 || s.fault.is_some() {
            return None;
        }
        if let Some((_, d)) = count.ready.front() {
            return Some(d.received_us.unwrap_or(s.now));
        }
        // A shared leg may have an earlier event on its other direction.
        // Poll consumes intermediate events without releasing future packets.
        let t = s.legs.get(leg(r))?.next()?;
        t.0.checked_add(s.base.unwrap_or(0))
    }

    fn poll(&mut self, route: u32, us: u64) -> Option<Delivery> {
        let mut s = self.0.borrow_mut();
        s.advance(us);
        let count = s.counts.get_mut(usize::try_from(route).ok()?)?;
        let (index, ready) = count.ready.pop_front()?;
        count.pending -= 1;
        s.trace[index].retired = Some(us);
        Some(ready)
    }

    fn relay(&mut self, now: u64, peer: u32, port: u16, packet: &[u8]) -> Vec<Datagram> {
        let mut s = self.0.borrow_mut();
        s.advance(now);
        let ipv6 = s.ipv6;
        let (Some(addr), Some(relay)) = (address(peer, port, ipv6), &mut s.relay) else {
            s.fault = Some("invalid relay source");
            return Vec::new();
        };
        relay
            .on_packet(now, addr, packet)
            .into_iter()
            .filter_map(|(to, data)| {
                let Some(peer) = peer_index(to.ip(), ipv6).filter(|_| to.port() != QUIC_PORT)
                else {
                    s.fault = Some("invalid media relay destination");
                    return None;
                };
                Some(Datagram {
                    peer,
                    port: to.port(),
                    data,
                })
            })
            .collect()
    }
}
