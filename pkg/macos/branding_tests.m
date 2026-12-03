#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <objc/runtime.h>
#import <assert.h>

static int lastTag = -1;
void octa_menu_action(int tag) { lastTag = tag; }
void octa_open_document(const char *path) { (void)path; }
extern void octa_set_identity(const char *version);
extern void octa_listen_for_documents(void);
extern bool octa_add_workbook_menu(const char *const titles[]);

static NSDictionary *aboutOptions;
static void captureAbout(id target, SEL command, NSDictionary *options) {
    assert(target == NSApp);
    assert(command == @selector(orderFrontStandardAboutPanelWithOptions:));
    aboutOptions = [options copy];
}

static NSMenu *makeMenu(NSString *oldName, BOOL addSeparator) {
    NSMenu *root = [[NSMenu alloc] initWithTitle:@"Main"];
    NSMenuItem *app = [[NSMenuItem alloc] initWithTitle:oldName action:nil keyEquivalent:@""];
    NSMenu *menu = [[NSMenu alloc] initWithTitle:oldName];
    [menu addItemWithTitle:[@"About " stringByAppendingString:oldName]
                   action:@selector(orderFrontStandardAboutPanel:) keyEquivalent:@""];
    if (addSeparator) [menu addItem:NSMenuItem.separatorItem];
    [menu addItemWithTitle:[@"Hide " stringByAppendingString:oldName]
                   action:@selector(hide:) keyEquivalent:@"h"];
    [menu addItemWithTitle:@"Hide Others" action:@selector(hideOtherApplications:) keyEquivalent:@"h"];
    [menu addItemWithTitle:[@"Quit " stringByAppendingString:oldName]
                   action:@selector(terminate:) keyEquivalent:@"q"];
    app.submenu = menu;
    [root addItem:app];
    NSApp.mainMenu = root;
    return menu;
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        octa_set_identity("0.22.1-dbviewy.1");
        octa_listen_for_documents();
        const char *en[] = {"Open...", "Column navigator", "Settings...", "About DBMaster"};
        const char *de[] = {"Öffnen...", "Spaltennavigation", "Einstellungen...", "Über DBMaster"};
        for (NSString *oldName in @[@"octa", @"DBviewy"]) {
            NSMenu *menu = makeMenu(oldName, [oldName isEqualToString:@"DBviewy"]);
            assert(octa_add_workbook_menu(en));
            assert(octa_add_workbook_menu(de));
            assert(menu.numberOfItems == 9);
            assert([NSApp.mainMenu.itemArray.firstObject.title isEqualToString:@"DBMaster"]);
            assert([menu.title isEqualToString:@"DBMaster"]);
            assert([menu itemAtIndex:1].isSeparatorItem && [menu itemAtIndex:5].isSeparatorItem);

            NSMenuItem *about = [menu itemAtIndex:0];
            assert([about.title isEqualToString:@"Über DBMaster"]);
            assert(about.target && about.action == NSSelectorFromString(@"showDBMasterAbout:"));
            Method aboutMethod = class_getInstanceMethod(NSApp.class, @selector(orderFrontStandardAboutPanelWithOptions:));
            IMP previous = method_setImplementation(aboutMethod, (IMP)captureAbout);
            assert([NSApp sendAction:about.action to:about.target from:about]);
            method_setImplementation(aboutMethod, previous);
            assert([aboutOptions[NSAboutPanelOptionApplicationName] isEqualToString:@"DBMaster"]);
            assert([aboutOptions[NSAboutPanelOptionApplicationVersion] isEqualToString:@"0.22.1"]);
            assert([aboutOptions[NSAboutPanelOptionCredits] isKindOfClass:NSAttributedString.class]);

            NSMenuItem *settings = [menu itemAtIndex:2];
            assert([settings.title isEqualToString:@"Einstellungen..."]);
            assert([settings.keyEquivalent isEqualToString:@","]);
            assert(settings.keyEquivalentModifierMask == NSEventModifierFlagCommand);
            assert([NSApp sendAction:settings.action to:settings.target from:settings] && lastTag == 2);

            NSMenuItem *open = [menu itemAtIndex:3];
            assert([open.title isEqualToString:@"Öffnen..."]);
            assert([open.keyEquivalent isEqualToString:@"o"]);
            assert(open.keyEquivalentModifierMask == NSEventModifierFlagCommand);
            assert([NSApp sendAction:open.action to:open.target from:open] && lastTag == 0);

            NSMenuItem *columns = [menu itemAtIndex:4];
            assert([columns.title isEqualToString:@"Spaltennavigation"]);
            assert([NSApp sendAction:columns.action to:columns.target from:columns] && lastTag == 1);
            assert([[menu itemAtIndex:6].title isEqualToString:@"Hide DBMaster"]);
            assert([[menu itemAtIndex:7].title isEqualToString:@"Hide Others"]);
            assert([[menu itemAtIndex:8].title isEqualToString:@"Quit DBMaster"]);
            assert([[menu itemAtIndex:8].keyEquivalent isEqualToString:@"q"]);
        }
        puts("PASS: DBMaster application menu, About, standards, action dispatch, language refresh and menu rebuild");
    }
    return 0;
}
