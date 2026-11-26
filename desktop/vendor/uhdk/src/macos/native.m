#import <Cocoa/Cocoa.h>
#import <CoreServices/CoreServices.h>
#import <CoreVideo/CoreVideo.h>
#import <OpenGL/gl3.h>
#include <dlfcn.h>
#include <string.h>
#include <stdlib.h>
#include <errno.h>
#include <sys/stat.h>
#include <limits.h>
#include <pthread.h>
#include "native.h"

static NSString *str(uhdk_text t) {
    return [[NSString alloc] initWithBytes:t.ptr
                                    length:(NSUInteger)t.len
                                  encoding:NSUTF8StringEncoding]
               ?: @"";
}
static uhdk_text txt(NSData *data) {
    return (uhdk_text){data.bytes, data.length};
}
static uhdk_text utf8(NSString *s) {
    return txt([s dataUsingEncoding:NSUTF8StringEncoding]);
}
static uhdk_modifier_flags mods(NSEventModifierFlags f) {
    return ((f & NSEventModifierFlagShift) ? UHDK_MOD_SHIFT : 0) |
           ((f & NSEventModifierFlagControl) ? UHDK_MOD_CONTROL : 0) |
           ((f & NSEventModifierFlagOption) ? UHDK_MOD_ALT : 0) |
           ((f & NSEventModifierFlagCommand) ? UHDK_MOD_SUPER : 0) |
           ((f & NSEventModifierFlagCapsLock) ? UHDK_MOD_CAPS_LOCK : 0);
}
@class ZWindow, ZView, ZGL, ZTray;
@interface ZHost : NSObject <NSApplicationDelegate>
@property(nonatomic) uhdk_session *app;
@property(nonatomic, strong) NSMutableArray<ZWindow *> *windows;
@property(nonatomic, strong) NSMutableArray<ZTray *> *trays;
@property(nonatomic, strong) NSMutableArray *observers;
@property(nonatomic, strong) NSTimer *workTimer;
@property(nonatomic, strong) NSMenu *fallbackMenu;
@property(nonatomic) uhdk_menu *appMenu;
@property(nonatomic, strong) NSSavePanel *panel;
@property(nonatomic) uint64_t panelID;
@property(nonatomic, strong) NSMenu *popup;
@property(nonatomic) uint64_t popupID;
@property(nonatomic) BOOL popupSelected;
@property(nonatomic) BOOL popupTracking;
- (void)refreshMenus;
- (void)preferences;
@end
@interface ZTray : NSObject
@property(nonatomic) uhdk_tray *handle;
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, strong) NSMenu *menu;
- (void)invoke:(id)sender;
- (void)refreshMenu;
@end
typedef struct ZDisplayPacer {
    pthread_mutex_t mutex;
    pthread_cond_t condition;
    uint64_t tick;
} ZDisplayPacer;
@interface ZGL : NSObject {
    ZDisplayPacer *_pacer;
    uhdk_status _displayLinkStatus;
    uint64_t _presentedTick;
}
@property(nonatomic, strong) NSOpenGLContext *context;
@property(nonatomic, weak) ZWindow *owner;
@property(nonatomic) CVDisplayLinkRef displayLink;
@property(nonatomic) GLint swapInterval;
- (uhdk_status)startDisplayLink;
- (void)updateDisplayLink;
- (void)stopDisplayLink;
- (uhdk_status)waitForRefresh;
@end
@interface ZWindow : NSObject <NSWindowDelegate>
@property(nonatomic) uhdk_window *handle;
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) ZView *view;
@property(nonatomic, strong) ZGL *gl;
@property(nonatomic) uhdk_menu *menu;
@property(nonatomic) uint32_t flags;
@property(nonatomic) uhdk_window_style style;
@property(nonatomic) BOOL resizing;
@property(nonatomic) BOOL fullscreenTransition;
@property(nonatomic) BOOL hasPendingState;
@property(nonatomic) uint32_t pendingState;
- (void)applyPendingState;
- (void)metrics;
@end
@interface ZView : NSView <NSTextInputClient>
@property(nonatomic, weak) ZWindow *owner;
@property(nonatomic, strong) NSTrackingArea *tracking;
@property(nonatomic, strong) NSCursor *cursor;
@property(nonatomic) BOOL textEnabled;
@property(nonatomic) BOOL capture;
@property(nonatomic, strong) NSMutableIndexSet *pressedModifiers;
@property(nonatomic, strong) NSMutableString *textBuffer;
@property(nonatomic) NSRange selection;
@property(nonatomic) NSRange marked;
@property(nonatomic, strong) NSString *originalMarked;
@property(nonatomic) NSRange originalRange;
@property(nonatomic) uint64_t revision;
@property(nonatomic) uint64_t nextInput;
@property(nonatomic) uint64_t currentInput;
@property(nonatomic) uint64_t lastEdit;
@property(nonatomic) uhdk_rect caret;
@property(nonatomic) BOOL awaitingSnapshot;
@property(nonatomic, strong) NSMutableArray<void (^)(void)> *deferredInput;
- (void)emit:(z_event *)event;
- (void)cancelMarked;
- (void)applyState:(const uhdk_text_state *)state;
@end
static ZHost *host;
static CFRunLoopSourceRef source;
static void sourcePerform(void *info) {
    @autoreleasepool {
        z_dispatch(info);
    }
}
static NSRange safeRange(NSRange r, NSUInteger length) {
    if (r.location == NSNotFound || r.location > length)
        return NSMakeRange(length, 0);
    return NSMakeRange(r.location, MIN(r.length, length - r.location));
}
static NSUInteger byteOffset(NSString *s, NSUInteger index) {
    index = MIN(index, s.length);
    if (index > 0 && index < s.length &&
        CFStringIsSurrogateLowCharacter([s characterAtIndex:index]) &&
        CFStringIsSurrogateHighCharacter([s characterAtIndex:index - 1]))
        index--;
    return [[s substringToIndex:index] lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
}
static NSUInteger utf16Offset(NSString *s, uint64_t bytes) {
    NSData *data = [s dataUsingEncoding:NSUTF8StringEncoding];
    if (bytes > data.length)
        return NSNotFound;
    NSString *prefix = [[NSString alloc] initWithBytes:data.bytes
                                                length:(NSUInteger)bytes
                                              encoding:NSUTF8StringEncoding];
    return prefix ? prefix.length : NSNotFound;
}
static uint32_t physical(unsigned short k) {
    static const uint16_t map[128] = {
        [0] = 4,     [1] = 22,   [2] = 7,    [3] = 9,     [4] = 11,   [5] = 10,    [6] = 29,
        [7] = 27,    [8] = 6,    [9] = 25,   [11] = 5,    [12] = 20,  [13] = 26,   [14] = 8,
        [15] = 21,   [16] = 28,  [17] = 23,  [18] = 30,   [19] = 31,  [20] = 32,   [21] = 33,
        [22] = 35,   [23] = 34,  [24] = 46,  [25] = 38,   [26] = 36,  [27] = 45,   [28] = 37,
        [29] = 39,   [30] = 48,  [31] = 18,  [32] = 24,   [33] = 47,  [34] = 12,   [35] = 19,
        [36] = 40,   [37] = 15,  [38] = 13,  [39] = 52,   [40] = 14,  [41] = 51,   [42] = 49,
        [43] = 54,   [44] = 56,  [45] = 17,  [46] = 16,   [47] = 55,  [48] = 43,   [49] = 44,
        [50] = 53,   [51] = 42,  [53] = 41,  [54] = 231,  [55] = 227, [56] = 225,  [57] = 57,
        [58] = 226,  [59] = 224, [60] = 229, [61] = 230,  [62] = 228, [64] = 108,  [65] = 99,
        [67] = 85,   [69] = 87,  [71] = 83,  [75] = 84,   [76] = 88,  [78] = 86,   [79] = 109,
        [80] = 110,  [81] = 103, [82] = 98,  [83] = 89,   [84] = 90,  [85] = 91,   [86] = 92,
        [87] = 93,   [88] = 94,  [89] = 95,  [91] = 96,   [92] = 97,  [96] = 62,   [97] = 63,
        [98] = 64,   [99] = 60,  [100] = 65, [101] = 66,  [103] = 68, [105] = 104, [106] = 107,
        [107] = 105, [109] = 67, [111] = 69, [113] = 106, [114] = 73, [115] = 74,  [116] = 75,
        [117] = 76,  [118] = 61, [119] = 77, [120] = 59,  [121] = 78, [122] = 58,  [123] = 80,
        [124] = 79,  [125] = 81, [126] = 82
    };
    return k < 128 ? map[k] : 0;
}
static uhdk_key logical(NSEvent *e) {
    switch (e.keyCode) {
    case 53:
        return UHDK_KEY_ESCAPE;
    case 36:
    case 76:
        return UHDK_KEY_ENTER;
    case 48:
        return UHDK_KEY_TAB;
    case 51:
        return UHDK_KEY_BACKSPACE;
    case 117:
        return UHDK_KEY_DELETE;
    case 114:
        return UHDK_KEY_INSERT;
    case 123:
        return UHDK_KEY_LEFT;
    case 124:
        return UHDK_KEY_RIGHT;
    case 125:
        return UHDK_KEY_DOWN;
    case 126:
        return UHDK_KEY_UP;
    case 115:
        return UHDK_KEY_HOME;
    case 119:
        return UHDK_KEY_END;
    case 116:
        return UHDK_KEY_PAGE_UP;
    case 121:
        return UHDK_KEY_PAGE_DOWN;
    }
    uint32_t usage = physical(e.keyCode);
    if (usage >= 58 && usage <= 69)
        return UHDK_KEY_F1 + usage - 58;
    if (usage >= 104 && usage <= 115)
        return UHDK_KEY_F1 + 12 + usage - 104;
    NSString *s = e.charactersIgnoringModifiers.lowercaseString;
    if (!s.length)
        return UHDK_KEY_UNKNOWN;
    unichar hi = [s characterAtIndex:0];
    if (CFStringIsSurrogateHighCharacter(hi) && s.length > 1)
        return CFStringGetLongCharacterForSurrogatePair(hi, [s characterAtIndex:1]);
    return hi;
}
static CVReturn displayLinkTick(
    CVDisplayLinkRef link,
    const CVTimeStamp *now,
    const CVTimeStamp *output,
    CVOptionFlags flags,
    CVOptionFlags *outFlags,
    void *user
) {
    (void)link;
    (void)now;
    (void)output;
    (void)flags;
    (void)outFlags;
    // No AppKit, GL calls, or Objective-C ownership on the display-link thread.
    ZDisplayPacer *pacer = user;
    pthread_mutex_lock(&pacer->mutex);
    ++pacer->tick;
    pthread_cond_signal(&pacer->condition);
    pthread_mutex_unlock(&pacer->mutex);
    return kCVReturnSuccess;
}
@implementation ZGL
- (uhdk_status)startDisplayLink {
    ZDisplayPacer *pacer = calloc(1, sizeof(*pacer));
    if (!pacer)
        return UHDK_STATUS_OUT_OF_MEMORY;
    if (pthread_mutex_init(&pacer->mutex, NULL) != 0) {
        free(pacer);
        return UHDK_STATUS_OS_ERROR;
    }
    if (pthread_cond_init(&pacer->condition, NULL) != 0) {
        pthread_mutex_destroy(&pacer->mutex);
        free(pacer);
        return UHDK_STATUS_OS_ERROR;
    }
    _pacer = pacer;
    // A main-run-loop display link would require pumping events inside a frame.
    if (CVDisplayLinkCreateWithActiveCGDisplays(&_displayLink) != kCVReturnSuccess ||
        CVDisplayLinkSetOutputCallback(_displayLink, displayLinkTick, _pacer) != kCVReturnSuccess)
        return UHDK_STATUS_OS_ERROR;
    [self updateDisplayLink];
    if (_displayLinkStatus != UHDK_STATUS_OK ||
        CVDisplayLinkStart(_displayLink) != kCVReturnSuccess)
        return UHDK_STATUS_OS_ERROR;
    return UHDK_STATUS_OK;
}
- (void)updateDisplayLink {
    if (!_displayLink)
        return;
    NSScreen *screen = self.owner.window.screen;
    CGDirectDisplayID display =
        screen ? [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue] : CGMainDisplayID();
    if (display == CVDisplayLinkGetCurrentCGDisplay(_displayLink)) {
        _displayLinkStatus = UHDK_STATUS_OK;
        return;
    }
    _displayLinkStatus = CVDisplayLinkSetCurrentCGDisplay(_displayLink, display) == kCVReturnSuccess
                             ? UHDK_STATUS_OK
                             : UHDK_STATUS_OS_ERROR;
}
- (uhdk_status)waitForRefresh {
    if (!self.swapInterval)
        return UHDK_STATUS_OK;
    if (_displayLinkStatus != UHDK_STATUS_OK)
        return _displayLinkStatus;
    // Use one monotonic deadline so spurious wakeups cannot extend the timeout.
    // A sleeping/disconnected display must not leave the main thread blocked.
    int64_t deadline = z_io_now(1) + INT64_C(100000000);
    pthread_mutex_lock(&_pacer->mutex);
    uhdk_status status = UHDK_STATUS_OK;
    // Wait only while no refresh has passed since the previous present. The GL driver
    // can already have held this frame until a refresh; waiting for yet another tick
    // would then show every such frame one refresh late.
    while (_pacer->tick == _presentedTick) {
        int64_t remaining = deadline - z_io_now(1);
        if (remaining <= 0)
            break;
        struct timespec timeout = {
            remaining / INT64_C(1000000000), remaining % INT64_C(1000000000)
        };
        int error =
            pthread_cond_timedwait_relative_np(&_pacer->condition, &_pacer->mutex, &timeout);
        if (error == ETIMEDOUT)
            break;
        if (error != 0) {
            status = UHDK_STATUS_OS_ERROR;
            break;
        }
    }
    _presentedTick = _pacer->tick;
    pthread_mutex_unlock(&_pacer->mutex);
    return status;
}
- (void)stopDisplayLink {
    // Stop without holding the callback's mutex, before freeing its userdata.
    if (_displayLink) {
        CVDisplayLinkStop(_displayLink);
        CVDisplayLinkRelease(_displayLink);
        _displayLink = NULL;
    }
    if (_pacer) {
        pthread_cond_destroy(&_pacer->condition);
        pthread_mutex_destroy(&_pacer->mutex);
        free(_pacer);
        _pacer = NULL;
    }
}
- (void)dealloc {
    [self stopDisplayLink];
}
@end
@implementation ZView
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        _textBuffer = [NSMutableString string];
        _selection = NSMakeRange(0, 0);
        _marked = NSMakeRange(NSNotFound, 0);
        _cursor = NSCursor.arrowCursor;
        _pressedModifiers = [NSMutableIndexSet indexSet];
        _deferredInput = [NSMutableArray array];
        self.wantsBestResolutionOpenGLSurface = YES;
    }
    return self;
}
- (BOOL)isFlipped {
    return YES;
}
- (BOOL)acceptsFirstResponder {
    return YES;
}
- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    (void)event;
    return YES;
}
- (void)emit:(z_event *)e {
    e->window = self.owner.handle;
    e->input_id = self.currentInput;
    z_emit(host.app, e);
}
- (void)drawRect:(NSRect)rect {
    (void)rect;
    z_event e = {.type = UHDK_EVENT_WINDOW_REDRAW};
    [self emit:&e];
}
- (void)setFrameSize:(NSSize)size {
    [super setFrameSize:size];
    [self.owner metrics];
}
- (void)viewWillStartLiveResize {
    [super viewWillStartLiveResize];
    self.owner.resizing = YES;
    [self.owner metrics];
}
- (void)viewDidEndLiveResize {
    [super viewDidEndLiveResize];
    self.owner.resizing = NO;
    [self.owner metrics];
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self.owner metrics];
}
- (void)updateTrackingAreas {
    if (self.tracking)
        [self removeTrackingArea:self.tracking];
    self.tracking = [[NSTrackingArea alloc]
        initWithRect:NSZeroRect
             options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved |
                     NSTrackingActiveInKeyWindow | NSTrackingInVisibleRect | NSTrackingCursorUpdate
               owner:self
            userInfo:nil];
    [self addTrackingArea:self.tracking];
    [super updateTrackingAreas];
}
- (void)resetCursorRects {
    [self addCursorRect:self.bounds cursor:self.cursor];
}
- (void)cursorUpdate:(NSEvent *)event {
    (void)event;
    [self.cursor set];
}
- (void)key:(NSEvent *)event pressed:(BOOL)pressed {
    if (self.textEnabled && self.awaitingSnapshot) {
        __weak ZView *view = self;
        [self.deferredInput addObject:^{
          [view key:event pressed:pressed];
        }];
        return;
    }
    self.currentInput = ++self.nextInput;
    z_event e = {.type = UHDK_EVENT_KEY};
    e.data.key.physical_key = physical(event.keyCode);
    e.data.key.logical_key = logical(event);
    e.data.key.modifiers = mods(event.modifierFlags);
    e.data.key.pressed = pressed;
    e.data.key.repeat = event.isARepeat;
    [self emit:&e];
    if (pressed && self.textEnabled)
        [self interpretKeyEvents:@[ event ]];
    self.currentInput = 0;
}
// The menu gets first refusal. Provide standard editing even without an Edit menu.
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if (!self.textEnabled || !(event.modifierFlags & NSEventModifierFlagCommand))
        return [super performKeyEquivalent:event];
    if ([NSApp.mainMenu performKeyEquivalent:event])
        return YES;
    uint32_t key = logical(event);
    NSEventModifierFlags flags =
        event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
    BOOL plain = !(flags & (NSEventModifierFlagOption | NSEventModifierFlagControl));
    SEL selector = NULL;
    if (plain) {
        switch (key) {
        case 'c':
            if (!(flags & NSEventModifierFlagShift))
                selector = @selector(copy:);
            break;
        case 'x':
            if (!(flags & NSEventModifierFlagShift))
                selector = @selector(cut:);
            break;
        case 'v':
            if (!(flags & NSEventModifierFlagShift))
                selector = @selector(paste:);
            break;
        case 'a':
            if (!(flags & NSEventModifierFlagShift))
                selector = @selector(selectAll:);
            break;
        case 'z':
            selector = flags & NSEventModifierFlagShift ? @selector(redo:) : @selector(undo:);
            break;
        }
    }
    if (selector) {
        [self doCommandBySelector:selector];
        return YES;
    }
    if (key == UHDK_KEY_LEFT || key == UHDK_KEY_RIGHT || key == UHDK_KEY_UP ||
        key == UHDK_KEY_DOWN || key == UHDK_KEY_BACKSPACE || key == UHDK_KEY_DELETE) {
        [self key:event pressed:YES];
        return YES;
    }
    return [super performKeyEquivalent:event];
}
- (void)keyDown:(NSEvent *)event {
    [self key:event pressed:YES];
}
- (void)keyUp:(NSEvent *)event {
    [self key:event pressed:NO];
}
- (void)flagsChanged:(NSEvent *)event {
    uint32_t newMods = mods(event.modifierFlags), flag = 0;
    switch (event.keyCode) {
    case 54:
    case 55:
        flag = UHDK_MOD_SUPER;
        break;
    case 56:
    case 60:
        flag = UHDK_MOD_SHIFT;
        break;
    case 58:
    case 61:
        flag = UHDK_MOD_ALT;
        break;
    case 59:
    case 62:
        flag = UHDK_MOD_CONTROL;
        break;
    case 57:
        flag = UHDK_MOD_CAPS_LOCK;
        break;
    }
    self.currentInput = ++self.nextInput;
    z_event e = {.type = UHDK_EVENT_KEY};
    e.data.key.physical_key = physical(event.keyCode);
    e.data.key.modifiers = newMods;
    e.data.key.pressed =
        (newMods & flag) != 0 && ![self.pressedModifiers containsIndex:event.keyCode];
    if (e.data.key.pressed)
        [self.pressedModifiers addIndex:event.keyCode];
    else
        [self.pressedModifiers removeIndex:event.keyCode];
    [self emit:&e];
    self.currentInput = 0;
}
- (void)pointer:(NSEvent *)event type:(uint32_t)type pressed:(BOOL)pressed {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    z_event e = {.type = type};
    e.data.pointer.position = (uhdk_point){p.x, p.y};
    e.data.pointer.delta = (uhdk_point){event.deltaX, event.deltaY};
    e.data.pointer.modifiers = mods(event.modifierFlags);
    e.data.pointer.pressed = pressed;
    if (type == UHDK_EVENT_POINTER_BUTTON) {
        e.data.pointer.button = (uint32_t)event.buttonNumber + 1;
        e.data.pointer.click_count = (uint32_t)event.clickCount;
    }
    [self emit:&e];
}
- (void)mouseDown:(NSEvent *)e {
    [self.window makeFirstResponder:self];
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:YES];
}
- (void)mouseUp:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:NO];
}
- (void)rightMouseDown:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:YES];
}
- (void)rightMouseUp:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:NO];
}
- (void)otherMouseDown:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:YES];
}
- (void)otherMouseUp:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_BUTTON pressed:NO];
}
- (void)mouseMoved:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_MOVE pressed:NO];
}
- (void)mouseDragged:(NSEvent *)e {
    [self mouseMoved:e];
}
- (void)rightMouseDragged:(NSEvent *)e {
    [self mouseMoved:e];
}
- (void)otherMouseDragged:(NSEvent *)e {
    [self mouseMoved:e];
}
- (void)mouseEntered:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_ENTER pressed:NO];
}
- (void)mouseExited:(NSEvent *)e {
    [self pointer:e type:UHDK_EVENT_POINTER_LEAVE pressed:NO];
}
- (void)scrollWheel:(NSEvent *)event {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    z_event e = {.type = UHDK_EVENT_SCROLL};
    e.data.scroll.position = (uhdk_point){p.x, p.y};
    e.data.scroll.delta = (uhdk_point){-event.scrollingDeltaX, -event.scrollingDeltaY};
    e.data.scroll.unit =
        event.hasPreciseScrollingDeltas ? UHDK_SCROLL_LOGICAL_PIXELS : UHDK_SCROLL_LINES;
    NSEventPhase phase = event.momentumPhase ? event.momentumPhase : event.phase;
    e.data.scroll.phase = (phase & NSEventPhaseBegan)       ? UHDK_SCROLL_BEGIN
                          : (phase & NSEventPhaseEnded)     ? UHDK_SCROLL_END
                          : (phase & NSEventPhaseCancelled) ? UHDK_SCROLL_CANCEL
                          : phase                           ? UHDK_SCROLL_UPDATE
                                                            : UHDK_SCROLL_DISCRETE;
    e.data.scroll.momentum = event.momentumPhase != NSEventPhaseNone;
    e.data.scroll.modifiers = mods(event.modifierFlags);
    [self emit:&e];
}
- (uint64_t)editID {
    if (!self.currentInput)
        self.currentInput = ++self.nextInput;
    self.lastEdit = self.currentInput;
    return self.currentInput;
}
- (void)applyState:(const uhdk_text_state *)state {
    if (state->acknowledged_input_id < self.lastEdit)
        return;
    self.caret = state->caret;
    [self.inputContext invalidateCharacterCoordinates];
    if ([self hasMarkedText])
        return;
    self.textBuffer = [str(state->surrounding_text) mutableCopy];
    self.revision = state->revision;
    self.caret = state->caret;
    NSUInteger start = utf16Offset(self.textBuffer, state->selection_start),
               end = utf16Offset(self.textBuffer, state->selection_start + state->selection_len);
    self.selection = NSMakeRange(start, end - start);
    [self.inputContext invalidateCharacterCoordinates];
    self.awaitingSnapshot = NO;
    while (!self.awaitingSnapshot && self.deferredInput.count) {
        void (^input)(void) = self.deferredInput.firstObject;
        [self.deferredInput removeObjectAtIndex:0];
        input();
    }
}
- (void)emitText:(NSString *)s
            type:(uint32_t)type
           range:(NSRange)r
       selection:(NSRange)sel
        explicit:(BOOL)explicitRange {
    [self editID];
    z_event e = {.type = type};
    e.data.text.text = utf8(s);
    e.data.text.revision = self.revision;
    e.data.text.has_replacement = explicitRange;
    e.data.text.replacement_start = byteOffset(self.textBuffer, r.location);
    e.data.text.replacement_len =
        byteOffset(self.textBuffer, NSMaxRange(r)) - e.data.text.replacement_start;
    e.data.text.selection_start = byteOffset(s, sel.location);
    e.data.text.selection_len = byteOffset(s, NSMaxRange(sel)) - e.data.text.selection_start;
    [self emit:&e];
}
- (void)insertText:(id)value replacementRange:(NSRange)range {
    if (self.awaitingSnapshot) {
        __weak ZView *view = self;
        id copy = [value copy];
        [self.deferredInput addObject:^{
          [view insertText:copy replacementRange:range];
        }];
        return;
    }
    BOOL ownInput = self.currentInput == 0;
    if (ownInput)
        self.currentInput = ++self.nextInput;
    NSString *s = [value isKindOfClass:NSAttributedString.class] ? [value string] : value;
    BOOL hadMarked = [self hasMarkedText];
    NSRange replace;
    if (hadMarked) {
        // Restore the uncommitted range to express the edit against document text.
        replace = self.originalRange;
        [self.textBuffer replaceCharactersInRange:self.marked withString:self.originalMarked];
        self.marked = NSMakeRange(NSNotFound, 0);
    } else
        replace = range.location == NSNotFound ? self.selection
                                               : safeRange(range, self.textBuffer.length);
    replace = safeRange(replace, self.textBuffer.length);
    [self emitText:s
              type:UHDK_EVENT_TEXT_COMMIT
             range:replace
         selection:NSMakeRange(s.length, 0)
          explicit:(hadMarked || range.location != NSNotFound)];
    [self.textBuffer replaceCharactersInRange:replace withString:s];
    self.selection = NSMakeRange(replace.location + s.length, 0);
    if (hadMarked) {
        z_event e = {.type = UHDK_EVENT_TEXT_COMPOSITION_END};
        [self emit:&e];
    }
    if (ownInput)
        self.currentInput = 0;
}
- (void)setMarkedText:(id)value selectedRange:(NSRange)selected replacementRange:(NSRange)range {
    if (self.awaitingSnapshot) {
        __weak ZView *view = self;
        id copy = [value copy];
        [self.deferredInput addObject:^{
          [view setMarkedText:copy selectedRange:selected replacementRange:range];
        }];
        return;
    }
    BOOL ownInput = self.currentInput == 0;
    if (ownInput)
        self.currentInput = ++self.nextInput;
    NSString *s = [value isKindOfClass:NSAttributedString.class] ? [value string] : value;
    if ([self hasMarkedText]) {
        [self.textBuffer replaceCharactersInRange:self.marked withString:self.originalMarked];
    } else {
        self.originalRange = range.location == NSNotFound
                                 ? self.selection
                                 : safeRange(range, self.textBuffer.length);
        self.originalRange = safeRange(self.originalRange, self.textBuffer.length);
        self.originalMarked = [self.textBuffer substringWithRange:self.originalRange];
    }
    selected = safeRange(selected, s.length);
    [self emitText:s
              type:UHDK_EVENT_TEXT_PREEDIT
             range:self.originalRange
         selection:selected
          explicit:YES];
    [self.textBuffer replaceCharactersInRange:self.originalRange withString:s];
    self.marked = NSMakeRange(self.originalRange.location, s.length);
    self.selection = NSMakeRange(self.marked.location + selected.location, selected.length);
    if (ownInput)
        self.currentInput = 0;
}
- (void)unmarkText {
    if ([self hasMarkedText]) {
        NSString *s = [self.textBuffer substringWithRange:self.marked];
        [self insertText:s replacementRange:self.marked];
    }
}
- (void)cancelMarked {
    BOOL ownInput = self.currentInput == 0;
    if ([self hasMarkedText]) {
        [self.textBuffer replaceCharactersInRange:self.marked withString:self.originalMarked];
        self.selection = self.originalRange;
        self.marked = NSMakeRange(NSNotFound, 0);
        [self editID];
        z_event e = {.type = UHDK_EVENT_TEXT_COMPOSITION_END};
        [self emit:&e];
    }
    [self.inputContext discardMarkedText];
    if (ownInput)
        self.currentInput = 0;
}
- (BOOL)hasMarkedText {
    return self.marked.location != NSNotFound;
}
- (NSRange)markedRange {
    return self.marked;
}
- (NSRange)selectedRange {
    return self.awaitingSnapshot ? NSMakeRange(NSNotFound, 0) : self.selection;
}
- (NSArray<NSAttributedStringKey> *)validAttributesForMarkedText {
    return @[];
}
- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)r
                                                actualRange:(NSRangePointer)actual {
    if (self.awaitingSnapshot || r.location == NSNotFound || r.location > self.textBuffer.length) {
        if (actual)
            *actual = NSMakeRange(NSNotFound, 0);
        return nil;
    }
    r = safeRange(r, self.textBuffer.length);
    if (actual)
        *actual = r;
    return [[NSAttributedString alloc] initWithString:[self.textBuffer substringWithRange:r]];
}
- (NSUInteger)characterIndexForPoint:(NSPoint)point {
    (void)point;
    return NSNotFound;
}
- (NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)actual {
    (void)range;
    if (actual)
        *actual = [self selectedRange];
    NSRect rect = NSMakeRect(self.caret.x, self.caret.y, self.caret.width, self.caret.height);
    return [self.window convertRectToScreen:[self convertRect:rect toView:nil]];
}
- (void)doCommandBySelector:(SEL)selector {
    if (!self.textEnabled)
        return;
    if (self.awaitingSnapshot) {
        __weak ZView *view = self;
        [self.deferredInput addObject:^{
          [view doCommandBySelector:selector];
        }];
        return;
    }
    if ([self hasMarkedText]) {
        if (selector == @selector(cancelOperation:))
            [self cancelMarked];
        return;
    }
    BOOL ownInput = self.currentInput == 0;
    NSString *s = NSStringFromSelector(selector);
    BOOL extend = [s containsString:@"AndModifySelection"];
    s = [s stringByReplacingOccurrencesOfString:@"AndModifySelection" withString:@""];
    NSDictionary *commands = @{
        @"deleteBackward:" : @(UHDK_EDIT_DELETE_BACKWARD),
        @"deleteForward:" : @(UHDK_EDIT_DELETE_FORWARD),
        @"deleteWordBackward:" : @(UHDK_EDIT_DELETE_WORD_BACKWARD),
        @"deleteWordForward:" : @(UHDK_EDIT_DELETE_WORD_FORWARD),
        @"deleteToBeginningOfLine:" : @(UHDK_EDIT_DELETE_LINE_START),
        @"deleteToEndOfLine:" : @(UHDK_EDIT_DELETE_LINE_END),
        @"deleteToBeginningOfParagraph:" : @(UHDK_EDIT_DELETE_PARAGRAPH_START),
        @"deleteToEndOfParagraph:" : @(UHDK_EDIT_DELETE_PARAGRAPH_END),
        @"moveLeft:" : @(UHDK_EDIT_MOVE_LEFT),
        @"moveBackward:" : @(UHDK_EDIT_MOVE_BACKWARD),
        @"moveRight:" : @(UHDK_EDIT_MOVE_RIGHT),
        @"moveForward:" : @(UHDK_EDIT_MOVE_FORWARD),
        @"moveUp:" : @(UHDK_EDIT_MOVE_UP),
        @"moveDown:" : @(UHDK_EDIT_MOVE_DOWN),
        @"moveToLeftEndOfLine:" : @(UHDK_EDIT_LINE_LEFT_END),
        @"moveToRightEndOfLine:" : @(UHDK_EDIT_LINE_RIGHT_END),
        @"moveToBeginningOfLine:" : @(UHDK_EDIT_LINE_START),
        @"moveToEndOfLine:" : @(UHDK_EDIT_LINE_END),
        @"moveToBeginningOfDocument:" : @(UHDK_EDIT_DOCUMENT_START),
        @"moveToEndOfDocument:" : @(UHDK_EDIT_DOCUMENT_END),
        @"moveWordLeft:" : @(UHDK_EDIT_WORD_LEFT),
        @"moveWordBackward:" : @(UHDK_EDIT_WORD_BACKWARD),
        @"moveWordRight:" : @(UHDK_EDIT_WORD_RIGHT),
        @"moveWordForward:" : @(UHDK_EDIT_WORD_FORWARD),
        @"insertNewlineIgnoringFieldEditor:" : @(UHDK_EDIT_NEWLINE),
        @"insertTabIgnoringFieldEditor:" : @(UHDK_EDIT_TAB),
        @"insertNewline:" : @(UHDK_EDIT_NEWLINE),
        @"insertTab:" : @(UHDK_EDIT_TAB),
        @"insertBacktab:" : @(UHDK_EDIT_BACKTAB),
        @"insertLineBreak:" : @(UHDK_EDIT_LINE_BREAK),
        @"insertParagraphSeparator:" : @(UHDK_EDIT_NEWLINE),
        @"cancelOperation:" : @(UHDK_EDIT_CANCEL),
        @"moveParagraphBackward:" : @(UHDK_EDIT_PARAGRAPH_START),
        @"moveParagraphForward:" : @(UHDK_EDIT_PARAGRAPH_END),
        @"moveToBeginningOfParagraph:" : @(UHDK_EDIT_PARAGRAPH_START),
        @"moveToEndOfParagraph:" : @(UHDK_EDIT_PARAGRAPH_END),
        @"pageUp:" : @(UHDK_EDIT_PAGE_UP),
        @"pageDown:" : @(UHDK_EDIT_PAGE_DOWN),
        @"scrollPageUp:" : @(UHDK_EDIT_SCROLL_PAGE_UP),
        @"scrollPageDown:" : @(UHDK_EDIT_SCROLL_PAGE_DOWN),
        @"scrollToBeginningOfDocument:" : @(UHDK_EDIT_SCROLL_DOCUMENT_START),
        @"scrollToEndOfDocument:" : @(UHDK_EDIT_SCROLL_DOCUMENT_END),
        @"copy:" : @(UHDK_EDIT_COPY),
        @"cut:" : @(UHDK_EDIT_CUT),
        @"paste:" : @(UHDK_EDIT_PASTE),
        @"selectAll:" : @(UHDK_EDIT_SELECT_ALL),
        @"undo:" : @(UHDK_EDIT_UNDO),
        @"redo:" : @(UHDK_EDIT_REDO)
    };
    NSNumber *command = commands[s];
    if (!command)
        return;
    [self editID];
    z_event e = {.type = UHDK_EVENT_EDIT_COMMAND};
    e.data.edit.command = command.unsignedIntValue;
    e.data.edit.extend_selection =
        extend && ([s hasPrefix:@"move"] || [s isEqualToString:@"pageUp:"] ||
                   [s isEqualToString:@"pageDown:"]);
    // The application owns layout and edit policy. Never predict its selection
    // or document changes using a second, potentially different text engine.
    self.awaitingSnapshot = YES;
    [self emit:&e];
    if (ownInput)
        self.currentInput = 0;
}
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender {
    return ([sender.draggingPasteboard
                canReadObjectForClasses:@[ NSURL.class ]
                                options:@{NSPasteboardURLReadingFileURLsOnlyKey : @YES}] &&
            (sender.draggingSourceOperationMask & NSDragOperationCopy))
               ? NSDragOperationCopy
               : NSDragOperationNone;
}
- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)sender {
    return [self draggingEntered:sender];
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender {
    NSArray<NSURL *> *urls = [sender.draggingPasteboard
        readObjectsForClasses:@[ NSURL.class ]
                      options:@{NSPasteboardURLReadingFileURLsOnlyKey : @YES}];
    if (!urls.count || !(sender.draggingSourceOperationMask & NSDragOperationCopy))
        return NO;
    NSMutableData *storage = [NSMutableData dataWithLength:urls.count * sizeof(uhdk_file *)];
    uhdk_file **files = storage.mutableBytes;
    NSUInteger n = 0;
    for (NSURL *url in urls) {
        const char *path = url.fileSystemRepresentation;
        uhdk_file *f = z_file_from_url(
            host.app, (uhdk_bytes){(const uint8_t *)path, strlen(path)}, (__bridge void *)url
        );
        if (f)
            files[n++] = f;
    }
    NSPoint point = [self convertPoint:sender.draggingLocation fromView:nil];
    z_event e = {.type = UHDK_EVENT_DROP_FILES};
    e.data.drop_files.files = (uhdk_file_list){files, n};
    e.data.drop_files.position = (uhdk_point){point.x, point.y};
    [self emit:&e];
    for (NSUInteger i = 0; i < n; i++)
        uhdk_file_release(files[i]);
    return n > 0;
}
@end
@implementation ZWindow
- (void)applyPendingState {
    if (!self.hasPendingState || self.fullscreenTransition)
        return;
    uint32_t state = self.pendingState;
    self.hasPendingState = NO;
    BOOL full = (self.window.styleMask & NSWindowStyleMaskFullScreen) != 0;
    if ((state == UHDK_WINDOW_FULLSCREEN) != full) {
        if (self.window.isMiniaturized)
            [self.window deminiaturize:nil];
        self.hasPendingState = full; // Apply minimize/zoom after leaving fullscreen.
        self.fullscreenTransition = YES;
        [self.window toggleFullScreen:nil];
        return;
    }
    if (state == UHDK_WINDOW_MINIMIZED)
        [self.window miniaturize:nil];
    else {
        if (self.window.isMiniaturized)
            [self.window deminiaturize:nil];
        if (!full && ((state == UHDK_WINDOW_MAXIMIZED) != self.window.isZoomed))
            [self.window zoom:nil];
    }
    [self metrics];
}
- (void)metrics {
    if (!self.window || !self.view)
        return;
    if (self.gl) {
        CGLContextObj gl = self.gl.context.CGLContextObj;
        CGLLockContext(gl);
        [self.gl.context update];
        CGLUnlockContext(gl);
        [self.gl updateDisplayLink];
    }
    NSRect bounds = self.view.bounds, pixels = [self.view convertRectToBacking:bounds];
    uhdk_window_metrics m = {
        .struct_size = sizeof(m),
        .logical_size = {bounds.size.width, bounds.size.height},
        .framebuffer_width = (uint32_t)MAX(0, pixels.size.width),
        .framebuffer_height = (uint32_t)MAX(0, pixels.size.height),
        .scale = self.window.backingScaleFactor,
        .focused = self.window.isKeyWindow,
        .visible = self.window.isVisible,
        .observations = UHDK_WINDOW_OBSERVE_MINIMIZED | UHDK_WINDOW_OBSERVE_RESIZING |
                        UHDK_WINDOW_OBSERVE_OCCLUDED,
        .minimized = self.window.isMiniaturized,
        .resizing = self.resizing,
        .occluded = !(self.window.occlusionState & NSWindowOcclusionStateVisible)
    };
    m.state = (self.window.styleMask & NSWindowStyleMaskFullScreen) ? UHDK_WINDOW_FULLSCREEN
              : self.window.isZoomed                                ? UHDK_WINDOW_MAXIMIZED
                                                                    : UHDK_WINDOW_NORMAL;
    z_metrics(self.handle, &m);
    z_event e = {.type = UHDK_EVENT_WINDOW_REDRAW, .window = self.handle};
    z_emit(host.app, &e);
}
- (BOOL)windowShouldClose:(NSWindow *)sender {
    (void)sender;
    z_event e = {.type = UHDK_EVENT_WINDOW_CLOSE_REQUESTED, .window = self.handle};
    z_emit(host.app, &e);
    return NO;
}
- (void)windowDidResize:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowDidChangeOcclusionState:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowDidChangeBackingProperties:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowDidChangeScreen:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowDidBecomeKey:(NSNotification *)n {
    (void)n;
    [host refreshMenus];
    [self metrics];
}
- (void)windowDidResignKey:(NSNotification *)n {
    (void)n;
    [self.view.pressedModifiers removeAllIndexes];
    [self.view.deferredInput removeAllObjects];
    self.view.awaitingSnapshot = NO;
    [self.view cancelMarked];
    if (self.view.capture) {
        self.view.capture = NO;
        z_event e = {.type = UHDK_EVENT_POINTER_MODE_CHANGED, .window = self.handle};
        e.data.pointer_mode = UHDK_POINTER_NORMAL;
        e.cycle_end_reason = UHDK_CYCLE_FOCUS_LOST;
        z_emit(host.app, &e);
    }
    [host refreshMenus];
    [self metrics];
}
- (void)windowDidMiniaturize:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowDidDeminiaturize:(NSNotification *)n {
    (void)n;
    [self metrics];
}
- (void)windowWillEnterFullScreen:(NSNotification *)n {
    (void)n;
    self.fullscreenTransition = YES;
}
- (void)windowWillExitFullScreen:(NSNotification *)n {
    (void)n;
    self.fullscreenTransition = YES;
}
- (void)windowDidFailToEnterFullScreen:(NSWindow *)window {
    (void)window;
    self.fullscreenTransition = NO;
    self.hasPendingState = NO;
    [self metrics];
}
- (void)windowDidFailToExitFullScreen:(NSWindow *)window {
    [self windowDidFailToEnterFullScreen:window];
}
- (void)windowDidEnterFullScreen:(NSNotification *)n {
    (void)n;
    self.fullscreenTransition = NO;
    [self metrics];
    [self applyPendingState];
}
- (void)windowDidExitFullScreen:(NSNotification *)n {
    (void)n;
    self.fullscreenTransition = NO;
    [self metrics];
    [self applyPendingState];
}
@end
@interface ZMenuAction : NSObject
@property(nonatomic) uint64_t command;
@property(nonatomic) uhdk_tray *tray;
@property(nonatomic) uint32_t role;
@property(nonatomic, weak) ZWindow *window;
- (void)invoke:(id)sender;
@end
@implementation ZMenuAction
- (void)invoke:(id)sender {
    (void)sender;
    if (self.tray) {
        uhdk_menu_item item = {0};
        item.command_id = self.command;
        item.role = self.role;
        z_tray_command(self.tray, &item);
        return;
    }
    host.popupSelected = YES;
    ZWindow *w = self.window;
    if (!w)
        for (ZWindow *candidate in host.windows)
            if (candidate.window.isKeyWindow) {
                w = candidate;
                break;
            }
    z_event e = {.type = UHDK_EVENT_MENU_COMMAND, .window = w.handle};
    e.data.menu.command_id = self.command;
    if (self.role == UHDK_MENU_ROLE_QUIT) {
        e.type = UHDK_EVENT_QUIT_REQUESTED;
        e.window = NULL;
    } else if (self.role >= UHDK_MENU_ROLE_COPY && self.role <= UHDK_MENU_ROLE_REDO) {
        static const char *selectors[] = {
            "copy:", "cut:", "paste:", "selectAll:", "undo:", "redo:"
        };
        [w.view doCommandBySelector:sel_registerName(selectors[self.role - UHDK_MENU_ROLE_COPY])];
        return;
    }
    z_emit(host.app, &e);
}
@end
static NSString *shortcut(uhdk_key key) {
    unichar special = 0;
    switch (key) {
    case UHDK_KEY_ESCAPE:
        special = 27;
        break;
    case UHDK_KEY_ENTER:
        special = 13;
        break;
    case UHDK_KEY_TAB:
        special = 9;
        break;
    case UHDK_KEY_BACKSPACE:
        special = NSBackspaceCharacter;
        break;
    case UHDK_KEY_DELETE:
        special = NSDeleteFunctionKey;
        break;
    case UHDK_KEY_LEFT:
        special = NSLeftArrowFunctionKey;
        break;
    case UHDK_KEY_RIGHT:
        special = NSRightArrowFunctionKey;
        break;
    case UHDK_KEY_UP:
        special = NSUpArrowFunctionKey;
        break;
    case UHDK_KEY_DOWN:
        special = NSDownArrowFunctionKey;
        break;
    }
    if (key >= UHDK_KEY_F1 && key < UHDK_KEY_F1 + 24)
        special = NSF1FunctionKey + key - UHDK_KEY_F1;
    if (special)
        return [NSString stringWithCharacters:&special length:1];
    if (key > 0 && key <= 0x10ffff && !(key >= 0xd800 && key <= 0xdfff))
        return [[NSString alloc] initWithBytes:&key
                                        length:4
                                      encoding:NSUTF32LittleEndianStringEncoding];
    return @"";
}
static NSMenu *makeMenuFor(uhdk_menu *menu, ZWindow *window, uhdk_tray *tray) {
    NSMenu *native = [[NSMenu alloc] initWithTitle:@""];
    native.autoenablesItems = NO;
    uint64_t len = 0;
    const uhdk_menu_item *items = z_menu_items(menu, &len);
    for (uint64_t i = 0; i < len; i++) {
        const uhdk_menu_item *item = &items[i];
        if (item->flags & UHDK_MENU_SEPARATOR) {
            [native addItem:NSMenuItem.separatorItem];
            continue;
        }
        NSMenuItem *entry = [[NSMenuItem alloc] initWithTitle:str(item->label)
                                                       action:@selector(invoke:)
                                                keyEquivalent:shortcut(item->shortcut_key)];
        entry.enabled = !(item->flags & UHDK_MENU_DISABLED);
        entry.state =
            (item->flags & UHDK_MENU_CHECKED) ? NSControlStateValueOn : NSControlStateValueOff;
        NSEventModifierFlags flags = 0;
        if (item->shortcut_modifiers & UHDK_MOD_SHIFT)
            flags |= NSEventModifierFlagShift;
        if (item->shortcut_modifiers & UHDK_MOD_CONTROL)
            flags |= NSEventModifierFlagControl;
        if (item->shortcut_modifiers & UHDK_MOD_ALT)
            flags |= NSEventModifierFlagOption;
        if (item->shortcut_modifiers & UHDK_MOD_SUPER)
            flags |= NSEventModifierFlagCommand;
        entry.keyEquivalentModifierMask = flags;
        ZMenuAction *target = [ZMenuAction new];
        target.command = item->command_id;
        target.role = item->role;
        target.window = window;
        target.tray = tray;
        entry.target = target;
        entry.representedObject = target;
        if (item->submenu)
            entry.submenu = makeMenuFor(item->submenu, window, tray);
        [native addItem:entry];
    }
    return native;
}
static NSMenu *makeMenu(uhdk_menu *menu, ZWindow *window) {
    return makeMenuFor(menu, window, NULL);
}
#include "tray.inc"
@implementation ZHost
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    (void)sender;
    z_event e = {.type = UHDK_EVENT_QUIT_REQUESTED};
    z_emit(self.app, &e);
    return NSTerminateCancel;
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender {
    (void)sender;
    return NO;
}
- (void)applicationDidBecomeActive:(NSNotification *)note {
    (void)note;
    z_event e = {.type = UHDK_EVENT_APP_ACTIVATION};
    e.data.active = YES;
    z_emit(self.app, &e);
}
- (void)applicationDidResignActive:(NSNotification *)note {
    (void)note;
    z_event e = {.type = UHDK_EVENT_APP_ACTIVATION};
    e.data.active = NO;
    z_emit(self.app, &e);
}
- (void)application:(NSApplication *)sender openFiles:(NSArray<NSString *> *)paths {
    NSMutableData *storage = [NSMutableData dataWithLength:paths.count * sizeof(uhdk_file *)];
    uhdk_file **files = storage.mutableBytes;
    NSUInteger n = 0;
    for (NSString *path in paths) {
        const char *p = path.fileSystemRepresentation;
        uhdk_file *f = z_file_from_url(self.app, (uhdk_bytes){(const uint8_t *)p, strlen(p)}, NULL);
        if (f)
            files[n++] = f;
    }
    z_event e = {.type = UHDK_EVENT_OPEN_FILES};
    e.data.files = (uhdk_file_list){files, n};
    z_emit(self.app, &e);
    for (NSUInteger i = 0; i < n; i++)
        uhdk_file_release(files[i]);
    [sender replyToOpenOrPrint:NSApplicationDelegateReplySuccess];
}
- (void)refreshMenus {
    ZWindow *selected = nil;
    for (ZWindow *w in self.windows)
        if (w.window.isKeyWindow) {
            selected = w;
            break;
        }
    uhdk_menu *menu = selected.menu ?: self.appMenu;
    NSApp.mainMenu = menu ? makeMenu(menu, selected) : self.fallbackMenu;
    for (ZTray *tray in self.trays)
        [tray refreshMenu];
}
- (void)preferences {
    NSAppearanceName appearance = [NSApp.effectiveAppearance
        bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]];
    uhdk_preferences p = {
        .struct_size = sizeof(p),
        .appearance = [appearance isEqualToString:NSAppearanceNameDarkAqua] ? UHDK_APPEARANCE_DARK
                                                                            : UHDK_APPEARANCE_LIGHT,
        .reduced_motion = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion,
        .high_contrast = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldIncreaseContrast
    };
    z_preferences(self.app, &p);
}
- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
    (void)keyPath;
    (void)object;
    (void)change;
    (void)context;
    [self preferences];
}
@end

