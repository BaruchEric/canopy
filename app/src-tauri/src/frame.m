// Answers bound to the frame that asked, for pages on an https backend.
// WebKit refuses such a page's fetch to Tauri's ipc scheme, and Tauri's postMessage answer
// runs in window main's page, which a popout shares. WebKit hands the answer of a
// WKScriptMessageHandlerWithReply to the one document that posted the message, so the
// shell's hello and its commands reach an https page through the two handlers here.
// frame.rs decides what each one answers. Every function here runs on the main thread,
// except canopy_frame_answer, which any thread may call.
#import <WebKit/WebKit.h>

// A page asked. `kind` 0 is hello and 1 is a command, whose JSON is `body`.
typedef void (*CanopyAsked)(uint64_t ask, int kind, const char *host, long port, const char *label,
                            const char *body);

static NSString *const helloName = @"canopyHello";
static NSString *const callName = @"canopyCall";
// The one answer to a message the shell does not take. It never says why.
static NSString *const refused = @"refused";
// The longest command a page may send, in bytes of JSON.
static const NSUInteger bodyMax = 16 * 1024;

// One message that waits for its answer.
@interface CanopyAsk : NSObject
@property(nonatomic, copy) void (^reply)(id, NSString *);
@property(nonatomic, weak) WKWebView *view;
// The count of documents the view's main frame had taken when the message came.
@property(nonatomic) NSUInteger turn;
@end

@implementation CanopyAsk
@end

@interface CanopyFrames : NSObject <WKScriptMessageHandlerWithReply>
// The backend windows' web views, each with its window's label. Weak keys.
@property(nonatomic, strong) NSMapTable<WKWebView *, NSString *> *views;
// How many documents each view's main frame has taken. Weak keys.
@property(nonatomic, strong) NSMapTable<WKWebView *, NSNumber *> *turns;
// The content controllers that hold the two handlers. Weak.
@property(nonatomic, strong) NSHashTable<WKUserContentController *> *controllers;
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, CanopyAsk *> *asks;
@property(nonatomic) uint64_t next;
@property(nonatomic) CanopyAsked asked;
@end

// The JSON of a command's body: an object of plain values within the size limit, else nil.
static NSString *json_of(id body) {
  if (![body isKindOfClass:NSDictionary.class] || ![NSJSONSerialization isValidJSONObject:body]) {
    return nil;
  }
  NSData *data = [NSJSONSerialization dataWithJSONObject:body options:0 error:nil];
  if (!data || data.length > bodyMax) return nil;
  return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
}

@implementation CanopyFrames
- (instancetype)init {
  if ((self = [super init])) {
    _views = [NSMapTable weakToStrongObjectsMapTable];
    _turns = [NSMapTable weakToStrongObjectsMapTable];
    _controllers = [NSHashTable weakObjectsHashTable];
    _asks = [NSMutableDictionary dictionary];
  }
  return self;
}

// Takes a message only from the main frame of a backend window's view, on an https origin:
// the literal "hello" under the hello name, or an object under the command name. The origin
// comes from the frame that sent the message, never from the body or the view's address.
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message
                 replyHandler:(void (^)(id, NSString *))reply {
  CanopyAsk *ask = nil;
  NSString *label = nil, *host = nil, *body = nil;
  NSInteger port = 0;
  BOOL hello = NO;
  @try {
    WKWebView *view = message.webView;
    label = view ? [self.views objectForKey:view] : nil;
    WKSecurityOrigin *origin = message.frameInfo.securityOrigin;
    hello = [message.name isEqualToString:helloName];
    BOOL taken = NO;
    if (hello) {
      taken = [message.body isKindOfClass:NSString.class] && [message.body isEqualToString:@"hello"];
    } else if ([message.name isEqualToString:callName]) {
      body = json_of(message.body);
      taken = body != nil;
    }
    host = origin.host;
    port = origin.port;
    if (taken && label && self.asked && message.frameInfo.isMainFrame &&
        [origin.protocol isEqualToString:@"https"] && host.length > 0) {
      ask = [CanopyAsk new];
      ask.reply = reply;
      ask.view = view;
      ask.turn = [[self.turns objectForKey:view] unsignedIntegerValue];
    }
  } @catch (NSException *exception) {
    ask = nil;
  }
  if (!ask) {
    reply(nil, refused);
    return;
  }
  uint64_t n = ++self.next;
  self.asks[@(n)] = ask;
  self.asked(n, hello ? 0 : 1, host.UTF8String, (long)port, label.UTF8String, body.UTF8String);
}

