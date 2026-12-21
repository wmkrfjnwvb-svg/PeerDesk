//! Picture-session fixtures only. File-only sessions and peers intentionally
//! missing a capability construct their own offers.
use peerdesk_core::proto::Caps;

/// Match the selected media backend without granting any extra permissions.
/// Raw Hello/Accept senders also need the negotiated wire capability.
pub fn caps(features: Caps) -> Caps {
    if cfg!(feature = "webrtc") {
        features.with(Caps::H264).advertise_rtc(true)
    } else {
        features.with(Caps::TRANSPORT_CC).advertise_rtc(false)
    }
}