@interface ZGrant : NSObject
@property(nonatomic, strong) NSURL *url;
@property(nonatomic) BOOL scoped;
@end
@implementation ZGrant
- (void)dealloc {
    if (self.scoped)
        [self.url stopAccessingSecurityScopedResource];
}
@end
uhdk_status z_native_file_init(uhdk_file *file, uhdk_bytes path, uhdk_text uri, void *grant) {
    @autoreleasepool {
        NSURL *url;
        if (path.len) {
            NSMutableData *terminated = [NSMutableData dataWithBytes:path.ptr
                                                              length:(NSUInteger)path.len];
            uint8_t zero = 0;
            [terminated appendBytes:&zero length:1];
            url = [NSURL fileURLWithFileSystemRepresentation:terminated.bytes
                                                 isDirectory:NO
                                               relativeToURL:nil];
        } else
            url = [NSURL URLWithString:str(uri)];
        if (!url.isFileURL || (url.host.length && ![url.host isEqualToString:@"localhost"]) ||
            url.query || url.fragment)
            return UHDK_STATUS_INVALID_ARGUMENT;
        const char *native = url.fileSystemRepresentation;
        if (!native || native[0] != '/')
            return UHDK_STATUS_INVALID_ARGUMENT;
        ZGrant *g = nil;
        if (grant) {
            g = [ZGrant new];
            g.url = (__bridge NSURL *)grant;
            g.scoped = [g.url startAccessingSecurityScopedResource];
        }
        void *owned = g ? (__bridge_retained void *)g : NULL;
        uhdk_status status = z_file_init(
            file,
            (uhdk_bytes){(const uint8_t *)native, strlen(native)},
            utf8(url.absoluteString),
            utf8(url.lastPathComponent),
            owned
        );
        if (status != UHDK_STATUS_OK && owned) {
            id unused = CFBridgingRelease(owned);
            (void)unused;
        }
        return status;
    }
}
static NSURL *fileURL(uhdk_file *file) {
    uhdk_bytes path = z_file_path(file);
    NSMutableData *d = [NSMutableData dataWithBytes:path.ptr length:(NSUInteger)path.len];
    uint8_t zero = 0;
    [d appendBytes:&zero length:1];
    return [NSURL fileURLWithFileSystemRepresentation:d.bytes isDirectory:NO relativeToURL:nil];
}

