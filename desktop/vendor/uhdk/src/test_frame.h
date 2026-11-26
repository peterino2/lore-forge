#ifndef UHDK_TEST_FRAME_H
#define UHDK_TEST_FRAME_H
#include "uhdk.h"
/* Native tests consume event batches through complete application iterations.
 * Their sessions use continuous mode, so visible primary windows never wait.
 * Event storage remains borrowed after end_frame, until the next iteration. */
static uhdk_status test_frame_events(uhdk_session *session, uhdk_event_list *out) {
    uhdk_frame frame;
    if (!uhdk_next_frame(session, &frame)) {
        uhdk_status status = uhdk_get_status(session);
        return status == UHDK_STATUS_OK ? UHDK_STATUS_UNAVAILABLE : status;
    }
    *out = frame.events;
    return uhdk_end_frame(session);
}
#endif
