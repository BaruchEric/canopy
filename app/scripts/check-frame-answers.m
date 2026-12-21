// Checks the app's frame answers in app/src-tauri/src/frame.m against real WKWebViews.
// The fixture is compiled together with frame.m, registers a stub that records every ask,
// and answers from the stub with sentinel values. It contacts no network, uses no Keychain
// and starts no Tauri. Every page carries a policy that blocks connections, every view uses a
// data store that is not kept on disk, and no window is ever shown on screen.
// Run it with: bash app/scripts/check-frame-answers.sh
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

// The C interface of frame.m.
typedef void (*CanopyAsked)(uint64_t ask, int kind, const char *host, long port, const char *label,
                            const char *body);
void canopy_frame_start(CanopyAsked asked);
void canopy_frame_attach(void *webview, const char *label);
void canopy_frame_committed(void *webview);
void canopy_frame_sweep(void);
void canopy_frame_answer(uint64_t ask, const char *json, const char *error);

// Every ask the stub heard, in order, as dictionaries. A NULL string is NSNull.
static NSMutableArray<NSDictionary *> *calls;
// The name of the case that runs now, for notes.
static NSString *current;

static void asked(uint64_t ask, int kind, const char *host, long port, const char *label,
                  const char *body) {
  [calls addObject:@{
    @"ask" : @(ask),
    @"kind" : @(kind),
    @"host" : host ? @(host) : NSNull.null,
    @"port" : @(port),
    @"label" : label ? @(label) : NSNull.null,
    @"body" : body ? @(body) : NSNull.null,
  }];
}

static void note(NSString *format, ...) NS_FORMAT_FUNCTION(1, 2);
static void note(NSString *format, ...) {
  va_list list;
  va_start(list, format);
  NSString *text = [[NSString alloc] initWithFormat:format arguments:list];
  va_end(list);
  printf("NOTE %s: %s\n", current.UTF8String, text.UTF8String);
}

// Ends a case with a failure when the condition holds.
#define FAILIF(condition, ...)                                                                    \
  do {                                                                                            \
    if (condition) return [NSString stringWithFormat:__VA_ARGS__];                                \
  } while (0)

// Runs the main run loop, and any AppKit events, until the condition holds or time runs out.
static BOOL spinUntil(BOOL (^done)(void), NSTimeInterval seconds) {
  NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
  while (!done()) {
    if (end.timeIntervalSinceNow <= 0) return NO;
    @autoreleasepool {
      NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                          untilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]
                                             inMode:NSDefaultRunLoopMode
                                            dequeue:YES];
      if (event) [NSApp sendEvent:event];
    }
  }
  return YES;
}

static void spinFor(NSTimeInterval seconds) {
  spinUntil(^{ return NO; }, seconds);
}

// The navigation delegate of every view. It tells frame.m when a main frame commits, as the
// app does, and counts commits and finished loads per view. It is also the script message
// handler that case 17 adds by itself.
@interface Harness : NSObject <WKNavigationDelegate, WKScriptMessageHandlerWithReply>
@property(nonatomic, strong) NSMapTable<WKWebView *, NSNumber *> *commits;
@property(nonatomic, strong) NSMapTable<WKWebView *, NSNumber *> *loads;
@end

@implementation Harness
- (instancetype)init {
  if ((self = [super init])) {
    _commits = [NSMapTable weakToStrongObjectsMapTable];
    _loads = [NSMapTable weakToStrongObjectsMapTable];
  }
  return self;
}

- (void)bump:(NSMapTable *)table view:(WKWebView *)view {
  [table setObject:@([[table objectForKey:view] unsignedIntegerValue] + 1) forKey:view];
}

- (NSUInteger)commitsOf:(WKWebView *)view {
  return [[self.commits objectForKey:view] unsignedIntegerValue];
}

- (NSUInteger)loadsOf:(WKWebView *)view {
  return [[self.loads objectForKey:view] unsignedIntegerValue];
}

// Lets through only the loads the fixture starts with loadHTMLString and the child frames they
// hold. A reload of such a page asks the network for the base URL, so the fixture cancels any
// other kind of navigation to stay offline.
- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decision {
  if (action.navigationType == WKNavigationTypeOther) {
    decision(WKNavigationActionPolicyAllow);
    return;
  }
  printf("NOTE %s: cancelled a navigation of type %ld to %s\n", current.UTF8String,
         (long)action.navigationType, action.request.URL.absoluteString.UTF8String);
  decision(WKNavigationActionPolicyCancel);
}

- (void)webView:(WKWebView *)webView didCommitNavigation:(WKNavigation *)navigation {
  canopy_frame_committed((__bridge void *)webView);
  [self bump:self.commits view:webView];
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
  [self bump:self.loads view:webView];
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
  printf("NOTE %s: a load failed: %s\n", current.UTF8String,
         error.localizedDescription.UTF8String);
  [self bump:self.loads view:webView];
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
  printf("NOTE %s: a load failed before commit: %s\n", current.UTF8String,
         error.localizedDescription.UTF8String);
  [self bump:self.loads view:webView];
}

- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message
                 replyHandler:(void (^)(id, NSString *))reply {
  reply(@"harness", nil);
}
@end

static Harness *harness;

// A web view in a window that is never ordered front.
@interface Pane : NSObject
@property(nonatomic, strong) WKWebView *view;
@property(nonatomic, strong) NSWindow *window;
@end

@implementation Pane
@end

static WKWebViewConfiguration *freshConfig(void) {
  static WKWebsiteDataStore *store;
  if (!store) store = WKWebsiteDataStore.nonPersistentDataStore;
  WKWebViewConfiguration *config = [WKWebViewConfiguration new];
  config.websiteDataStore = store;
  return config;
}

// Makes a view on the configuration, puts it in a window, and attaches it when a label is given.
static Pane *paneWith(WKWebViewConfiguration *config, NSString *label) {
  Pane *pane = [Pane new];
  pane.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(-20000, -20000, 480, 320)
                                            styleMask:NSWindowStyleMaskBorderless
                                              backing:NSBackingStoreBuffered
                                                defer:YES];
  pane.window.releasedWhenClosed = NO;
  pane.view = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, 480, 320) configuration:config];
  pane.view.navigationDelegate = harness;
  pane.window.contentView = pane.view;
  if (label) canopy_frame_attach((__bridge void *)pane.view, label.UTF8String);
  return pane;
}

static Pane *pane(NSString *label) {
  return paneWith(freshConfig(), label);
}

// A page whose policy blocks every connection.
static NSString *page(NSString *body) {
  return [NSString stringWithFormat:@"<!doctype html><html><head>"
                                     "<meta http-equiv=\"Content-Security-Policy\" "
                                     "content=\"connect-src 'none'\"></head><body>%@</body></html>",
                                    body ?: @""];
}

// Loads HTML with a base URL, or with none when base is nil, and waits until it finished.
static BOOL load(WKWebView *view, NSString *html, NSString *base) {
  NSUInteger before = [harness loadsOf:view];
  [view loadHTMLString:html baseURL:base ? [NSURL URLWithString:base] : nil];
  return spinUntil(^{ return (BOOL)([harness loadsOf:view] > before); }, 10);
}

// Runs a script in the main frame's page world and waits for its result.
static id runJS(WKWebView *view, NSString *body, NSDictionary *arguments, NSError **errorOut) {
  __block BOOL done = NO;
  __block id result = nil;
  __block NSError *failure = nil;
  [view callAsyncJavaScript:body
                  arguments:arguments ?: @{}
                    inFrame:nil
             inContentWorld:WKContentWorld.pageWorld
          completionHandler:^(id value, NSError *error) {
            result = value;
            failure = error;
            done = YES;
          }];
  if (!spinUntil(^{ return done; }, 5)) {
    failure = [NSError errorWithDomain:@"fixture"
                                  code:1
                              userInfo:@{NSLocalizedDescriptionKey : @"the script timed out"}];
  }
  if (errorOut) *errorOut = failure;
  return result;
}

static id parse(id text) {
  if (![text isKindOfClass:NSString.class] || [text length] == 0) return nil;
  return [NSJSONSerialization JSONObjectWithData:[text dataUsingEncoding:NSUTF8StringEncoding]
                                         options:NSJSONReadingFragmentsAllowed
                                           error:nil];
}

static NSString *describe(id value) {
  if (!value) return @"(nothing)";
  if ([NSJSONSerialization isValidJSONObject:value]) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:0 error:nil];
    NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (text.length > 300) text = [[text substringToIndex:300] stringByAppendingString:@"..."];
    return text;
  }
  return [value description];
}

// Keeps each message's promise outcome on window.__o under a key, so a case can post now and
// read the outcome later without the script waiting for the answer.
static NSString *const trackJS =
    @"window.__o = window.__o || {};\n"
     "const say = (e) => String(e && e.message !== undefined ? e.message : e);\n"
     "const track = (key, make) => {\n"
     "  __o[key] = {s: 'pending'};\n"
     "  let p;\n"
     "  try { p = make(); } catch (e) { __o[key] = {s: 'threw', m: say(e)}; return; }\n"
     "  Promise.resolve(p).then(\n"
     "    (v) => { __o[key] = {s: 'fulfilled', t: v === null ? 'null' : typeof v, v: v}; },\n"
     "    (e) => { __o[key] = {s: 'rejected', m: say(e)}; });\n"
     "};\n";

