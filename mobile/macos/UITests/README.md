# Phone UI checks

A small XCUITest project that drives the installed iPhone app the way a person does: it scrolls the
Events and Photos grids, opens Places, People and a person, plays a video and scrubs it, swipes through
photos, and opens the filter, more and Devices menus. It writes a screenshot for each screen and a log of
every main-thread stall over 250 ms (the app writes that log when ALBUMEN_STALL_LOG is set).

It fails when:

- the grid shows less than 75% of the usable screen height at launch (393 x 852),
- a swipe or tap takes more than its limit, the app exits, or the main thread stalls for 2 s or more,
- the Devices & Roles sheet is clipped, shows its title twice, or a toggle or Done runs past the screen.

Run it against a simulator that has the app installed and paired with a synthetic library:

    xcodebuild test -project mobile/macos/UITests/AlbumenUITests.xcodeproj -scheme AlbumenUITests \
      -destination 'platform=iOS Simulator,id=<simulator id>' CODE_SIGNING_ALLOWED=NO

Screenshots go to ~/albumen/runs/ux-shots. Use a synthetic library only. Never point this at real photos in a
shared folder.


Run against a connected physical iPhone (uses automatic signing; requires your development team id):

    xcodebuild test -project mobile/macos/UITests/AlbumenUITests.xcodeproj -scheme AlbumenUITests \
      -destination 'platform=iOS,id=<device udid>' DEVELOPMENT_TEAM=<team id> -allowProvisioningUpdates
