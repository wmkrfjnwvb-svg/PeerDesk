//! Native simulated time and emulated packet sockets. The borrowed callback
//! addresses belong to a single world until both peers and the manager close.
use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug)]
pub struct Delivery {
    pub id: u64,
    pub received_us: Option<u64>,
}

#[derive(Debug)]
pub struct Datagram {
    pub peer: u32,
    pub port: u16,
    pub data: Vec<u8>,
}

pub trait Network: 'static {
    fn enqueue(&mut self, route: u32, id: u64, us: u64, wire_bytes: u32, ecn: u32) -> bool;
    fn next(&mut self, route: u32) -> Option<u64>;
    fn poll(&mut self, route: u32, now_us: u64) -> Option<Delivery>;
    fn relay(&mut self, now_us: u64, peer: u32, port: u16, packet: &[u8]) -> Vec<Datagram>;
}

#[repr(C)]
struct SimOptions {
    abi: u32,
    relay: u32,
}
#[repr(C)]
struct Arrival {
    id: u64,
    receive_us: i64,
}
#[repr(C)]
struct Reply {
    peer: u32,
    port: u16,
    len: u16,
    data: [u8; 2048],
}
#[repr(C)]
struct Hooks {
    ctx: Handle,
    enqueue: unsafe extern "C" fn(Handle, u32, u64, i64, u32, u32) -> i32,
    next: unsafe extern "C" fn(Handle, u32) -> i64,
    poll: unsafe extern "C" fn(Handle, u32, i64, *mut Arrival) -> i32,
    relay: Option<unsafe extern "C" fn(Handle, i64, u32, u16, *const u8, usize, *mut Reply) -> i32>,
    ip_len: u32,
}
extern "C" {
    fn pdr_sim_open(config: *const SimOptions, hooks: *const Hooks) -> Handle;
    fn pdr_sim_attach(
        world: Handle,
        role: u32,
        config: *const Options,
        callbacks: *const Callbacks,
    ) -> Handle;
    fn pdr_sim_step_to(world: Handle, time: i64) -> i32;
    fn pdr_sim_now_us(world: Borrowed) -> i64;
    fn pdr_sim_close(world: Handle) -> i32;
}

type Backend = RefCell<Box<dyn Network>>;

// SAFETY: simulation callbacks run synchronously on the world's owning thread.
// RefCell rejects reentrancy; no panic is allowed to escape through the C ABI.
unsafe fn access<T>(ctx: Handle, error: T, f: impl FnOnce(&mut dyn Network) -> T) -> T {
    catch_unwind(AssertUnwindSafe(|| {
        let network = unsafe { &*ctx.cast::<Backend>() };
        f(&mut **network.borrow_mut())
    }))
    .unwrap_or(error)
}
unsafe extern "C" fn enqueue(
    ctx: Handle,
    route: u32,
    id: u64,
    us: i64,
    bytes: u32,
    ecn: u32,
) -> i32 {
    if route >= 6 || us < 0 {
        return -1;
    }
    unsafe {
        access(ctx, -1, |net| {
            i32::from(net.enqueue(route, id, us as u64, bytes, ecn))
        })
    }
}
unsafe extern "C" fn next(ctx: Handle, route: u32) -> i64 {
    if route >= 6 {
        return -2;
    }
    unsafe {
        access(ctx, -2, |net| {
            net.next(route)
                .map_or(-1, |v| i64::try_from(v).unwrap_or(-2))
        })
    }
}
unsafe extern "C" fn poll(ctx: Handle, route: u32, now: i64, out: *mut Arrival) -> i32 {
    if route >= 6 || now < 0 || out.is_null() {
        return -1;
    }
    // SAFETY: one writable arrival per poll.
    unsafe {
        access(ctx, -1, |net| {
            let Some(d) = net.poll(route, now as u64) else {
                return 0;
            };
            if d.received_us.is_some_and(|us| us > now as u64) {
                return -1;
            }
            out.write(Arrival {
                id: d.id,
                receive_us: d.received_us.map_or(-1, |t| t as i64),
            });
            1
        })
    }
}
unsafe extern "C" fn relay(
    ctx: Handle,
    now: i64,
    peer: u32,
    port: u16,
    data: *const u8,
    len: usize,
    out: *mut Reply,
) -> i32 {
    if now < 0 || peer > 1 || data.is_null() || len > 2048 || out.is_null() {
        return -1;
    }
    // SAFETY: C++ borrows one datagram and supplies space for two independent replies.
    unsafe {
        access(ctx, -1, |net| {
            let replies = net.relay(
                now as u64,
                peer,
                port,
                std::slice::from_raw_parts(data, len),
            );
            if replies.len() > 2 {
                return -1;
            }
            for (index, packet) in replies.iter().enumerate() {
                let len = packet.data.len();
                if packet.peer > 1 || len > 2048 {
                    return -1;
                }
                let mut reply = Reply {
                    peer: packet.peer,
                    port: packet.port,
                    len: len as u16,
                    data: [0; 2048],
                };
                reply.data[..len].copy_from_slice(&packet.data);
                out.add(index).write(reply);
            }
            replies.len() as i32
        })
    }
}

