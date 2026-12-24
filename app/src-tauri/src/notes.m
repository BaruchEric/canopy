// Mac and iPhone notifications for the shell, through UNUserNotificationCenter.
// notes.rs calls these functions on a Mac only inside a .app bundle, because the centre
// throws outside one. No Objective-C exception leaves this file.

#import <Foundation/Foundation.h>
#import <TargetConditionals.h>
#import <UserNotifications/UserNotifications.h>
#if TARGET_OS_IPHONE
#import <UIKit/UIKit.h>
#endif

typedef void (*canopy_clicked)(const char *key, const char *link);

static canopy_clicked clicked_with = NULL;

// 0 not determined, 1 denied, 2 granted. 3, which only `kept` holds, is no answer yet.
static int state_of(UNAuthorizationStatus status) {
  switch (status) {
    case UNAuthorizationStatusAuthorized:
    case UNAuthorizationStatusProvisional:
      return 2;
    case UNAuthorizationStatusNotDetermined:
      return 0;
    default:
      return 1;
  }
}

static NSString *text_of(const char *s) {
  NSString *text = s ? [NSString stringWithUTF8String:s] : nil;
  return text ?: @"";
}

// What the app asks the system for. macOS and iOS draw a badge only for an app that
// asked to badge its icon, so the count there needs the third option.
static const UNAuthorizationOptions wanted =
    UNAuthorizationOptionAlert | UNAuthorizationOptionSound | UNAuthorizationOptionBadge;

// Adds the badge to a permission the person granted before the app asked for one.
// Notifications are already allowed then, so the system raises no prompt. Once a launch.
static void add_badge(UNNotificationSettings *settings) {
  if (settings.authorizationStatus != UNAuthorizationStatusAuthorized ||
      settings.badgeSetting != UNNotificationSettingNotSupported) {
    return;
  }
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    @try {
      [[UNUserNotificationCenter currentNotificationCenter]
          requestAuthorizationWithOptions:wanted
                        completionHandler:^(__unused BOOL granted, __unused NSError *error) {
                        }];
    } @catch (NSException *e) {
    }
  });
}

// The last answer the system gave about the permission, and the number of the question it
// answers. The answer to an older question never replaces a newer one's.
static int kept = 3;
static int kept_of = 0;
static int questions = 0;
static NSObject *guard(void) {
  static NSObject *lock;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    lock = [[NSObject alloc] init];
  });
  return lock;
}

static int next_question(void) {
  @synchronized(guard()) {
    return ++questions;
  }
}

static void keep(int question, int state) {
  @synchronized(guard()) {
    if (question < kept_of) return;
    kept_of = question;
    kept = state;
  }
}

static int last_answer(void) {
  @synchronized(guard()) {
    return kept;
  }
}

// Until when a check has the system's answers about the permission held back.
static dispatch_time_t held_until = 0;

// Holds back every answer about the permission until this many seconds from now, as a slow
// system does. Only a debug build calls it.
void canopy_notes_hold(int seconds) {
  held_until = dispatch_time(DISPATCH_TIME_NOW, (int64_t)seconds * NSEC_PER_SEC);
}

// Hands the system's settings to `then`, on any thread, when it answers.
static void read_settings(void (^then)(UNNotificationSettings *settings)) {
  [[UNUserNotificationCenter currentNotificationCenter]
      getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        if (held_until > dispatch_time(DISPATCH_TIME_NOW, 0)) {
          dispatch_after(held_until, dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
            then(settings);
          });
        } else {
          then(settings);
        }
      }];
}

// Reads the permission. Waits at most 2 seconds, then answers the last the system said,
// or 3 when it has said nothing since the app started. An answer that comes later is kept
// for the next read. Never raises the prompt.
int canopy_notes_state(void) {
  @try {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    int question = next_question();
    read_settings(^(UNNotificationSettings *settings) {
      keep(question, state_of(settings.authorizationStatus));
      add_badge(settings);
      dispatch_semaphore_signal(done);
    });
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
    return last_answer();
  } @catch (NSException *e) {
    return 1;
  }
}