// Posts a message to a handler from the top frame and returns without waiting for the answer.
static BOOL post(WKWebView *view, NSString *key, NSString *name, NSString *bodyExpression) {
  NSString *script = [trackJS
      stringByAppendingFormat:
          @"track(key, () => window.webkit.messageHandlers[name].postMessage(%@));\nreturn true;",
          bodyExpression];
  NSError *error = nil;
  id result = runJS(view, script, @{@"key" : key, @"name" : name}, &error);
  if (error) printf("NOTE %s: posting failed: %s\n", current.UTF8String, error.description.UTF8String);
  return [result isEqual:@YES];
}

static BOOL hello(WKWebView *view, NSString *key) {
  return post(view, key, @"canopyHello", @"'hello'");
}

// Waits until the outcome under the key is no longer pending, and returns it.
static NSDictionary *outcome(WKWebView *view, NSString *key) {
  NSDate *end = [NSDate dateWithTimeIntervalSinceNow:5];
  while (YES) {
    id text = runJS(view, @"const o = (window.__o || {})[key]; return o ? JSON.stringify(o) : '';",
                    @{@"key" : key}, nil);
    NSDictionary *found = parse(text);
    if (found && ![found[@"s"] isEqual:@"pending"]) return found;
    if (end.timeIntervalSinceNow <= 0) return found ?: @{@"s" : @"missing"};
    spinFor(0.02);
  }
}

static BOOL waitCalls(NSUInteger start, NSUInteger n) {
  return spinUntil(^{ return (BOOL)(calls.count >= start + n); }, 5);
}

// An answer in the shape the shell gives a hello, with a sentinel token.
static NSString *tokens(NSString *sentinel) {
  return [NSString
      stringWithFormat:@"{\"version\":1,\"tokens\":{\"canopy.token.https://a.invalid:8443\":\"%@\"}}",
                       sentinel];
}

static BOOL hasToken(NSDictionary *result, NSString *sentinel) {
  if (![result[@"s"] isEqual:@"fulfilled"]) return NO;
  NSDictionary *value = result[@"v"];
  if (![value isKindOfClass:NSDictionary.class]) return NO;
  NSDictionary *all = value[@"tokens"];
  if (![all isKindOfClass:NSDictionary.class]) return NO;
  return [all[@"canopy.token.https://a.invalid:8443"] isEqual:sentinel] && [value[@"version"] isEqual:@1];
}

// Answers through frame.m and reports an exception that escapes it.
static NSString *answer(uint64_t ask, const char *json, const char *error) {
  @try {
    canopy_frame_answer(ask, json, error);
  } @catch (NSException *exception) {
    return [NSString stringWithFormat:@"canopy_frame_answer threw %@: %@", exception.name,
                                      exception.reason];
  }
  return nil;
}

static uint64_t askAt(NSUInteger index) {
  return [calls[index][@"ask"] unsignedLongLongValue];
}

// Lists the places on the current page whose text contains the given string: every own global
// that JSON can render, the markup, the title, the address and the window name.
static NSString *const scanJS =
    @"const found = [];\n"
     "for (const k of Object.getOwnPropertyNames(window)) {\n"
     "  let s;\n"
     "  try { s = JSON.stringify(window[k]); } catch (e) { continue; }\n"
     "  if (typeof s === 'string' && s.includes(text)) found.push(k);\n"
     "}\n"
     "const places = [['outerHTML', document.documentElement.outerHTML], ['title', document.title],\n"
     "  ['location', String(location.href)], ['name', window.name]];\n"
     "for (const [place, v] of places) { if (String(v).includes(text)) found.push(place); }\n"
     "return JSON.stringify({leak: window.leak === undefined ? '(undefined)' : window.leak,\n"
     "  found: found, tracked: typeof window.__o});";

static NSDictionary *scan(WKWebView *view, NSString *text) {
  NSError *error = nil;
  id result = runJS(view, scanJS, @{@"text" : text}, &error);
  if (error) return @{@"error" : error.localizedDescription ?: @"script failed"};
  return parse(result) ?: @{@"error" : @"no result"};
}

// A child frame that posts hello when its parent sends it "go", and sends the outcome back.
// The text has no double quote and no ampersand so it fits a srcdoc attribute as it is.
static NSString *const childHTML =
    @"<script>"
     "addEventListener('message', function (event) {"
     "  if (event.data !== 'go') return;"
     "  function tell(o) { parent.postMessage(o, '*'); }"
     "  function say(e) { return String(e ? (e.message !== undefined ? e.message : e) : e); }"
     "  try {"
     "    var p = window.webkit.messageHandlers.canopyHello.postMessage('hello');"
     "    p.then(function (v) { tell({s: 'fulfilled', v: v}); },"
     "           function (e) { tell({s: 'rejected', m: say(e)}); });"
     "  } catch (e) { tell({s: 'threw', m: say(e)}); }"
     "});"
     "</script>";