struct Inner {
    raw: NonNull<c_void>,
    _network: Box<Backend>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: all Peer instances hold another Rc, so they have already closed.
        // A native invariant failure must never leave references to freed Rust state.
        if unsafe { pdr_sim_close(self.raw.as_ptr()) } != 1 {
            std::process::abort();
        }
    }
}

pub struct World(Rc<Inner>);
pub struct SimPeer {
    peer: Peer,
    _world: Rc<Inner>,
}

pub trait TimedEvents: Send + Sync + 'static {
    fn at(&self, us: u64, event: Event<'_>);
}

struct Stamped {
    world: usize,
    sink: Box<dyn TimedEvents>,
}
impl Events for Stamped {
    fn on_event(&self, event: Event<'_>) {
        // SAFETY: only world-thread callbacks, up to and including pdr_close.
        let us = unsafe { pdr_sim_now_us(self.world as Borrowed) };
        if let Ok(us) = u64::try_from(us) {
            self.sink.at(us, event);
        } else {
            self.sink.at(0, Event::Failed("simulation-clock"));
        }
    }
}

impl World {
    pub fn open(
        network: Box<dyn Network>,
        relayed: bool,
        ipv6: bool,
    ) -> Result<Self, &'static str> {
        check_identity()?;
        let mut owner = Box::new(RefCell::new(network));
        let config = SimOptions {
            abi: 1,
            relay: u32::from(relayed),
        };
        let hooks = Hooks {
            ctx: ptr::from_mut(&mut *owner).cast(),
            enqueue,
            next,
            poll,
            relay: if relayed { Some(relay) } else { None },
            ip_len: if ipv6 { 16 } else { 4 },
        };
        // SAFETY: callbacks copied before return, owner stays pinned until close.
        let raw =
            NonNull::new(unsafe { pdr_sim_open(&config, &hooks) }).ok_or("simulation open")?;
        Ok(Self(Rc::new(Inner {
            raw,
            _network: owner,
        })))
    }

    pub fn attach(
        &mut self,
        config: Config,
        codec: Codec,
        events: Box<dyn TimedEvents>,
    ) -> Result<SimPeer, &'static str> {
        let world = self.0.raw.as_ptr();
        let role = u32::from(matches!(codec, Codec::Receive(_)));
        let stamped = Stamped {
            world: world as usize,
            sink: events,
        };
        let peer = Peer::create(config, codec, Box::new(stamped), |opts, callbacks| {
            // SAFETY: same borrowing and teardown contract as pdr_create.
            unsafe { pdr_sim_attach(world, role, opts, callbacks) }
        })?;
        Ok(SimPeer {
            peer,
            _world: self.0.clone(),
        })
    }

    pub fn step_to(&mut self, us: u64) -> Result<(), &'static str> {
        let time = i64::try_from(us).map_err(|_| "simulation clock overflow")?;
        // SAFETY: this world cannot move across threads or outlive its manager.
        if unsafe { pdr_sim_step_to(self.0.raw.as_ptr(), time) } == 1 {
            Ok(())
        } else {
            Err("native simulation step failed")
        }
    }
}

impl SimPeer {
    pub fn submit(&mut self, sample: Sample) -> bool {
        self.peer.submit(sample)
    }
    pub fn signal(&mut self, kind: Signal, payload: &[u8]) -> bool {
        self.peer.signal(kind, payload)
    }
    pub fn stats(&mut self) {
        self.peer.request_stats();
    }
}

impl std::fmt::Debug for World {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("World").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for SimPeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimPeer").finish_non_exhaustive()
    }
}
