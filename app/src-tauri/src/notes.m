// Mac notifications for the shell, through UNUserNotificationCenter.
// notes.rs calls these functions only inside a .app bundle, because the centre
// throws outside one. No Objective-C exception leaves this file.

#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>

typedef void (*canopy_clicked)(const char *key);

static canopy_clicked clicked_with = NULL;

// 0 not determined, 1 denied, 2 granted.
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

// What the app asks the system for. macOS draws the dock badge only for an app that
// asked to badge its icon, so the count on the dock needs the third option.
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

// Reads the permission. Waits at most 2 seconds, then answers denied. Never raises
// the prompt.
int canopy_notes_state(void) {
  @try {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block int state = 1;
    [[UNUserNotificationCenter currentNotificationCenter]
        getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
          state = state_of(settings.authorizationStatus);
          add_badge(settings);
          dispatch_semaphore_signal(done);
        }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) != 0) {
      return 1;
    }
    return state;
  } @catch (NSException *e) {
    return 1;
  }
}

// Asks the person to allow alerts, sound and the dock badge, waits at most 5 minutes
// for the answer, then reads the permission. The only function that raises the prompt.
int canopy_notes_ask(void) {
  @try {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [[UNUserNotificationCenter currentNotificationCenter]
        requestAuthorizationWithOptions:wanted
                      completionHandler:^(__unused BOOL granted, __unused NSError *error) {
                        dispatch_semaphore_signal(done);
                      }];
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 300 * NSEC_PER_SEC));
  } @catch (NSException *e) {
    return 1;
  }
  return canopy_notes_state();
}

// Shows one notification with the default sound. The key is the request's
// identifier, so a newer notice with the same key replaces the older one.
void canopy_notes_show(const char *title, const char *body, const char *key) {
  @try {
    UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
    content.title = text_of(title);
    content.body = text_of(body);
    content.sound = [UNNotificationSound defaultSound];
    NSString *k = text_of(key);
    content.userInfo = @{@"key" : k};
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:k
                                                                          content:content
                                                                          trigger:nil];
    [[UNUserNotificationCenter currentNotificationCenter] addNotificationRequest:request
                                                           withCompletionHandler:nil];
  } @catch (NSException *e) {
  }
}

@interface CanopyNotes : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation CanopyNotes

// A notice shows as a banner with sound even while the app is in front.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
  completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound);
}

// A click on the notice hands its key to the shell.
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
  @try {
    if (clicked_with &&
        [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier]) {
      id key = response.notification.request.content.userInfo[@"key"];
      if ([key isKindOfClass:[NSString class]]) {
        clicked_with([(NSString *)key UTF8String]);
      }
    }
  } @catch (NSException *e) {
  }
  completionHandler();
}

@end

// The centre holds its delegate weakly, so this keeps it.
static CanopyNotes *delegate = nil;

// Sets the centre's delegate once. `clicked` gets the key of a clicked notice.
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
