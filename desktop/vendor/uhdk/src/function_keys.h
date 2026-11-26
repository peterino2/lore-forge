#ifndef UHDK_PRIVATE_FUNCTION_KEYS_H
#define UHDK_PRIVATE_FUNCTION_KEYS_H
#include "uhdk.h"

/* Windows fallback must see a consistent down/up pair. In particular, changing
 * policy between F10 down and up must not leave DefWindowProc's menu flag armed.
 * Keep this state independent of the OS so the transition rules can be tested
 * without a desktop. Zero initialization and focus loss clear held state. */
typedef struct z_function_keys {
    uint32_t down;
    uint32_t suppress;
} z_function_keys;

static inline int z_function_key_suppress(
    z_function_keys *state,
    uhdk_function_key_policy policy,
    uhdk_key key,
    uhdk_modifier_flags modifiers,
    int pressed
) {
    if (key < UHDK_KEY_F1 || key > UHDK_KEY_F24)
        return 0;
    uint32_t bit = 1u << (key - UHDK_KEY_F1);
    int suppress;
    if (state->down & bit) {
        suppress = (state->suppress & bit) != 0;
    } else {
        suppress =
            policy == UHDK_FUNCTION_KEYS_APPLICATION &&
            !(modifiers & (UHDK_MOD_SHIFT | UHDK_MOD_CONTROL | UHDK_MOD_ALT | UHDK_MOD_SUPER));
        if (pressed) {
            state->down |= bit;
            if (suppress)
                state->suppress |= bit;
            else
                state->suppress &= ~bit;
        }
    }
    if (!pressed) {
        state->down &= ~bit;
        state->suppress &= ~bit;
    }
    return suppress;
}
#endif
