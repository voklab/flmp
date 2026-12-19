# Changelog

The FLMP app shows this list under "What's new". Each release is a `## <version>` heading
followed by `- ` bullets, newest first.

## 0.3.9
- Added: a "Restart now" button after the FL Studio bridge is installed while FL Studio is open. FL Studio still asks about unsaved changes before it closes.
- Added: a trash icon next to each "×" that deletes a project from disk. It asks first, then moves the file to the Trash or Recycle Bin together with the update copies and backups FLMP saved next to it. Samples stay.
- Changed: "What's new" is a popup, with "Don't show this after updates".
- Changed: the "×" of a "Recent" project sits inside its pill.
- Fixed: the "Recent" row no longer runs past its card in a narrow window.
- Fixed: hover hints wrap in a narrow window instead of being cut off.
- Fixed: the version line at the bottom is no longer cut short.
- Fixed: banners, the session name and row labels line up with the buttons next to them.

## 0.3.8
- Added: remove a project from the "Recent" list and rename a session you host, right in the lobby. Removing never touches the file on disk.
- Added: a received update waits while FL Studio records a take and loads when the take ends.
- Added: a "Beta" label next to the version, and a list of known limits in the README and on the website.
- Fixed: a ready update no longer stays unloaded while Piano Roll notes are waiting.
- Fixed: an update is no longer lost when an older one finishes transferring after it.
- Fixed: Piano Roll notes that arrive while your new plugin or sample is not shared yet no longer hold up the share.
- Fixed: a save held for later is dropped when you leave the session or turn Auto-Sync off.

## 0.3.7
- Added: FL Studio's hint bar says where a collaborator moved to, for example "Alex: Piano Roll • Verse • Serum 2".
- Added: this "What's new" list. It opens once after an update and from the button at the bottom of the app.
- Added: a notice when a received project was saved with a newer FL Studio than yours.
- Fixed: the first notes written into an empty pattern now reach the other side.
- Fixed: note sync no longer opens the Randomized Arpeggiator in a freshly started FL Studio.
- Fixed: a save requested while FL Studio has a menu open or is recording runs once FL Studio is free instead of being dropped.
- Fixed: an auto-save that came due while notes or a project update were pending is no longer lost.
- Fixed: note sync cannot send its menu keys into a plugin window, and stops when another project loads.

## 0.3.6
- Changed: new plugins, Mixer effects and samples sync hands-free on Windows and macOS.
- Fixed: live edits no longer drift after a project update.
- Fixed: auto-sync keeps running when a plugin is not installed on your computer.
- Added: the session list shows which FL Studio window each collaborator is working in.

## 0.3.5
- Fixed: two people saving at the same time no longer swap projects.
- Fixed: momentum scrolling on macOS.
- Added: session debug logs.

## 0.3.4
- Added: auto-sync saves and shares new plugins, effects and samples shortly after you add them.
- Added: joiners start from the host's project.
- Changed: simpler session screen.

## 0.3.3
- Added: a clean empty starter project.
- Fixed: recovery when a session falls out of step.
- Changed: calmer scrollbar, and a proper Dock icon on macOS.

## 0.3.2
- Changed: release files carry the version in their name.
- Fixed: the macOS app icon refreshes after an update.

## 0.3.1
- Added: one-click updates inside the app.

## 0.3.0
- Added: live edits pause when both projects no longer have the same channels and effects.
- Added: samples used by a project are sent along with it.
- Added: project updates reload safely in FL Studio.

## 0.2.0
- Added: live Mixer EQ, arm and effect sync.
- Added: named presence and project history.
- Changed: solo stays on your own speakers unless you share it.

## 0.1.0
- First release.