static NSString *const parentListenJS =
    @"<script>addEventListener('message', (e) => { if (e.source !== window) window.__child = e.data; });"
     "</script>";

// Loads a page with one child frame, asks the child to post hello, and returns its outcome.
static NSDictionary *childHello(WKWebView *view, NSString *frameAttributes) {
  NSString *html = page([NSString
      stringWithFormat:@"%@<iframe id=\"c\" %@ srcdoc=\"%@\"></iframe>", parentListenJS,
                       frameAttributes, childHTML]);
  if (!load(view, html, @"https://a.invalid:8443/")) return @{@"s" : @"page did not load"};
  runJS(view, @"window.__child = null; document.getElementById('c').contentWindow.postMessage('go', '*'); return true;",
        nil, nil);
  NSDate *end = [NSDate dateWithTimeIntervalSinceNow:5];
  while (end.timeIntervalSinceNow > 0) {
    NSDictionary *found = parse(runJS(view, @"return window.__child ? JSON.stringify(window.__child) : '';", nil, nil));
    if (found) return found;
    spinFor(0.02);
  }
  return @{@"s" : @"no answer from the child"};
}

#pragma mark - Cases

static NSString *topFrameHello(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  FAILIF(!hello(p.view, @"h"), @"the script did not post");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  NSDictionary *call = calls[start];
  FAILIF(![call[@"kind"] isEqual:@0], @"kind was %@", call[@"kind"]);
  FAILIF(![call[@"host"] isEqual:@"a.invalid"], @"host was %@", call[@"host"]);
  FAILIF(![call[@"port"] isEqual:@8443], @"port was %@", call[@"port"]);
  FAILIF(![call[@"label"] isEqual:@"main"], @"label was %@", call[@"label"]);
  FAILIF(call[@"body"] != NSNull.null, @"body was %@", call[@"body"]);
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  NSDictionary *result = outcome(p.view, @"h");
  FAILIF(!hasToken(result, @"SENTINEL-A"), @"the page got %@", describe(result));
  spinFor(0.1);
  FAILIF(calls.count != start + 1, @"the stub was called %lu times", (unsigned long)(calls.count - start));
  return nil;
}

static NSString *childRefused(NSString *attributes) {
  Pane *p = pane(@"main");
  NSUInteger start = calls.count;
  NSDictionary *result = childHello(p.view, attributes);
  spinFor(0.1);
  FAILIF(calls.count != start, @"the stub was called with %@ (child outcome %@)",
         describe(calls.lastObject), describe(result));
  NSString *state = result[@"s"];
  FAILIF(!([state isEqual:@"rejected"] || [state isEqual:@"threw"]), @"the child got %@",
         describe(result));
  note(@"the child's message %@ with \"%@\"", [state isEqual:@"rejected"] ? @"was rejected" : @"threw",
       result[@"m"]);
  return nil;
}

static NSString *sameOriginChild(void) {
  return childRefused(@"");
}

static NSString *sandboxedChild(void) {
  return childRefused(@"sandbox=\"allow-scripts\"");
}

// Posts each body expression to a handler on the top frame and expects every one refused.
static NSString *refuseBodies(NSString *handler, NSArray<NSString *> *bodies, NSString *origin) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), origin), @"the page did not load");
  NSUInteger start = calls.count;
  NSMutableArray *bad = [NSMutableArray array];
  for (NSUInteger i = 0; i < bodies.count; i++) {
    NSString *key = [NSString stringWithFormat:@"b%lu", (unsigned long)i];
    post(p.view, key, handler, bodies[i]);
    NSDictionary *result = outcome(p.view, key);
    NSString *shown = bodies[i].length > 40 ? [[bodies[i] substringToIndex:40] stringByAppendingString:@"..."] : bodies[i];
    if ([result[@"s"] isEqual:@"threw"]) {
      note(@"posting %@ threw \"%@\"", shown, result[@"m"]);
    } else if (![result[@"s"] isEqual:@"rejected"]) {
      [bad addObject:[NSString stringWithFormat:@"%@ gave %@", shown, describe(result)]];
    }
  }
  spinFor(0.1);
  FAILIF(calls.count != start, @"the stub was called %lu times, last %@",
         (unsigned long)(calls.count - start), describe(calls.lastObject));
  FAILIF(bad.count, @"%@", [bad componentsJoinedByString:@"; "]);
  return nil;
}

static NSString *wrongHelloBodies(void) {
  return refuseBodies(@"canopyHello", @[ @"'token_set'", @"{}", @"null", @"42" ], @"https://a.invalid:8443/");
}

