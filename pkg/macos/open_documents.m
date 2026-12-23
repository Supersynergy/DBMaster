#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

extern void octa_menu_action(int tag);
extern void octa_open_document(const char *path);

@interface OctaDocuments : NSObject
@end

static OctaDocuments *documents;
static NSString *appVersion;

void octa_set_identity(const char *version) {
    // The legacy package suffix stays in the updater protocol, not the About label.
    appVersion = [[NSString stringWithUTF8String:version] componentsSeparatedByString:@"-"].firstObject;
}

@implementation OctaDocuments
- (void)performMenuAction:(NSMenuItem *)item { octa_menu_action((int)item.tag); }
- (void)showDBMasterAbout:(id)sender {
    NSBundle *bundle = NSBundle.mainBundle;
    // Load by URL instead of AppKit's named-image cache: an update may have
    // replaced the icon while the old application was still running.
    NSString *name = [bundle objectForInfoDictionaryKey:@"CFBundleIconFile"] ?: @"DBMaster";
    NSURL *url = [bundle URLForResource:name withExtension:@"icns"];
    NSImage *icon = url ? [[NSImage alloc] initWithContentsOfURL:url] : nil;
    NSMutableDictionary *options = [@{
        NSAboutPanelOptionApplicationName: @"DBMaster",
        NSAboutPanelOptionApplicationVersion: appVersion ?: @"",
        NSAboutPanelOptionVersion: [bundle objectForInfoDictionaryKey:@"CFBundleVersion"] ?: @""
    } mutableCopy];
    if (icon) options[NSAboutPanelOptionApplicationIcon] = icon;
    options[NSAboutPanelOptionCredits] = [[NSAttributedString alloc]
        initWithString:@"Based on Octa by Thorsten Foltz and contributors."];
    [NSApp orderFrontStandardAboutPanelWithOptions:options];
}

- (void)openDocuments:(NSAppleEventDescriptor *)event reply:(NSAppleEventDescriptor *)reply {
    NSAppleEventDescriptor *documents = [event paramDescriptorForKeyword:keyDirectObject];
    for (NSInteger i = 1; i <= documents.numberOfItems; ++i) {
        NSURL *url = [documents descriptorAtIndex:i].fileURLValue;
        if (url.isFileURL && url.fileSystemRepresentation)
            octa_open_document(url.fileSystemRepresentation);
    }
}
@end

void octa_listen_for_documents(void) {

    documents = [[OctaDocuments alloc] init];
    // Winit owns the NSApplication delegate. Install only the open-documents
    // event after AppKit initialises its handlers and before it drains events.
    [NSNotificationCenter.defaultCenter
        addObserverForName:NSApplicationWillFinishLaunchingNotification
        object:nil queue:nil usingBlock:^(NSNotification *note) {
            [NSAppleEventManager.sharedAppleEventManager
                setEventHandler:documents andSelector:@selector(openDocuments:reply:)
                forEventClass:kCoreEventClass andEventID:kAEOpenDocuments];
        }];
}


// Called on the GUI thread once the winit application menu exists.
bool octa_add_workbook_menu(const char *const titles[]) {
    NSMenuItem *app = NSApp.mainMenu.itemArray.firstObject;
    NSMenu *menu = app.submenu;
    if (!menu || menu.numberOfItems < 1) return false;
    app.title = @"DBMaster";
    menu.title = @"DBMaster";
    NSMenuItem *about = nil;
    for (NSMenuItem *item in menu.itemArray) {
        if (item.action == @selector(orderFrontStandardAboutPanel:) ||
            item.action == @selector(showDBMasterAbout:)) {
            about = item;
            item.title = [NSString stringWithUTF8String:titles[3]];
            item.action = @selector(showDBMasterAbout:);
            item.target = documents;
        } else if (item.action == @selector(hide:) || item.action == @selector(terminate:)) {
            NSString *title = [item.title stringByReplacingOccurrencesOfString:@"DBviewy"
                withString:@"DBMaster" options:NSCaseInsensitiveSearch
                range:NSMakeRange(0, item.title.length)];
            item.title = [title stringByReplacingOccurrencesOfString:@"octa"
                withString:@"DBMaster" options:NSCaseInsensitiveSearch
                range:NSMakeRange(0, title.length)];
        }
    }

    static __weak NSMenu *installedMenu;
    static NSArray<NSMenuItem *> *installedItems;
    if (installedMenu == menu && installedItems.count) {
        for (NSMenuItem *item in installedItems)
            item.title = [NSString stringWithUTF8String:titles[item.tag]];
        return true;
    }

    NSMutableArray<NSMenuItem *> *items = [NSMutableArray array];
    NSArray *symbols = @[@"folder", @"rectangle.split.3x1", @"gearshape"];
    NSArray *keys = @[@"o", @"", @","];
    NSInteger index = about ? [menu indexOfItem:about] + 1 : 0;
    // The About item stays first. Reuse the separator AppKit already puts
    // below it, so the native panel does not start with two dividers.
    if (index < menu.numberOfItems && [menu itemAtIndex:index].isSeparatorItem)
        ++index;
    else
        [menu insertItem:[NSMenuItem separatorItem] atIndex:index++];
    for (NSNumber *tag in @[@2, @0, @1]) {
        NSInteger i = tag.integerValue;
        NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:[NSString stringWithUTF8String:titles[i]]
            action:@selector(performMenuAction:) keyEquivalent:keys[i]];
        item.tag = i;
        item.target = documents;
        item.keyEquivalentModifierMask = NSEventModifierFlagCommand;
        item.image = [NSImage imageWithSystemSymbolName:symbols[i] accessibilityDescription:nil];
        [items addObject:item];
        [menu insertItem:item atIndex:index++];
    }
    if (index == menu.numberOfItems || ![menu itemAtIndex:index].isSeparatorItem)
        [menu insertItem:[NSMenuItem separatorItem] atIndex:index];
    installedMenu = menu;
    installedItems = items;
    return true;
}

bool octa_open_contact_url(const char *uri) {
    NSString *text = [NSString stringWithUTF8String:uri];
    NSURL *url = text ? [NSURL URLWithString:text] : nil;
    if (!([url.scheme isEqualToString:@"mailto"] || [url.scheme isEqualToString:@"tel"])) return false;
    return [NSWorkspace.sharedWorkspace openURL:url];
}