@interface ZWatch : NSObject
@property(nonatomic) uhdk_watch *handle;
@property(nonatomic) uhdk_file *root;
@property(nonatomic) FSEventStreamRef stream;
@property(nonatomic, strong) NSString *path;
@property(nonatomic, strong) NSString *observed;
@property(nonatomic) BOOL directory;
@end
@implementation ZWatch
- (void)dealloc {
    if (self.stream) {
        FSEventStreamStop(self.stream);
        FSEventStreamInvalidate(self.stream);
        FSEventStreamRelease(self.stream);
    }
}
@end
static void watchEvents(
    ConstFSEventStreamRef stream,
    void *info,
    size_t count,
    void *paths,
    const FSEventStreamEventFlags flags[],
    const FSEventStreamEventId ids[]
) {
    (void)stream;
    (void)ids;
    ZWatch *watch = (__bridge ZWatch *)info;
    NSArray<NSString *> *names = (__bridge NSArray *)paths;
    for (size_t i = 0; i < count; i++) {
        NSString *path = names[i];
        BOOL unknown =
            (flags[i] &
             (kFSEventStreamEventFlagMustScanSubDirs | kFSEventStreamEventFlagUserDropped |
              kFSEventStreamEventFlagKernelDropped | kFSEventStreamEventFlagEventIdsWrapped)) != 0;
        BOOL invalid = (flags[i] & kFSEventStreamEventFlagRootChanged) != 0;
        BOOL match = [path isEqualToString:watch.path] ||
                     (watch.directory &&
                      [[path stringByDeletingLastPathComponent] isEqualToString:watch.path]);
        if (!match && !unknown && !invalid && ![path isEqualToString:watch.observed])
            continue;
        z_event e = {.type = UHDK_EVENT_WATCH};
        e.data.watch.watch = watch.handle;
        e.data.watch.status = UHDK_STATUS_OK;
        e.data.watch.flags = UHDK_CHANGE_RESCAN_REQUIRED;
        if (invalid) {
            e.data.watch.flags |= UHDK_CHANGE_ROOT_INVALIDATED;
            e.data.watch.status = UHDK_STATUS_UNAVAILABLE;
        }
        if (flags[i] & kFSEventStreamEventFlagItemCreated)
            e.data.watch.flags |= UHDK_CHANGE_CREATED;
        if (flags[i] & kFSEventStreamEventFlagItemRemoved)
            e.data.watch.flags |= UHDK_CHANGE_REMOVED;
        if (flags[i] & kFSEventStreamEventFlagItemModified)
            e.data.watch.flags |= UHDK_CHANGE_CONTENT;
        if (flags[i] &
            (kFSEventStreamEventFlagItemInodeMetaMod | kFSEventStreamEventFlagItemFinderInfoMod |
             kFSEventStreamEventFlagItemXattrMod | kFSEventStreamEventFlagItemChangeOwner))
            e.data.watch.flags |= UHDK_CHANGE_METADATA;
        if (flags[i] & kFSEventStreamEventFlagItemRenamed)
            e.data.watch.flags |= UHDK_CHANGE_RENAMED;
        e.data.watch.file = watch.root;
        uhdk_file *child = NULL;
        if (match && ![path isEqualToString:watch.path]) {
            const char *raw = path.fileSystemRepresentation;
            if (raw)
                child = z_file_from_url(
                    host.app, (uhdk_bytes){(const uint8_t *)raw, strlen(raw)}, NULL
                );
            if (child)
                e.data.watch.file = child;
        }
        z_emit(host.app, &e);
        if (child)
            uhdk_file_release(child);
    }
}
uhdk_status z_native_watch_prepare(uhdk_file *root, uhdk_watch *handle, void **out) {
    @autoreleasepool {
        NSURL *url = fileURL(root);
        struct stat st;
        if (stat(url.fileSystemRepresentation, &st) != 0)
            return errno == ENOENT   ? UHDK_STATUS_NOT_FOUND
                   : errno == EACCES ? UHDK_STATUS_PERMISSION_DENIED
                                     : UHDK_STATUS_OS_ERROR;
        char resolved[PATH_MAX];
        if (!realpath(url.fileSystemRepresentation, resolved))
            return UHDK_STATUS_OS_ERROR;
        ZWatch *watch = [ZWatch new];
        watch.root = root;
        watch.handle = handle;
        watch.path =
            [NSFileManager.defaultManager stringWithFileSystemRepresentation:resolved
                                                                      length:strlen(resolved)];
        watch.directory = S_ISDIR(st.st_mode);
        watch.observed =
            watch.directory ? watch.path : watch.path.stringByDeletingLastPathComponent;
        FSEventStreamContext context = {0, (__bridge void *)watch, NULL, NULL, NULL};
        watch.stream = FSEventStreamCreate(
            NULL,
            watchEvents,
            &context,
            (__bridge CFArrayRef) @[ watch.observed ],
            kFSEventStreamEventIdSinceNow,
            0.05,
            kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagUseCFTypes |
                kFSEventStreamCreateFlagWatchRoot | kFSEventStreamCreateFlagNoDefer
        );
        if (!watch.stream)
            return UHDK_STATUS_OS_ERROR;
        FSEventStreamSetDispatchQueue(watch.stream, dispatch_get_main_queue());
        if (!FSEventStreamStart(watch.stream))
            return UHDK_STATUS_OS_ERROR;
        *out = (__bridge_retained void *)watch;
        return UHDK_STATUS_OK;
    }
}
void z_native_watch_commit(uhdk_watch *handle, void *prepared) {
    z_object_set_native(handle, prepared);
}