static NSString *topFrameCommands(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  NSString *command = @"{cmd: 'set_count', args: {count: 3}}";
  FAILIF(!post(p.view, @"c1", @"canopyCall", command), @"the script did not post");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  NSDictionary *call = calls[start];
  FAILIF(![call[@"kind"] isEqual:@1], @"kind was %@", call[@"kind"]);
  id body = parse(call[@"body"]);
  NSDictionary *expected = @{@"cmd" : @"set_count", @"args" : @{@"count" : @3}};
  FAILIF(![body isEqual:expected], @"body was %@", call[@"body"]);
  FAILIF(![call[@"host"] isEqual:@"a.invalid"] || ![call[@"port"] isEqual:@8443] ||
             ![call[@"label"] isEqual:@"main"],
         @"the call was %@", describe(call));
  NSString *thrown = answer(askAt(start), "null", NULL);
  FAILIF(thrown, @"%@", thrown);
  NSDictionary *result = outcome(p.view, @"c1");
  FAILIF(![result[@"s"] isEqual:@"fulfilled"] || ![result[@"t"] isEqual:@"null"],
         @"an answer of null gave %@", describe(result));

  FAILIF(!post(p.view, @"c2", @"canopyCall", command), @"the second script did not post");
  FAILIF(!waitCalls(start, 2), @"the stub was not called a second time");
  thrown = answer(askAt(start + 1), "\"granted\"", NULL);
  FAILIF(thrown, @"%@", thrown);
  result = outcome(p.view, @"c2");
  FAILIF(![result[@"s"] isEqual:@"fulfilled"] || ![result[@"v"] isEqual:@"granted"],
         @"an answer of \"granted\" gave %@", describe(result));

  FAILIF(!post(p.view, @"c3", @"canopyCall", command), @"the third script did not post");
  FAILIF(!waitCalls(start, 3), @"the stub was not called a third time");
  thrown = answer(askAt(start + 2), NULL, "That is not a canopy token key.");
  FAILIF(thrown, @"%@", thrown);
  result = outcome(p.view, @"c3");
  FAILIF(![result[@"s"] isEqual:@"rejected"] ||
             ![result[@"m"] containsString:@"That is not a canopy token key."],
         @"a refusal gave %@", describe(result));
  return nil;
}

static NSString *badCommandBodies(void) {
  return refuseBodies(@"canopyCall",
                      @[
                        @"'set_count'", @"['set_count', 3]", @"7",
                        @"{cmd: 'set_count', args: {text: 'a'.repeat(20000)}}"
                      ],
                      @"https://a.invalid:8443/");
}

static NSString *httpPage(void) {
  return refuseBodies(@"canopyHello", @[ @"'hello'" ], @"http://127.0.0.1:7850/");
}

static NSString *originForms(void) {
  NSArray<NSString *> *forms = @[
    @"https://a.invalid/", @"https://a.invalid:443/", @"https://a.invalid:8443/",
    @"https://[2001:db8::1]:8443/", @"https://[2001:db8::1]/", @"https://xn--bcher-kva.invalid/",
    @"https://A.INVALID:8443/"
  ];
  Pane *p = pane(@"main");
  NSMutableArray *bad = [NSMutableArray array];
  for (NSString *form in forms) {
    if (!load(p.view, page(nil), form)) {
      printf("ORIGIN %s -> page did not load\n", form.UTF8String);
      [bad addObject:form];
      continue;
    }
    NSString *origin = runJS(p.view, @"return self.origin + ' ' + location.href;", nil, nil);
    NSUInteger start = calls.count;
    hello(p.view, @"o");
    if (!waitCalls(start, 1)) {
      NSDictionary *result = outcome(p.view, @"o");
      printf("ORIGIN %s -> not reached (page origin %s, outcome %s)\n", form.UTF8String,
             [origin description].UTF8String, describe(result).UTF8String);
      [bad addObject:form];
      continue;
    }
    NSDictionary *call = calls[start];
    printf("ORIGIN %s -> host=%s port=%s\n", form.UTF8String,
           [call[@"host"] description].UTF8String, [call[@"port"] description].UTF8String);
    note(@"page origin for %@ is %@", form, origin);
    answer(askAt(start), tokens(@"SENTINEL-O").UTF8String, NULL);
    NSDictionary *result = outcome(p.view, @"o");
    if (!hasToken(result, @"SENTINEL-O")) {
      [bad addObject:[NSString stringWithFormat:@"%@ gave %@", form, describe(result)]];
    }
  }
  FAILIF(bad.count, @"%@", [bad componentsJoinedByString:@"; "]);
  return nil;
}

static NSString *opaqueOrigin(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), nil), @"the page did not load");
  note(@"the page with no base URL is at %@",
       runJS(p.view, @"return location.href + ', origin ' + self.origin;", nil, nil));
  NSUInteger start = calls.count;
  hello(p.view, @"h");
  NSDictionary *result = outcome(p.view, @"h");
  spinFor(0.1);
  FAILIF(calls.count != start, @"the stub was called with %@", describe(calls.lastObject));
  FAILIF(!([result[@"s"] isEqual:@"rejected"] || [result[@"s"] isEqual:@"threw"]), @"the page got %@",
         describe(result));
  note(@"the message %@ with \"%@\"", result[@"s"], result[@"m"]);
  return nil;
}