// Gives a waiting message its answer, once. The value goes only to a view that is still a
// backend window's, still in a window, and still on the document that asked.
- (void)answer:(uint64_t)n json:(NSString *)json error:(NSString *)error {
  CanopyAsk *ask = self.asks[@(n)];
  if (!ask) return;
  [self.asks removeObjectForKey:@(n)];
  id value = nil;
  @try {
    WKWebView *view = ask.view;
    BOOL there = view && view.window && [self.views objectForKey:view] &&
                 [[self.turns objectForKey:view] unsignedIntegerValue] == ask.turn;
    if (json && there) {
      value = [NSJSONSerialization JSONObjectWithData:[json dataUsingEncoding:NSUTF8StringEncoding]
                                              options:NSJSONReadingFragmentsAllowed
                                                error:nil];
    }
  } @catch (NSException *exception) {
    value = nil;
  }
  if (value) {
    ask.reply(value, nil);
  } else {
    ask.reply(nil, json ? refused : (error ?: refused));
  }
}

// Takes the handlers off every controller that no backend window's view uses any more.
- (void)sweep {
  NSMutableSet<WKUserContentController *> *used = [NSMutableSet set];
  for (WKWebView *view in self.views.keyEnumerator.allObjects) {
    [used addObject:view.configuration.userContentController];
  }
  for (WKUserContentController *controller in self.controllers.allObjects) {
    if ([used containsObject:controller]) continue;
    [controller removeScriptMessageHandlerForName:helloName contentWorld:WKContentWorld.pageWorld];
    [controller removeScriptMessageHandlerForName:callName contentWorld:WKContentWorld.pageWorld];
    [self.controllers removeObject:controller];
  }
}
@end

static CanopyFrames *frames(void) {
  static CanopyFrames *all;
  if (!all) all = [CanopyFrames new];
  return all;
}

// Names the function that hears a page's message. Call it once, at startup.
void canopy_frame_start(CanopyAsked asked) {
  frames().asked = asked;
}

// Lets a backend window's pages reach the shell through the two handlers. The handlers go
// on the view's content controller once, and a popout shares its opener's controller.
// Call it in the turn of the main thread that built the view, before a page can run there.
void canopy_frame_attach(void *webview, const char *label) {
  @try {
    WKWebView *view = (__bridge WKWebView *)webview;
    if (!view || !label) return;
    CanopyFrames *all = frames();
    [all sweep];
    WKUserContentController *controller = view.configuration.userContentController;
    if (![all.controllers containsObject:controller]) {
      [controller addScriptMessageHandlerWithReply:all
                                      contentWorld:WKContentWorld.pageWorld
                                              name:helloName];
      [controller addScriptMessageHandlerWithReply:all
                                      contentWorld:WKContentWorld.pageWorld
                                              name:callName];
      [all.controllers addObject:controller];
    }
    [all.views setObject:[NSString stringWithUTF8String:label] forKey:view];
  } @catch (NSException *exception) {
    NSLog(@"canopy could not attach its frame answers");
  }
}

// A backend window's main frame took a new document. An answer still on its way to the
// document before it is refused.
void canopy_frame_committed(void *webview) {
  @try {
    WKWebView *view = (__bridge WKWebView *)webview;
    if (!view) return;
    CanopyFrames *all = frames();
    NSUInteger turn = [[all.turns objectForKey:view] unsignedIntegerValue];
    [all.turns setObject:@(turn + 1) forKey:view];
  } @catch (NSException *exception) {
  }
}

// A window went away: takes the handlers off a controller that no view uses any more.
void canopy_frame_sweep(void) {
  @try {
    [frames() sweep];
  } @catch (NSException *exception) {
  }
}

// Answers one message, once. `json` is the answer's value, and NULL refuses with `error`,
// or with the one word for a refusal when that is NULL too. A second answer does nothing.
void canopy_frame_answer(uint64_t ask, const char *json, const char *error) {
  NSString *value = json ? [NSString stringWithUTF8String:json] : nil;
  NSString *why = error ? [NSString stringWithUTF8String:error] : nil;
  void (^finish)(void) = ^{
    [frames() answer:ask json:value error:why];
  };
  if (NSThread.isMainThread) {
    finish();
  } else {
    dispatch_async(dispatch_get_main_queue(), finish);
  }
}
