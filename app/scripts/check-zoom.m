// From app/ on a Mac, after cargo test in src-tauri/:
// clang -fobjc-arc -framework AppKit -framework WebKit scripts/check-zoom.m src-tauri/src/zoom.m -o src-tauri/target/check-zoom
// src-tauri/target/check-zoom
// Exercise the menu in this process, without sending keys to the user's app.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#include <unistd.h>

void canopy_zoom_attach(void *webview);

static void press(NSString *key, NSString *base, unsigned short code) {
  NSEventModifierFlags flags = NSEventModifierFlagCommand;
  if (![key isEqualToString:base]) flags |= NSEventModifierFlagShift;
  NSEvent *event = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
      modifierFlags:flags timestamp:0 windowNumber:0 context:nil characters:key
      charactersIgnoringModifiers:key isARepeat:NO keyCode:code];
  NSCAssert([NSApp.mainMenu performKeyEquivalent:event], @"Shortcut failed for %@", key);
}

int main(int argc, const char **argv) {
  @autoreleasepool {
    // The standalone test binary has its own defaults domain.
    if (argc == 1) {
      [NSUserDefaults.standardUserDefaults setInteger:125 forKey:@"CanopyPageZoomPercent"];
      [NSUserDefaults.standardUserDefaults synchronize];
      // Replace this process to check that a fresh instance restores the saved size.
      execl(argv[0], argv[0], "--restore", NULL);
      return 1;
    }
    [NSApplication sharedApplication];
    NSMenu *bar = [NSMenu new];
    [bar addItemWithTitle:@"App" action:nil keyEquivalent:@""].submenu = [NSMenu new];
    NSMenu *view = [[NSMenu alloc] initWithTitle:@"View"];
    [bar addItemWithTitle:@"View" action:nil keyEquivalent:@""].submenu = view;
    NSApp.mainMenu = bar;
    WKWebView *main = [WKWebView new];
    canopy_zoom_attach((__bridge void *)main);
    NSCAssert(main.pageZoom == 1.25, @"saved size after restart");
    press(@"0", @"0", 29);
    NSCAssert(main.pageZoom == 1.0, @"reset");
    press(@"=", @"=", 24);
    NSCAssert(fabs(main.pageZoom - 1.1) < 0.001, @"unshifted plus");
    WKWebView *popout = [WKWebView new];
    canopy_zoom_attach((__bridge void *)popout);
    NSCAssert(popout.pageZoom == main.pageZoom, @"popout inherits zoom");
    press(@"+", @"=", 24);
    NSCAssert(main.pageZoom == 1.25 && popout.pageZoom == 1.25, @"shifted plus");
    press(@"-", @"-", 27);
    NSCAssert(fabs(main.pageZoom - 1.1) < 0.001, @"minus");
    press(@"0", @"0", 29);
    NSCAssert(main.pageZoom == 1 && popout.pageZoom == 1, @"reset both");
    for (int i = 0; i < 5; i++) press(@"-", @"-", 27);
    [view update];
    NSCAssert(main.pageZoom == 0.5 && ![view itemWithTitle:@"Zoom Out"].enabled, @"minimum");
    for (int i = 0; i < 10; i++) press(@"=", @"=", 24);
    [view update];
    NSCAssert(main.pageZoom == 2 && ![view itemWithTitle:@"Zoom In"].enabled, @"maximum");
    press(@"0", @"0", 29);
    puts("PASS  saved zoom, Cmd+=, Cmd++, Cmd+-, Cmd+0, and popout zoom");
  }
}