static NSString *sharedController(void) {
  WKWebViewConfiguration *config = freshConfig();
  Pane *first = paneWith(config, @"main");
  Pane *second = paneWith(config, nil);
  FAILIF(first.view.configuration.userContentController != second.view.configuration.userContentController,
         @"the two views do not share a content controller");
  FAILIF(!load(first.view, page(nil), @"https://a.invalid:8443/"), @"the first page did not load");
  FAILIF(!load(second.view, page(nil), @"https://a.invalid:8443/"), @"the second page did not load");

  NSUInteger start = calls.count;
  hello(second.view, @"before");
  NSDictionary *result = outcome(second.view, @"before");
  spinFor(0.1);
  FAILIF(calls.count != start, @"the unattached view reached the stub: %@", describe(calls.lastObject));
  FAILIF(![result[@"s"] isEqual:@"rejected"], @"the unattached view got %@", describe(result));

  // frame.m catches an exception in attach and only logs it, so an exception from adding the
  // handlers twice would skip recording the label. The label reaching the stub shows it ran.
  @try {
    canopy_frame_attach((__bridge void *)second.view, "pop-1");
  } @catch (NSException *exception) {
    return [NSString stringWithFormat:@"attaching the second view threw %@", exception.reason];
  }
  hello(second.view, @"after");
  FAILIF(!waitCalls(start, 1), @"the attached second view did not reach the stub");
  NSDictionary *call = calls[start];
  FAILIF(![call[@"label"] isEqual:@"pop-1"], @"label was %@", call[@"label"]);
  answer(askAt(start), tokens(@"SENTINEL-P").UTF8String, NULL);
  result = outcome(second.view, @"after");
  FAILIF(!hasToken(result, @"SENTINEL-P"), @"the second view got %@", describe(result));

  // The first view still reaches the stub under its own label, once.
  hello(first.view, @"first");
  FAILIF(!waitCalls(start, 2), @"the first view no longer reaches the stub");
  call = calls[start + 1];
  FAILIF(![call[@"label"] isEqual:@"main"], @"the first view's label was %@", call[@"label"]);
  answer(askAt(start + 1), tokens(@"SENTINEL-M").UTF8String, NULL);
  result = outcome(first.view, @"first");
  FAILIF(!hasToken(result, @"SENTINEL-M"), @"the first view got %@", describe(result));
  spinFor(0.1);
  FAILIF(calls.count != start + 2, @"the stub was called %lu times", (unsigned long)(calls.count - start));
  return nil;
}

static NSString *answeredOnce(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  hello(p.view, @"h");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  thrown = answer(askAt(start), tokens(@"SENTINEL-B").UTF8String, NULL);
  FAILIF(thrown, @"the second answer: %@", thrown);
  thrown = answer(askAt(start), NULL, "late refusal");
  FAILIF(thrown, @"the third answer: %@", thrown);
  spinFor(0.1);
  NSDictionary *result = outcome(p.view, @"h");
  FAILIF(!hasToken(result, @"SENTINEL-A"), @"the page got %@", describe(result));
  return nil;
}

static NSString *navigationDuringAnswer(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the first page did not load");
  NSUInteger start = calls.count;
  hello(p.view, @"h");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  NSUInteger commits = [harness commitsOf:p.view];
  FAILIF(!load(p.view, page(@"<script>window.leak = 'none';</script>"), @"https://b.invalid:8443/"),
         @"the second page did not load");
  FAILIF([harness commitsOf:p.view] != commits + 1, @"the second page committed %lu times",
         (unsigned long)([harness commitsOf:p.view] - commits));
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  spinFor(0.3);
  NSDictionary *found = scan(p.view, @"SENTINEL-A");
  FAILIF(found[@"error"], @"the new page could not be read: %@", found[@"error"]);
  FAILIF(![found[@"leak"] isEqual:@"none"], @"window.leak is %@", found[@"leak"]);
  FAILIF([found[@"found"] count], @"the new page holds SENTINEL-A in %@", describe(found[@"found"]));
  FAILIF(![found[@"tracked"] isEqual:@"undefined"], @"the new page has window.__o");
  FAILIF(calls.count != start + 1, @"the stub was called again");
  return nil;
}

