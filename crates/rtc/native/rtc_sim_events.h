#ifndef PEERDESK_RTC_SIM_EVENTS_H_
#define PEERDESK_RTC_SIM_EVENTS_H_

#include <memory>

#include "api/rtc_event_log/rtc_event_log_factory_interface.h"
#include "peerdesk/peerdesk_rtc.h"

namespace peerdesk {
std::unique_ptr<webrtc::RtcEventLogFactoryInterface> SimulationEventFactory(
    const PdrCallbacks& callbacks, int64_t epoch_us);
}  // namespace peerdesk
#endif
