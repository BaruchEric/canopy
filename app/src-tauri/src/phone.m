// What an iPhone's one window needs beyond the page it shows: the swipe that goes back, and
// the page's own background on the strips of screen the page does not cover.

#import <UIKit/UIKit.h>
#import <WebKit/WebKit.h>

// Call it on the main thread once the window's web view exists.
void canopy_phone_dress(void *webview) {
  @try {
    WKWebView *view = (__bridge WKWebView *)webview;
    if (!view) return;
    // A phone has no back key. A swipe from the screen's edge goes back in the window's
    // history, as in Safari: from the backends screen to the page, and through the page's
    // own views.
    view.allowsBackForwardNavigationGestures = YES;
    // The page stops at the status bar and at the home indicator, and the strips beyond it
    // would be white in a dark room. They take the two theme-color values of ui/index.html.
    UIColor *ground = [UIColor colorWithDynamicProvider:^UIColor *(UITraitCollection *traits) {
      return traits.userInterfaceStyle == UIUserInterfaceStyleDark
                 ? [UIColor colorWithRed:0x12 / 255.0 green:0x1A / 255.0 blue:0x14 / 255.0 alpha:1]
                 : [UIColor colorWithRed:0xFA / 255.0 green:0xFB / 255.0 blue:0xF8 / 255.0 alpha:1];
    }];
    view.backgroundColor = ground;
    view.scrollView.backgroundColor = ground;
    view.underPageBackgroundColor = ground;
    view.superview.backgroundColor = ground;
    view.window.backgroundColor = ground;
  } @catch (NSException *exception) {
    NSLog(@"canopy could not dress its window");
  }
}