static NSString *sameDocumentNavigation(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  hello(p.view, @"h");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  NSUInteger commits = [harness commitsOf:p.view];
  id address = runJS(p.view, @"history.pushState({}, '', '/next'); location.hash = 'x'; return location.href;",
                     nil, nil);
  spinFor(0.3);
  NSUInteger extra = [harness commitsOf:p.view] - commits;
  note(@"the page moved to %@ and didCommitNavigation fired %lu times for it", address, (unsigned long)extra);
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  NSDictionary *result = outcome(p.view, @"h");
  FAILIF(extra, @"didCommitNavigation fired %lu times for a same-document navigation, and the page got %@",
         (unsigned long)extra, describe(result));
  FAILIF(!hasToken(result, @"SENTINEL-A"), @"the page got %@", describe(result));
  return nil;
}

static NSString *closedWindow(void) {
  __weak WKWebView *weakView = nil;
  __weak NSWindow *weakWindow = nil;
  NSUInteger start = calls.count;
  @autoreleasepool {
    Pane *p = pane(@"main");
    FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
    hello(p.view, @"h");
    FAILIF(!waitCalls(start, 1), @"the stub was not called");
    weakView = p.view;
    weakWindow = p.window;
    p.window.contentView = [[NSView alloc] initWithFrame:NSZeroRect];
    p.view = nil;
    p.window = nil;
  }
  BOOL gone = spinUntil(^{ return (BOOL)(weakView == nil && weakWindow == nil); }, 5);
  FAILIF(!gone, @"the view %@ and the window %@ after five seconds",
         weakView ? @"is still alive" : @"deallocated", weakWindow ? @"is still alive" : @"deallocated");
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  spinFor(0.2);
  return nil;
}

static NSString *viewOutOfWindow(void) {
  Pane *p = pane(@"main");
  FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  hello(p.view, @"h");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  p.window.contentView = [[NSView alloc] initWithFrame:NSZeroRect];
  FAILIF(p.view.window != nil, @"the view is still in a window");
  NSString *thrown = answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  spinFor(0.2);
  p.window.contentView = p.view;
  NSDictionary *result = outcome(p.view, @"h");
  FAILIF(![result[@"s"] isEqual:@"rejected"], @"the page got %@", describe(result));
  note(@"the page's message was rejected with \"%@\"", result[@"m"]);
  return nil;
}

// WebKit's reload of a page from loadHTMLString or loadSimulatedRequest fetches the base URL
// from the network, which the fixture must not do. So the reload here loads the same markup at
// the same address again: a new document in the same view's main frame, as a reload gives.
static NSString *reloadPage(void) {
  Pane *p = pane(@"main");
  NSString *html = page(@"<p>reload</p>");
  FAILIF(!load(p.view, html, @"https://a.invalid:8443/"), @"the page did not load");
  NSUInteger start = calls.count;
  hello(p.view, @"first");
  FAILIF(!waitCalls(start, 1), @"the stub was not called");
  answer(askAt(start), tokens(@"SENTINEL-A").UTF8String, NULL);
  NSDictionary *result = outcome(p.view, @"first");
  FAILIF(!hasToken(result, @"SENTINEL-A"), @"the first hello got %@", describe(result));

  hello(p.view, @"held");
  FAILIF(!waitCalls(start, 2), @"the held hello did not reach the stub");
  NSUInteger commits = [harness commitsOf:p.view];
  FAILIF(!load(p.view, html, @"https://a.invalid:8443/"), @"the reload did not finish");
  FAILIF([harness commitsOf:p.view] != commits + 1, @"the reload committed %lu times",
         (unsigned long)([harness commitsOf:p.view] - commits));
  NSString *thrown = answer(askAt(start + 1), tokens(@"SENTINEL-B").UTF8String, NULL);
  FAILIF(thrown, @"%@", thrown);
  spinFor(0.3);
  NSDictionary *found = scan(p.view, @"SENTINEL-B");
  FAILIF(found[@"error"], @"the reloaded page could not be read: %@", found[@"error"]);
  FAILIF([found[@"found"] count], @"the reloaded page holds SENTINEL-B in %@", describe(found[@"found"]));
  FAILIF(![found[@"tracked"] isEqual:@"undefined"], @"the reloaded page kept window.__o");

  hello(p.view, @"again");
  FAILIF(!waitCalls(start, 3), @"the hello after the reload did not reach the stub");
  answer(askAt(start + 2), tokens(@"SENTINEL-C").UTF8String, NULL);
  result = outcome(p.view, @"again");
  FAILIF(!hasToken(result, @"SENTINEL-C"), @"the hello after the reload got %@", describe(result));
  return nil;
}

