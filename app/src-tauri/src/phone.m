// What an iPhone's one window needs beyond the page it shows: the swipe that goes back, the
// page's own background on the strips of screen the page does not cover, and a little time in
// the background for the page's notices. It also asks where a file the page saves should go.

#import <UIKit/UIKit.h>
#import <WebKit/WebKit.h>

static UIBackgroundTaskIdentifier staying;

static void leave(void) {
  UIBackgroundTaskIdentifier task = staying;
  staying = UIBackgroundTaskInvalid;
  if (task != UIBackgroundTaskInvalid) [[UIApplication sharedApplication] endBackgroundTask:task];
}

// iOS suspends an app about 5 seconds after it leaves the screen, and the page's notices stop
// with it. An app that asks gets about 30 seconds. After that only a push could reach the
// person. Runs on the main thread, as its observers and the handler do.
static void stay_a_little(void) {
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    staying = UIBackgroundTaskInvalid;
    NSNotificationCenter *centre = [NSNotificationCenter defaultCenter];
    NSOperationQueue *main = [NSOperationQueue mainQueue];
    [centre addObserverForName:UIApplicationDidEnterBackgroundNotification
                        object:nil
                         queue:main
                    usingBlock:^(__unused NSNotification *note) {
                      leave();
                      staying = [[UIApplication sharedApplication]
                          beginBackgroundTaskWithName:@"notices"
                                    expirationHandler:^{
                                      leave();
                                    }];
                    }];
    [centre addObserverForName:UIApplicationWillEnterForegroundNotification
                        object:nil
                         queue:main
                    usingBlock:^(__unused NSNotification *note) {
                      leave();
                    }];
  });
}

// Call it on the main thread once the window's web view exists.
void canopy_phone_dress(void *webview) {
  @try {
    WKWebView *view = (__bridge WKWebView *)webview;
    if (!view) return;
    stay_a_little();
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

// Loads the page of forget.rs in a web view nobody sees, and answers once when its title says
// how it went.
@interface CanopyForget : NSObject
@property(nonatomic, strong) WKWebView *view;
@property(nonatomic, copy) void (^answer)(NSString *said);
@end

@implementation CanopyForget
// The view keeps its observer, so this object keeps itself until the answer.
static NSMutableSet<CanopyForget *> *forgetting;

- (void)finish:(NSString *)said {
  if (!self.answer) return;
  void (^answer)(NSString *) = self.answer;
  self.answer = nil;
  [self.view removeObserver:self forKeyPath:@"title"];
  [self.view stopLoading];
  self.view = nil;
  answer(said);
  [forgetting removeObject:self];
}

- (void)observeValueForKeyPath:(NSString *)path
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
  NSString *title = self.view.title;
  if (![title isEqualToString:@"cleared"] && ![title hasPrefix:@"failed"]) return;
  // Not from inside the view's own callback.
  dispatch_async(dispatch_get_main_queue(), ^{
    [self finish:title];
  });
}
@end

void canopy_phone_forget(const char *address, const char *page, void (*done)(void *, const char *), void *to) {
  NSURL *base = [NSURL URLWithString:@(address)];
  NSString *html = @(page);
  dispatch_async(dispatch_get_main_queue(), ^{
    if (!forgetting) forgetting = [NSMutableSet set];
    CanopyForget *forget = [CanopyForget new];
    forget.answer = ^(NSString *said) {
      done(to, said.UTF8String);
    };
    [forgetting addObject:forget];
    // A new configuration has the default data store, the one the app's window uses.
    forget.view = [[WKWebView alloc] initWithFrame:CGRectZero configuration:[WKWebViewConfiguration new]];
    [forget.view addObserver:forget forKeyPath:@"title" options:0 context:NULL];
    [forget.view loadHTMLString:html baseURL:base];
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      [forget finish:@"no answer in time"];
    });
  });
}

// Asks where each file a page saves should go, in the system's own sheet, one after another.
// The sheet copies the file there, and the app's copy goes with its folder afterwards.
@interface CanopySave : NSObject <UIDocumentPickerDelegate>
@property(nonatomic, strong) NSMutableArray<NSURL *> *waiting;
@property(nonatomic, strong) NSURL *asking;
@end

@implementation CanopySave
- (void)next {
  if (self.asking || self.waiting.count == 0) return;
  UIViewController *top = nil;
  for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
    if (![scene isKindOfClass:UIWindowScene.class]) continue;
    for (UIWindow *window in ((UIWindowScene *)scene).windows) {
      if (window.isKeyWindow || !top) top = window.rootViewController;
    }
  }
  while (top.presentedViewController && !top.presentedViewController.isBeingDismissed) {
    top = top.presentedViewController;
  }
  self.asking = self.waiting.firstObject;
  [self.waiting removeObjectAtIndex:0];
  if (!top) {
    NSLog(@"canopy had no window to ask where a file goes");
    [self done];
    return;
  }
  UIDocumentPickerViewController *sheet =
      [[UIDocumentPickerViewController alloc] initForExportingURLs:@[ self.asking ] asCopy:YES];
  sheet.delegate = self;
  [top presentViewController:sheet animated:YES completion:nil];
}

- (void)done {
  [NSFileManager.defaultManager removeItemAtURL:self.asking.URLByDeletingLastPathComponent error:nil];
  self.asking = nil;
  // Not while the sheet is still on its way out.
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{
    [self next];
  });
}

- (void)documentPicker:(__unused UIDocumentPickerViewController *)sheet
    didPickDocumentsAtURLs:(__unused NSArray<NSURL *> *)urls {
  [self done];
}

- (void)documentPickerWasCancelled:(__unused UIDocumentPickerViewController *)sheet {
  [self done];
}
@end

void canopy_phone_save(const char *path) {
  NSURL *file = [NSURL fileURLWithPath:@(path)];
  dispatch_async(dispatch_get_main_queue(), ^{
    static CanopySave *save;
    if (!save) {
      save = [CanopySave new];
      save.waiting = [NSMutableArray array];
    }
    [save.waiting addObject:file];
    [save next];
  });
}
