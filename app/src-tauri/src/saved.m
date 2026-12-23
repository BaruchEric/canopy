// Tells the dock that a file landed in Downloads, so its stack bounces as it does for a browser.

#import <Foundation/Foundation.h>

void canopy_saved(const char *path) {
  @autoreleasepool {
    NSString *file = [NSString stringWithUTF8String:path];
    if (file == nil) return;
    [[NSDistributedNotificationCenter defaultCenter] postNotificationName:@"com.apple.DownloadFileFinished" object:file];
  }
}