// Asks the person to allow alerts, sound and the badge, waits at most 5 minutes for the
// answer, then reads the permission. What the person pressed is kept first, so it counts
// when that read is slow. The only function that raises the prompt.
int canopy_notes_ask(void) {
  @try {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [[UNUserNotificationCenter currentNotificationCenter]
        requestAuthorizationWithOptions:wanted
                      completionHandler:^(BOOL granted, NSError *error) {
                        if (granted || !error) keep(next_question(), granted ? 2 : 1);
                        dispatch_semaphore_signal(done);
                      }];
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 300 * NSEC_PER_SEC));
  } @catch (NSException *e) {
    return 1;
  }
  return canopy_notes_state();
}

// Shows one notification with the default sound. The key is the request's
// identifier, so a newer notice with the same key replaces the older one. The notice
// carries the link for a click on it.
void canopy_notes_show(const char *title, const char *body, const char *key, const char *link) {
  @try {
    UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
    content.title = text_of(title);
    content.body = text_of(body);
    content.sound = [UNNotificationSound defaultSound];
    NSString *k = text_of(key);
    content.userInfo = @{@"key" : k, @"link" : text_of(link)};
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:k
                                                                          content:content
                                                                          trigger:nil];
    [[UNUserNotificationCenter currentNotificationCenter] addNotificationRequest:request
                                                           withCompletionHandler:nil];
  } @catch (NSException *e) {
  }
}

#if TARGET_OS_IPHONE
// Puts a count on the app's icon, or takes it off at 0. UIApplication's own number, which
// Tauri sets, takes every notice out of the system's list at 0, and a page counts from 0
// each time it loads. The centre's leaves them. It came with iOS 16.
void canopy_notes_badge(int count) {
  @try {
    if (@available(iOS 16.0, *)) {
      [[UNUserNotificationCenter currentNotificationCenter] setBadgeCount:count
                                                    withCompletionHandler:nil];
    } else {
      dispatch_async(dispatch_get_main_queue(), ^{
        [UIApplication sharedApplication].applicationIconBadgeNumber = count;
      });
    }
  } @catch (NSException *e) {
  }
}
#endif

@interface CanopyNotes : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation CanopyNotes

// A notice shows as a banner with sound even while the Mac app is in front, since its window
// can be hidden then. An iPhone's app in front shows its page, and the page asks for notices
// only while it is hidden. One that comes now was asked for while iOS had the app suspended,
// and the page already shows its item, so it is dropped.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
#if TARGET_OS_IPHONE
  completionHandler(UNNotificationPresentationOptionNone);
#else
  completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound);
#endif
}

// A click on the notice hands its key and its link to the shell. A notice from an app
// before links has none, and its click then only brings the app up.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
  @try {
    if (clicked_with &&
        [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
      id key = response.notification.request.content.userInfo[@"key"];
      id link = response.notification.request.content.userInfo[@"link"];
      if ([key isKindOfClass:[NSString class]]) {
        BOOL linked = [link isKindOfClass:[NSString class]];
        clicked_with([(NSString *)key UTF8String], linked ? [(NSString *)link UTF8String] : "");
      }
    }
  } @catch (NSException *e) {
  }
  completionHandler();
}

@end

// The centre holds its delegate weakly, so this keeps it.
static CanopyNotes *delegate = nil;

// Hands the identifier and title of each notice the system still shows to `each`, and
// returns after the last one. Waits at most 2 seconds. Only a debug build calls it.
void canopy_notes_delivered(void (*each)(const char *key, const char *title)) {
  @try {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block NSArray<UNNotification *> *shown = nil;
    [[UNUserNotificationCenter currentNotificationCenter]
        getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *notes) {
          shown = notes;
          dispatch_semaphore_signal(done);
        }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) != 0) {
      return;
    }
    for (UNNotification *note in shown) {
      each([note.request.identifier UTF8String], [note.request.content.title UTF8String]);
    }
  } @catch (NSException *e) {
  }
}

// Sets the centre's delegate once. `clicked` gets the key and link of a clicked notice.
void canopy_notes_start(canopy_clicked clicked) {
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    @try {
      clicked_with = clicked;
      delegate = [[CanopyNotes alloc] init];
      [UNUserNotificationCenter currentNotificationCenter].delegate = delegate;
    } @catch (NSException *e) {
    }
  });
}
