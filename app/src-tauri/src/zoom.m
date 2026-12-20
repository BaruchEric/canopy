// AppKit handles the shortcuts even when a terminal or an iframe has focus.
// Keep the page zoom separate from each panel's own zoom in the web UI.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

static NSString *const zoomKey = @"CanopyPageZoomPercent";
// The same stops as ui/src/surface.ts.
static const NSInteger stops[] = {50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200};
static const NSInteger last = sizeof(stops) / sizeof(stops[0]) - 1;
static const NSInteger normalIndex = 5;

@interface CanopyZoom : NSObject
@property(nonatomic) NSInteger index;
@property(nonatomic, strong) NSHashTable<WKWebView *> *pages;
@end

@implementation CanopyZoom
- (void)changeSize:(NSMenuItem *)item {
  NSInteger step = item.tag;
  self.index = step ? MAX(0, MIN(last, self.index + step)) : normalIndex;
  NSInteger percent = stops[self.index];
  for (WKWebView *page in self.pages) page.pageZoom = percent / 100.0;
  [NSUserDefaults.standardUserDefaults setInteger:percent forKey:zoomKey];
}

- (BOOL)validateMenuItem:(NSMenuItem *)item {
  return item.tag > 0 ? self.index < last : item.tag < 0 ? self.index > 0 : YES;
}

- (void)installIn:(NSMenu *)menu {
  self.pages = [NSHashTable weakObjectsHashTable];
  NSInteger saved = [NSUserDefaults.standardUserDefaults integerForKey:zoomKey];
  self.index = normalIndex;
  for (NSInteger i = 0; i <= last; i++) {
    if (saved == stops[i]) self.index = i;
  }

  NSArray *keys = @[@"0", @"-", @"+", @"="];
  NSArray *titles = @[@"Actual Size", @"Zoom Out", @"Zoom In", @"Zoom In"];
  NSInteger steps[] = {0, -1, 1, 1};
  [menu insertItem:NSMenuItem.separatorItem atIndex:0];
  for (NSUInteger i = 0; i < keys.count; i++) {
    NSMenuItem *item = [menu insertItemWithTitle:titles[i] action:@selector(changeSize:)
                                  keyEquivalent:keys[i] atIndex:i];
    item.target = self;
    item.tag = steps[i];
    item.keyEquivalentModifierMask = NSEventModifierFlagCommand;
    // The unshifted key next to minus also zooms in on US keyboards.
    if ([keys[i] isEqualToString:@"="]) {
      item.hidden = YES;
      item.allowsKeyEquivalentWhenHidden = YES;
    }
  }
}
@end

// Called on the main thread. Tauri installs its default View menu before the first load.
void canopy_zoom_attach(void *webview) {
  static CanopyZoom *zoom;
  @try {
    if (!zoom) {
      NSMenu *view = [NSApp.mainMenu itemWithTitle:@"View"].submenu;
      if (!view) return;
      zoom = [CanopyZoom new];
      [zoom installIn:view];
    }
    WKWebView *page = (__bridge WKWebView *)webview;
    [zoom.pages addObject:page];
    page.pageZoom = stops[zoom.index] / 100.0;
  } @catch (NSException *exception) {
    NSLog(@"canopy could not set up content zoom");
  }
}
