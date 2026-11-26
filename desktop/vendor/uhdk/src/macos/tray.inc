/* AppKit status items share the library's retained menu model and event queue. */
@implementation ZTray
- (void)refreshMenu {
    const uhdk_tray_desc *desc = z_tray_desc(self.handle);
    [self.menu cancelTracking];
    self.menu = desc->menu ? makeMenuFor(desc->menu, nil, self.handle) : nil;
    self.item.menu = desc->menu_on_primary ? self.menu : nil;
}
- (void)invoke:(id)sender {
    (void)sender;
    if (NSApp.currentEvent.type == NSEventTypeRightMouseUp) {
        if (self.menu)
            [self.menu popUpMenuPositioningItem:nil
                                     atLocation:NSMakePoint(0, self.item.button.bounds.size.height)
                                         inView:self.item.button];
    } else {
        z_tray_activate(
            self.handle,
            NSApp.currentEvent.type == NSEventTypeOtherMouseUp ? UHDK_TRAY_ACTIVATE_SECONDARY
                                                               : UHDK_TRAY_ACTIVATE_PRIMARY
        );
    }
}
@end

uhdk_status z_native_tray_update(uhdk_tray *handle, const uhdk_tray_desc *desc) {
    @autoreleasepool {
        const uhdk_image *i = &desc->icon;
        NSBitmapImageRep *rep =
            [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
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
        CGFloat height = 18;
        NSSize size = NSMakeSize(height * i->width / i->height, height);
        rep.size = size;
        NSImage *image = [[NSImage alloc] initWithSize:size];
        [image addRepresentation:rep];
        image.template = desc->template_image != 0;
        ZTray *tray = (__bridge ZTray *)z_object_native(handle);
        if (!tray) {
            tray = [ZTray new];
            tray.handle = handle;
            tray.item =
                [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
            if (!tray.item)
                return UHDK_STATUS_UNAVAILABLE;
            tray.item.autosaveName = str(desc->id);
            tray.item.button.target = tray;
            tray.item.button.action = @selector(invoke:);
            [tray.item.button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp |
                                           NSEventMaskOtherMouseUp];
            [host.trays addObject:tray];
            z_object_set_native(handle, (__bridge_retained void *)tray);
        }
        tray.item.button.image = image;
        tray.item.button.toolTip = str(desc->tooltip.len ? desc->tooltip : desc->title);
        [tray.item.button setAccessibilityLabel:str(desc->title)];
        [tray refreshMenu];
        tray.item.visible = !desc->hidden;
        z_tray_state(handle, (uhdk_bool)tray.item.visible, UHDK_STATUS_OK);
        return UHDK_STATUS_OK;
    }
}
