#ifndef UHDK_PRIVATE_EDIT_KEYS_H
#define UHDK_PRIVATE_EDIT_KEYS_H
#include "uhdk.h"

/* Shared Windows/Wayland defaults. Alt (including AltGr) and Super belong to
 * text/layout or desktop shortcuts, never to these Ctrl editing bindings. */
static inline uint32_t z_edit_key(uint32_t key, uint32_t mods) {
    int ctrl = (mods & UHDK_MOD_CONTROL) != 0;
    int shift = (mods & UHDK_MOD_SHIFT) != 0;
    if (mods & (UHDK_MOD_ALT | UHDK_MOD_SUPER))
        return 0;
    if (ctrl) {
        switch (key) {
        case 'a':
        case 'A':
            return shift ? 0 : UHDK_EDIT_SELECT_ALL;
        case 'c':
        case 'C':
            return shift ? 0 : UHDK_EDIT_COPY;
        case 'x':
        case 'X':
            return shift ? 0 : UHDK_EDIT_CUT;
        case 'v':
        case 'V':
            return shift ? 0 : UHDK_EDIT_PASTE;
        case 'z':
        case 'Z':
            return shift ? UHDK_EDIT_REDO : UHDK_EDIT_UNDO;
        case 'y':
        case 'Y':
            return shift ? 0 : UHDK_EDIT_REDO;
        default:
            break;
        }
    }
    switch (key) {
    case UHDK_KEY_BACKSPACE:
        return ctrl ? UHDK_EDIT_DELETE_WORD_BACKWARD : UHDK_EDIT_DELETE_BACKWARD;
    case UHDK_KEY_DELETE:
        return ctrl    ? UHDK_EDIT_DELETE_WORD_FORWARD
               : shift ? UHDK_EDIT_CUT
                       : UHDK_EDIT_DELETE_FORWARD;
    case UHDK_KEY_INSERT:
        return ctrl && !shift ? UHDK_EDIT_COPY : shift && !ctrl ? UHDK_EDIT_PASTE : 0;
    case UHDK_KEY_LEFT:
        return ctrl ? UHDK_EDIT_WORD_LEFT : UHDK_EDIT_MOVE_LEFT;
    case UHDK_KEY_RIGHT:
        return ctrl ? UHDK_EDIT_WORD_RIGHT : UHDK_EDIT_MOVE_RIGHT;
    case UHDK_KEY_UP:
        return ctrl ? UHDK_EDIT_PARAGRAPH_START : UHDK_EDIT_MOVE_UP;
    case UHDK_KEY_DOWN:
        return ctrl ? UHDK_EDIT_PARAGRAPH_END : UHDK_EDIT_MOVE_DOWN;
    case UHDK_KEY_HOME:
        return ctrl ? UHDK_EDIT_DOCUMENT_START : UHDK_EDIT_LINE_START;
    case UHDK_KEY_END:
        return ctrl ? UHDK_EDIT_DOCUMENT_END : UHDK_EDIT_LINE_END;
    case UHDK_KEY_PAGE_UP:
        return ctrl ? 0 : UHDK_EDIT_PAGE_UP;
    case UHDK_KEY_PAGE_DOWN:
        return ctrl ? 0 : UHDK_EDIT_PAGE_DOWN;
    case UHDK_KEY_ENTER:
        return ctrl ? 0 : shift ? UHDK_EDIT_LINE_BREAK : UHDK_EDIT_NEWLINE;
    case UHDK_KEY_TAB:
        return ctrl ? 0 : shift ? UHDK_EDIT_BACKTAB : UHDK_EDIT_TAB;
    case UHDK_KEY_ESCAPE:
        return ctrl || shift ? 0 : UHDK_EDIT_CANCEL;
    default:
        return 0;
    }
}
static inline int z_edit_extends_selection(uint32_t command, uint32_t mods) {
    if (!(mods & UHDK_MOD_SHIFT))
        return 0;
    switch (command) {
    case UHDK_EDIT_MOVE_LEFT:
    case UHDK_EDIT_MOVE_RIGHT:
    case UHDK_EDIT_MOVE_UP:
    case UHDK_EDIT_MOVE_DOWN:
    case UHDK_EDIT_MOVE_BACKWARD:
    case UHDK_EDIT_MOVE_FORWARD:
    case UHDK_EDIT_WORD_LEFT:
    case UHDK_EDIT_WORD_RIGHT:
    case UHDK_EDIT_WORD_BACKWARD:
    case UHDK_EDIT_WORD_FORWARD:
    case UHDK_EDIT_LINE_START:
    case UHDK_EDIT_LINE_END:
    case UHDK_EDIT_LINE_LEFT_END:
    case UHDK_EDIT_LINE_RIGHT_END:
    case UHDK_EDIT_DOCUMENT_START:
    case UHDK_EDIT_DOCUMENT_END:
    case UHDK_EDIT_PARAGRAPH_START:
    case UHDK_EDIT_PARAGRAPH_END:
    case UHDK_EDIT_PAGE_UP:
    case UHDK_EDIT_PAGE_DOWN:
        return 1;
    default:
        return 0;
    }
}
#endif
