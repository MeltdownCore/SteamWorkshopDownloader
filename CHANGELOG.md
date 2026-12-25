# Changelog

## 1.3.0 - 2026-12-25

### What's new

- **Collections and queues.** Paste a collection link, or several item links or IDs (one per line), and the app downloads each item into its own folder, one after another. Nested collections are followed up to four levels deep, and a run takes up to 200 items.
- **Item preview.** When you paste a link, the app looks it up on Steam and shows the item title, game name, size and last update date before you start. A collection shows its item count and the first few titles.
- **Install into Steam (optional).** Turn on **Also install into Steam** and the app copies each saved item into your Steam library's Workshop folder, so games that load mods from Steam find it at once. The saved copy stays in your folder. Off by default.
- **Recent downloads with Update.** The app remembers the items you downloaded. Select **Update** to check Steam for a newer version; if one exists, it replaces the files in the same folder.
- **Small extras.** The app checks for updates when it starts (you can turn this off in the App updates card). The activity log has a **Copy log** link. The update dialog has a **What's new** link.

### Notes

- The input box now holds several lines. Enter adds a new line; use the **Download item** button to start.
- Windows release files can now be built by GitHub Actions, and a `v*` version tag builds both release files and publishes the GitHub release with their SHA-256 checksums.