static NSString *sweepRetired(void) {
  WKWebViewConfiguration *config = freshConfig();
  WKUserContentController *controller = config.userContentController;
  __weak WKWebView *weakView = nil;
  NSUInteger start = calls.count;
  @autoreleasepool {
    Pane *p = paneWith(config, @"sweep");
    FAILIF(p.view.configuration.userContentController != controller,
           @"the view does not use the configuration's content controller");
    FAILIF(!load(p.view, page(nil), @"https://a.invalid:8443/"), @"the page did not load");
    hello(p.view, @"h");
    FAILIF(!waitCalls(start, 1), @"the stub was not called");
    answer(askAt(start), tokens(@"SENTINEL-S").UTF8String, NULL);
    FAILIF(!hasToken(outcome(p.view, @"h"), @"SENTINEL-S"), @"the attached view's hello did not resolve");
    weakView = p.view;
    p.window.contentView = [[NSView alloc] initWithFrame:NSZeroRect];
    p.view = nil;
    p.window = nil;
  }
  FAILIF(!spinUntil(^{ return (BOOL)(weakView == nil); }, 5), @"the view did not deallocate");
  canopy_frame_sweep();

  Pane *fresh = paneWith(config, nil);
  FAILIF(fresh.view.configuration.userContentController != controller,
         @"the new view does not use the same content controller");
  @try {
    [controller addScriptMessageHandlerWithReply:harness
                                    contentWorld:WKContentWorld.pageWorld
                                            name:@"canopyHello"];
  } @catch (NSException *exception) {
    return [NSString stringWithFormat:@"adding canopyHello to the swept controller threw %@: %@",
                                      exception.name, exception.reason];
  }
  [controller removeScriptMessageHandlerForName:@"canopyHello" contentWorld:WKContentWorld.pageWorld];

  // The control: a controller with a live attached view keeps frame.m's handler.
  WKWebViewConfiguration *liveConfig = freshConfig();
  Pane *live = paneWith(liveConfig, @"sweep-live");
  canopy_frame_sweep();
  BOOL threw = NO;
  @try {
    [liveConfig.userContentController addScriptMessageHandlerWithReply:harness
                                                          contentWorld:WKContentWorld.pageWorld
                                                                  name:@"canopyHello"];
  } @catch (NSException *exception) {
    threw = YES;
    note(@"the control threw %@", exception.name);
  }
  FAILIF(!threw, @"adding canopyHello to a controller with a live attached view did not throw");
  FAILIF(live.view.window == nil, @"the live view left its window");
  return nil;
}

int main(void) {
  @autoreleasepool {
    setvbuf(stdout, NULL, _IOLBF, 0);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC),
                   dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
                     printf("FAIL the fixture ran past its 60 second limit\n");
                     fflush(stdout);
                     _exit(1);
                   });
    NSApplication *application = NSApplication.sharedApplication;
    [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
    [application finishLaunching];
    calls = [NSMutableArray array];
    harness = [Harness new];
    canopy_frame_start(asked);

    NSArray *cases = @[
      @[ @"top-frame hello", ^{ return topFrameHello(); } ],
      @[ @"same-origin child frame", ^{ return sameOriginChild(); } ],
      @[ @"sandboxed child frame", ^{ return sandboxedChild(); } ],
      @[ @"wrong hello bodies", ^{ return wrongHelloBodies(); } ],
      @[ @"top-frame command", ^{ return topFrameCommands(); } ],
      @[ @"bad command bodies", ^{ return badCommandBodies(); } ],
      @[ @"http page", ^{ return httpPage(); } ],
      @[ @"origin forms", ^{ return originForms(); } ],
      @[ @"opaque origin", ^{ return opaqueOrigin(); } ],
      @[ @"unregistered view on a shared controller", ^{ return sharedController(); } ],
      @[ @"answered exactly once", ^{ return answeredOnce(); } ],
      @[ @"navigation during an outstanding answer", ^{ return navigationDuringAnswer(); } ],
      @[ @"same-document navigation keeps the answer", ^{ return sameDocumentNavigation(); } ],
      @[ @"closed window during an outstanding answer", ^{ return closedWindow(); } ],
      @[ @"view out of its window", ^{ return viewOutOfWindow(); } ],
      @[ @"reload", ^{ return reloadPage(); } ],
      @[ @"sweep", ^{ return sweepRetired(); } ],
    ];
    NSUInteger failed = 0;
    for (NSArray *entry in cases) {
      current = entry[0];
      NSString *(^run)(void) = entry[1];
      NSString *failure = nil;
      @autoreleasepool {
        @try {
          failure = run();
        } @catch (NSException *exception) {
          failure = [NSString stringWithFormat:@"exception %@: %@", exception.name, exception.reason];
        }
        spinFor(0.05);
      }
      if (failure) {
        failed++;
        printf("FAIL %s: %s\n", current.UTF8String, failure.UTF8String);
      } else {
        printf("PASS %s\n", current.UTF8String);
      }
    }
    if (failed) {
      printf("FAIL %lu of %lu cases\n", (unsigned long)failed, (unsigned long)cases.count);
      return 1;
    }
    printf("PASS all %lu cases\n", (unsigned long)cases.count);
    return 0;
  }
}