static uhdk_status showPanel(uhdk_session *app, const uhdk_file_dialog_desc *d, uint64_t request) {
    if (host.panel)
        return UHDK_STATUS_BUSY;
    NSSavePanel *panel;
    if (d->kind == UHDK_DIALOG_SAVE_FILE)
        panel = [NSSavePanel savePanel];
    else {
        NSOpenPanel *open = [NSOpenPanel openPanel];
        open.canChooseFiles = d->kind != UHDK_DIALOG_OPEN_DIRECTORY;
        open.canChooseDirectories = d->kind == UHDK_DIALOG_OPEN_DIRECTORY;
        open.allowsMultipleSelection = d->kind == UHDK_DIALOG_OPEN_FILES;
        panel = open;
    }
    if (d->title.len)
        panel.title = str(d->title);
    if (d->accept_label.len)
        panel.prompt = str(d->accept_label);
    if (d->suggested_name.len)
        panel.nameFieldStringValue = str(d->suggested_name);
    if (d->initial_directory)
        panel.directoryURL = fileURL(d->initial_directory);
    NSMutableArray *types = [NSMutableArray array];
    BOOL all = NO;
    for (uint64_t i = 0; i < d->filters_len; i++) {
        if (!d->filters[i].extensions.len)
            all = YES;
        for (uint64_t j = 0; j < d->filters[i].extensions.len; j++)
            [types addObject:str(d->filters[i].extensions.ptr[j])];
    }
    if (types.count && !all) {
        panel.allowedFileTypes = types;
        panel.allowsOtherFileTypes = NO;
    }
    host.panel = panel;
    host.panelID = request;
    void (^completion)(NSModalResponse) = ^(NSModalResponse response) {
      if (host.panelID != request)
          return;
      host.panel = nil;
      host.panelID = 0;
      if (response != NSModalResponseOK) {
          z_complete(app, request, UHDK_STATUS_CANCELLED, NULL);
          return;
      }
      NSArray<NSURL *> *urls = [panel isKindOfClass:NSOpenPanel.class]
                                   ? [(NSOpenPanel *)panel URLs]
                                   : (panel.URL ? @[ panel.URL ] : @[]);
      NSMutableData *data = [NSMutableData dataWithLength:urls.count * sizeof(uhdk_file *)];
      uhdk_file **files = data.mutableBytes;
      NSUInteger n = 0;
      for (NSURL *url in urls) {
          const char *raw = url.fileSystemRepresentation;
          uhdk_file *f = z_file_from_url(
              app, (uhdk_bytes){(const uint8_t *)raw, strlen(raw)}, (__bridge void *)url
          );
          if (f)
              files[n++] = f;
      }
      z_request_result result = {0};
      result.value.files = (uhdk_file_list){files, n};
      z_complete(
          app, request, n == urls.count ? UHDK_STATUS_OK : UHDK_STATUS_OUT_OF_MEMORY, &result
      );
      for (NSUInteger i = 0; i < n; i++)
          uhdk_file_release(files[i]);
    };
    if (d->parent) {
        ZWindow *w = (__bridge ZWindow *)z_object_native(d->parent);
        [panel beginSheetModalForWindow:w.window completionHandler:completion];
    } else
        [panel beginWithCompletionHandler:completion];
    return Z_DEFERRED;
}
uhdk_status z_native_start(uhdk_session *app, uhdk_text name) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        host = [ZHost new];
        host.app = app;
        host.windows = [NSMutableArray array];
        host.trays = [NSMutableArray array];
        host.observers = [NSMutableArray array];
        NSMenu *menu = [NSMenu new];
        NSMenuItem *item = [NSMenuItem new];
        [menu addItem:item];
        item.submenu = [NSMenu new];
        [item.submenu addItemWithTitle:[@"Quit " stringByAppendingString:str(name)]
                                action:@selector(terminate:)
                         keyEquivalent:@"q"];
        host.fallbackMenu = menu;
        NSApp.mainMenu = menu;
        NSApp.delegate = host;
        CFRunLoopSourceContext context = {0};
        context.info = app;
        context.perform = sourcePerform;
        source = CFRunLoopSourceCreate(NULL, 0, &context);
        if (!source) {
            host = nil;
            return UHDK_STATUS_OUT_OF_MEMORY;
        }
        CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
        [host.observers
            addObject:
                [NSWorkspace.sharedWorkspace.notificationCenter
                    addObserverForName:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification
                                object:nil
                                 queue:nil
                            usingBlock:^(NSNotification *n) {
                              (void)n;
                              [host preferences];
                            }]];
        [NSApp addObserver:host forKeyPath:@"effectiveAppearance" options:0 context:NULL];
        [host preferences];
        // Prevent AppKit from interpreting process arguments as document-open requests.
        [NSUserDefaults.standardUserDefaults registerDefaults:@{
            @"NSTreatUnknownArgumentsAsOpen" : @NO
        }];
        [NSApp finishLaunching];
        return UHDK_STATUS_OK;
    }
}
void z_native_pump(uint64_t timeout_ns) {
    @autoreleasepool {
        NSDate *until = timeout_ns == UINT64_MAX
                            ? [NSDate distantFuture]
                            : [NSDate dateWithTimeIntervalSinceNow:(double)timeout_ns / 1e9];
        for (unsigned i = 0; i < 64; ++i) {
            NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                                untilDate:i == 0 ? until : [NSDate distantPast]
                                                   inMode:NSDefaultRunLoopMode
                                                  dequeue:YES];
            if (!event)
                break;
            [NSApp sendEvent:event];
        }
        [NSApp updateWindows];
    }
}
void z_native_wake(void) {
    @autoreleasepool {
        if (source) {
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(CFRunLoopGetMain());
            // A source can run without nextEvent returning. Post an event as well so
            // caller-owned polling observes worker completions promptly.
            [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                                location:NSZeroPoint
                                           modifierFlags:0
                                               timestamp:0
                                            windowNumber:0
                                                 context:nil
                                                 subtype:0
                                                   data1:0
                                                   data2:0]
                     atStart:NO];
        }
    }
}
void z_native_again(void) {
    if (!host || host.workTimer)
        return;
    host.workTimer = [NSTimer timerWithTimeInterval:0.001
                                            repeats:NO
                                              block:^(NSTimer *timer) {
                                                (void)timer;
                                                host.workTimer = nil;
                                                z_dispatch(host.app);
                                              }];
    [NSRunLoop.mainRunLoop addTimer:host.workTimer forMode:NSRunLoopCommonModes];
}
void z_native_finish(void) {
    @autoreleasepool {
        [host.workTimer invalidate];
        host.workTimer = nil;
        for (id observer in host.observers)
            [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:observer];
        [NSApp removeObserver:host forKeyPath:@"effectiveAppearance"];
        if (host.appMenu)
            uhdk_menu_release(host.appMenu);
        NSApp.delegate = nil;
        NSApp.mainMenu = nil;
        if (source) {
            CFRunLoopSourceInvalidate(source);
            CFRelease(source);
            source = NULL;
        }
        host = nil;
    }
}
void z_native_cancel(uint64_t id) {
    if (host.panelID == id) {
        NSSavePanel *panel = host.panel;
        host.panelID = 0;
        host.panel = nil;
        [panel cancel:nil];
        [panel orderOut:nil];
        z_complete(host.app, id, UHDK_STATUS_CANCELLED, NULL);
    }
    if (host.popupID == id) {
        if (host.popupTracking)
            [host.popup cancelTracking];
        else {
            host.popup = nil;
            host.popupID = 0;
            z_complete(host.app, id, UHDK_STATUS_CANCELLED, NULL);
        }
    }
}
void z_native_destroy(uint32_t kind, void *native) {
    if (!native)
        return;
    @autoreleasepool {
        id value = kind == Z_KIND_GL ? (__bridge id)native : CFBridgingRelease(native);
        if (kind == Z_KIND_TRAY) {
            ZTray *tray = value;
            [tray.menu cancelTracking];
            tray.item.menu = nil;
            tray.item.button.target = nil;
            [NSStatusBar.systemStatusBar removeStatusItem:tray.item];
            tray.item = nil;
            [host.trays removeObject:tray];
        } else if (kind == Z_KIND_WINDOW) {
            ZWindow *w = value;
            if (w.menu) {
                uhdk_menu_release(w.menu);
                w.menu = NULL;
            }
            w.window.delegate = nil;
            [w.window.parentWindow removeChildWindow:w.window];
            [w.window orderOut:nil];
            [w.window close];
            [host.windows removeObject:w];
            [host refreshMenus];
        } else if (kind == Z_KIND_GL) {
            ZWindow *w = value;
            ZGL *gl = w.gl;
            if (!gl)
                return;
            [gl stopDisplayLink];
            CGLLockContext(gl.context.CGLContextObj);
            [gl.context clearDrawable];
            CGLUnlockContext(gl.context.CGLContextObj);
            w.gl = nil;
        }
    }
}
extern void *objc_autoreleasePoolPush(void);
extern void objc_autoreleasePoolPop(void *);
int z_native_is_main_thread(void) {
    return NSThread.isMainThread;
}
uhdk_status z_native_execute(
    uhdk_session *app,
    const z_command *cmd,
    uint64_t request,
    z_request_result *result
) {
    @autoreleasepool {
        @try {
            ZWindow *w = cmd->target && z_object_kind(cmd->target) == Z_KIND_WINDOW
                             ? (__bridge ZWindow *)z_object_native(cmd->target)
                             : nil;
            switch (cmd->op) {
            case Z_WINDOW: {
                w = [ZWindow new];
                w.handle = cmd->target;
                w.flags = cmd->window.flags;
                w.style = cmd->window.style;
                NSWindowStyleMask style = 0;
                if (w.style.decorated)
                    style |= NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                             NSWindowStyleMaskMiniaturizable;
                if (w.style.resizable)
                    style |= NSWindowStyleMaskResizable;
                NSRect rect = NSMakeRect(
                    0, 0, cmd->window.content_size.width, cmd->window.content_size.height
                );
                w.window = [[NSWindow alloc] initWithContentRect:rect
                                                       styleMask:style
                                                         backing:NSBackingStoreBuffered
                                                           defer:NO];
                if (!w.window)
                    return UHDK_STATUS_OS_ERROR;
                w.window.releasedWhenClosed = NO;
                w.window.title = str(cmd->window.title);
                w.window.acceptsMouseMovedEvents = YES;
                w.view = [[ZView alloc] initWithFrame:rect];
                w.view.owner = w;
                w.view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
                w.window.contentView = w.view;
                w.window.delegate = w;
                w.window.contentMinSize =
                    NSMakeSize(cmd->window.min_size.width, cmd->window.min_size.height);
                w.window.contentMaxSize = NSMakeSize(
                    cmd->window.max_size.width ?: CGFLOAT_MAX,
                    cmd->window.max_size.height ?: CGFLOAT_MAX
                );
                if (cmd->window.parent) {
                    ZWindow *parent = (__bridge ZWindow *)z_object_native(cmd->window.parent);
                    [parent.window addChildWindow:w.window ordered:NSWindowAbove];
                }
                [w.window center];
                [w.window makeFirstResponder:w.view];
                [host.windows addObject:w];
                z_object_set_native(cmd->target, (__bridge_retained void *)w);
                [w metrics];
                break;
            }
            case Z_TITLE:
                w.window.title = str(cmd->text);
                break;
            case Z_SIZE:
                [w.window setContentSize:NSMakeSize(cmd->size.width, cmd->size.height)];
                [w metrics];
                break;
            case Z_STATE:
                w.pendingState = (uint32_t)cmd->number;
                w.hasPendingState = YES;
                [w applyPendingState];
                break;
            case Z_VISIBLE:
                if (cmd->number)
                    [w.window orderFront:nil];
                else
                    [w.window orderOut:nil];
                [w metrics];
                break;
            case Z_STYLE: {
                NSWindowStyleMask mask = w.window.styleMask;
                mask &=
                    ~(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                      NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable);
                if (cmd->style.decorated)
                    mask |= NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                            NSWindowStyleMaskMiniaturizable;
                if (cmd->style.resizable)
                    mask |= NSWindowStyleMaskResizable;
                w.window.styleMask = mask;
                w.style = cmd->style;
                [w metrics];
                break;
            }
            case Z_FOCUS:
                [w.window makeKeyAndOrderFront:nil];
                [NSApp activateIgnoringOtherApps:YES];
                [w metrics];
                break;
            case Z_GL: {
                if (!(w.flags & Z_WINDOW_OPENGL))
                    return UHDK_STATUS_INVALID_ARGUMENT;
                NSOpenGLPixelFormatAttribute attrs[] = {
                    NSOpenGLPFAOpenGLProfile,
                    NSOpenGLProfileVersion4_1Core,
                    NSOpenGLPFAColorSize,
                    24,
                    NSOpenGLPFAAlphaSize,
                    8,
                    NSOpenGLPFADoubleBuffer,
                    NSOpenGLPFAAccelerated,
                    0
                };
                NSOpenGLPixelFormat *format =
                    [[NSOpenGLPixelFormat alloc] initWithAttributes:attrs];
                if (!format)
                    return UHDK_STATUS_UNSUPPORTED;
                ZGL *gl = [ZGL new];
                if (!gl)
                    return UHDK_STATUS_OUT_OF_MEMORY;
                gl.context = [[NSOpenGLContext alloc] initWithFormat:format shareContext:nil];
                if (!gl.context)
                    return UHDK_STATUS_OS_ERROR;
                gl.owner = w;
                [gl.context setView:w.view];
                NSOpenGLContext *previous = NSOpenGLContext.currentContext;
                [gl.context makeCurrentContext];
                GLint major = 0, minor = 0, profile = 0;
                glGetIntegerv(GL_MAJOR_VERSION, &major);
                glGetIntegerv(GL_MINOR_VERSION, &minor);
                glGetIntegerv(GL_CONTEXT_PROFILE_MASK, &profile);
                if (previous)
                    [previous makeCurrentContext];
                else
                    [NSOpenGLContext clearCurrentContext];
                if (major < 3 || (major == 3 && minor < 3) ||
                    !(profile & GL_CONTEXT_CORE_PROFILE_BIT))
                    return UHDK_STATUS_UNSUPPORTED;
                // Layer-backed windows do not reliably block in flushBuffer.
                // Pace with the display link only; never combine two vsync waits.
                GLint interval = 0;
                [gl.context setValues:&interval forParameter:NSOpenGLContextParameterSwapInterval];
                uhdk_status status = [gl startDisplayLink];
                if (status != UHDK_STATUS_OK)
                    return status;
                w.gl = gl;
                [w metrics];
                break;
            }
            case Z_CURSOR: {
                NSCursor *cursor;
                switch (cmd->number) {
                case UHDK_CURSOR_ARROW:
                    cursor = NSCursor.arrowCursor;
                    break;
                case UHDK_CURSOR_TEXT:
                    cursor = NSCursor.IBeamCursor;
                    break;
                case UHDK_CURSOR_CROSSHAIR:
                    cursor = NSCursor.crosshairCursor;
                    break;
                case UHDK_CURSOR_HAND:
                    cursor = NSCursor.pointingHandCursor;
                    break;
                case UHDK_CURSOR_RESIZE_HORIZONTAL:
                    cursor = NSCursor.resizeLeftRightCursor;
                    break;
                case UHDK_CURSOR_RESIZE_VERTICAL:
                    cursor = NSCursor.resizeUpDownCursor;
                    break;
                case UHDK_CURSOR_MOVE:
                    cursor = NSCursor.openHandCursor;
                    break;
                case UHDK_CURSOR_NOT_ALLOWED:
                    cursor = NSCursor.operationNotAllowedCursor;
                    break;
                case UHDK_CURSOR_HIDDEN:
                    cursor = [[NSCursor alloc]
                        initWithImage:[[NSImage alloc] initWithSize:NSMakeSize(1, 1)]
                              hotSpot:NSZeroPoint];
                    break;
                case UHDK_CURSOR_RESIZE_NW_SE:
                case UHDK_CURSOR_RESIZE_NE_SW:
                    return UHDK_STATUS_UNSUPPORTED;
                default:
                    return UHDK_STATUS_UNSUPPORTED;
                }
                w.view.cursor = cursor;
                [w.window invalidateCursorRectsForView:w.view];
                break;
            }
            case Z_POINTER:
                if (cmd->number == UHDK_POINTER_CONFINED)
                    return UHDK_STATUS_UNSUPPORTED;
                if (w.view.capture == (cmd->number == UHDK_POINTER_CAPTURE))
                    break;
                w.view.capture = cmd->number != 0;
                {
                    z_event e = {.type = UHDK_EVENT_POINTER_MODE_CHANGED, .window = w.handle};
                    e.data.pointer_mode = (uint32_t)cmd->number;
                    e.cycle_end_reason = UHDK_CYCLE_CAPTURE_RELEASED;
                    z_emit(app, &e);
                }
                break;
            case Z_FUNCTION_KEYS:
                // This policy controls the Windows native window fallback only.
                break;
            case Z_TEXT_ENABLE:
                w.view.textEnabled = cmd->number != 0;
                if (!cmd->number) {
                    [w.view.deferredInput removeAllObjects];
                    w.view.awaitingSnapshot = NO;
                    [w.view cancelMarked];
                }
                break;
            case Z_TEXT_STATE:
                [w.view applyState:&cmd->text_state];
                break;
            case Z_TEXT_CANCEL:
                [w.view cancelMarked];
                break;
            case Z_DROP:
                if (cmd->number)
                    [w.view registerForDraggedTypes:@[ NSPasteboardTypeFileURL ]];
                else
                    [w.view unregisterDraggedTypes];
                break;
            case Z_CLIP_WRITE:
                [NSPasteboard.generalPasteboard clearContents];
                if (![NSPasteboard.generalPasteboard setString:str(cmd->text)
                                                       forType:NSPasteboardTypeString])
                    return UHDK_STATUS_OS_ERROR;
                break;
            case Z_CLIP_READ: {
                NSString *text =
                    [NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString];
                if (!text)
                    return UHDK_STATUS_NOT_FOUND;
                NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
                if (data.length > cmd->limit)
                    return UHDK_STATUS_BUFFER_TOO_SMALL;
                result->value.text = txt(data);
                z_complete(app, request, UHDK_STATUS_OK, result);
                return Z_DEFERRED;
            }
            case Z_DIALOG:
                return showPanel(app, &cmd->dialog, request);
            case Z_APP_MENU:
                if (host.appMenu)
                    uhdk_menu_release(host.appMenu);
                host.appMenu = cmd->other;
                if (host.appMenu)
                    uhdk_menu_retain(host.appMenu);
                [host refreshMenus];
                break;
            case Z_WINDOW_MENU:
                if (w.menu)
                    uhdk_menu_release(w.menu);
                w.menu = cmd->other;
                if (w.menu)
                    uhdk_menu_retain(w.menu);
                [host refreshMenus];
                break;
            case Z_MENU_FLAGS:
                [host refreshMenus];
                break;
            case Z_POPUP: {
                if (host.popup)
                    return UHDK_STATUS_BUSY;
                ZWindow *parent = (__bridge ZWindow *)z_object_native(cmd->other);
                NSMenu *menu = makeMenu(cmd->target, parent);
                host.popup = menu;
                host.popupID = request;
                host.popupSelected = NO;
                // Run outside z_dispatch: tracking runs a nested loop and must service cancellation.
                NSPoint point = NSMakePoint(cmd->point.x, cmd->point.y);
                CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
                  if (host.popupID != request)
                      return;
                  host.popupTracking = YES;
                  [menu popUpMenuPositioningItem:nil atLocation:point inView:parent.view];
                  BOOL selected = host.popupSelected;
                  host.popupTracking = NO;
                  host.popup = nil;
                  host.popupID = 0;
                  z_complete(app, request, selected ? UHDK_STATUS_OK : UHDK_STATUS_CANCELLED, NULL);
                  z_native_wake();
                });
                CFRunLoopWakeUp(CFRunLoopGetMain());
                // A source can run without nextEvent returning. Post an event as well so
                // caller-owned polling observes worker completions promptly.
                [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                                    location:NSZeroPoint
                                               modifierFlags:0
                                                   timestamp:0
                                                windowNumber:0
                                                     context:nil
                                                     subtype:0
                                                       data1:0
                                                       data2:0]
                         atStart:NO];
                return Z_DEFERRED;
            }
            case Z_ICON: {
                const uhdk_image *i = &cmd->image;
                NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
                    initWithBitmapDataPlanes:NULL
                                  pixelsWide:i->width
                                  pixelsHigh:i->height
                               bitsPerSample:8
                             samplesPerPixel:4
                                    hasAlpha:YES
                                    isPlanar:NO
                              colorSpaceName:NSCalibratedRGBColorSpace
                                bitmapFormat:NSBitmapFormatAlphaNonpremultiplied
                                 bytesPerRow:i->width * 4
                                bitsPerPixel:32];
                if (!rep)
                    return UHDK_STATUS_OUT_OF_MEMORY;
                for (uint32_t y = 0; y < i->height; y++)
                    memcpy(
                        rep.bitmapData + (size_t)y * rep.bytesPerRow,
                        i->pixels.ptr + (size_t)y * i->width * 4,
                        (size_t)i->width * 4
                    );
                NSImage *image = [[NSImage alloc] initWithSize:NSMakeSize(i->width, i->height)];
                [image addRepresentation:rep];
                NSApp.applicationIconImage = image;
                break;
            }
            case Z_URL: {
                NSURL *url = [NSURL URLWithString:str(cmd->text)];
                if (!url || !url.scheme.length)
                    return UHDK_STATUS_INVALID_ARGUMENT;
                if (![NSWorkspace.sharedWorkspace openURL:url])
                    return UHDK_STATUS_OS_ERROR;
                break;
            }
            case Z_DESTROY: {
                uint32_t kind = z_object_kind(cmd->target);
                void *native = z_object_native(cmd->target);
                z_object_set_native(cmd->target, NULL);
                z_native_destroy(kind, native);
                break;
            }
            case Z_REDRAW: {
                z_event e = {.type = UHDK_EVENT_WINDOW_REDRAW, .window = w.handle};
                z_emit(app, &e);
                break;
            }
            default:
                return UHDK_STATUS_INVALID_ARGUMENT;
            }
            return UHDK_STATUS_OK;
        } @catch (NSException *exception) {
            (void)exception;
            return UHDK_STATUS_OS_ERROR;
        }
    }
}
uhdk_status z_native_gl(void *native, uint32_t op, void *out) {
    @autoreleasepool {
        if (op == 4) {
            [NSOpenGLContext clearCurrentContext];
            return UHDK_STATUS_OK;
        }
        ZWindow *w = (__bridge ZWindow *)native;
        ZGL *gl = w.gl;
        if (!gl)
            return UHDK_STATUS_UNAVAILABLE;
        if (op == 1) {
            if (CGLLockContext(gl.context.CGLContextObj) != kCGLNoError)
                return UHDK_STATUS_OS_ERROR;
            [gl.context makeCurrentContext];
            return UHDK_STATUS_OK;
        }
        if (op == 2) {
            [NSOpenGLContext clearCurrentContext];
            CGLUnlockContext(gl.context.CGLContextObj);
            return UHDK_STATUS_OK;
        }
        if (NSOpenGLContext.currentContext != gl.context)
            return UHDK_STATUS_UNAVAILABLE;
        if (op == 6) {
            uhdk_status status = [gl waitForRefresh];
            if (status != UHDK_STATUS_OK)
                return status;
            [gl.context flushBuffer];
        } else if (op == 7)
            gl.swapInterval = *(GLint *)out;
        else
            return UHDK_STATUS_INVALID_ARGUMENT;
        return UHDK_STATUS_OK;
    }
}
uhdk_status z_native_gl_proc(void *native, uhdk_text name, uhdk_gl_proc *out) {
    ZWindow *w = (__bridge ZWindow *)native;
    ZGL *gl = w.gl;
    if (NSOpenGLContext.currentContext != gl.context)
        return UHDK_STATUS_UNAVAILABLE;
    char symbol[256];
    if (name.len >= sizeof(symbol))
        return UHDK_STATUS_INVALID_ARGUMENT;
    memcpy(symbol, name.ptr, (size_t)name.len);
    symbol[name.len] = 0;
    void *address = dlsym(RTLD_DEFAULT, symbol);
    if (!address)
        return UHDK_STATUS_NOT_FOUND;
    _Static_assert(sizeof(address) == sizeof(*out), "function pointer size");
    memcpy(out, &address, sizeof(address));
    return UHDK_STATUS_OK;
}
void z_native_handles(void *native, uhdk_native_window *out) {
    ZWindow *w = (__bridge ZWindow *)native;
    *out = (uhdk_native_window){.struct_size = sizeof(*out),
                                .backend = UHDK_BACKEND_MACOS,
                                .primary = (__bridge void *)w.window,
                                .secondary = (__bridge void *)w.view};
}
