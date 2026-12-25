# Workshop Downloader

A small desktop app for Windows and Linux that downloads Steam Workshop items and collections by link or ID and saves them to a folder you choose. It uses Valve's SteamCMD behind the scenes.

![Workshop Downloader main window](assets/screenshots/main-window.png)

## Features

- **Download by link, ID, or collection.** Paste a full Workshop link such as `https://steamcommunity.com/sharedfiles/filedetails/?id=454118349`, a numeric item ID, or a collection link. Paste several links (one per line) to download them in one run.
- **Preview before download.** After you paste a link, the app looks it up on Steam and shows the title, game, size and last update date. A collection shows how many items it holds and the first few titles.
- **Your folder, your layout.** Pick any save folder with Browse. Each item gets its own new subfolder, so files from different items never mix. A queue downloads the items one after another and shows which one is running.
- **Optional Steam install.** Turn on **Also install into Steam** to copy each saved item into your Steam library's Workshop folder (`steamapps/workshop/content/<game>/<item>`). Games that load Workshop items from Steam find the item at once. The saved copy stays in your folder. This option is off by default.
- **Optional Steam account.** Some games block anonymous Workshop downloads. Turn on **Use a Steam account**, enter your Steam username, and SteamCMD opens in its own window for your password and Steam Guard code. This app never sees or saves them.
- **Recent downloads.** The app remembers the items you downloaded. Select **Update** to ask Steam for a newer version; when one exists, the app downloads it and replaces the files in the same folder.
- **Progress and details.** See the current step, the item in the queue, a progress bar, the item name and game, and an activity log if something goes wrong. **Copy log** copies the log text.
- **Built-in updates.** The header shows the current version. The app checks GitHub for a newer release when it starts (you can turn this off in the App updates card), or use **Check for updates**. When a newer version exists, a dialog asks whether you want the Windows or Linux version, with a **What's new** link to the release. The version for this computer is downloaded, checked against the SHA-256 checksum GitHub lists, and installed in place; select **Restart app** to start it. The version for the other system is saved to your Downloads folder.

### Update dialog

![Update dialog asking for the Windows or Linux version](assets/screenshots/update-dialog.png)

## Download

Pick the file for your system from the [newest release](https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/latest):

| System | File |
| --- | --- |
| Windows (64-bit) | [`SteamWorkshopDownloader.exe`](https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/latest/download/SteamWorkshopDownloader.exe) |
| Linux (x86_64) | [`SteamWorkshopDownloader-linux-x86_64.tar.gz`](https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/latest/download/SteamWorkshopDownloader-linux-x86_64.tar.gz) |

SHA-256 checksums for each release are in the release notes.

### Windows

Run `SteamWorkshopDownloader.exe`. There is no installer and no admin prompt. The app keeps its data in `%LOCALAPPDATA%\SteamWorkshopDownloader`.

### Linux

Tested on EndeavourOS / Arch Linux (x86_64).

```sh
tar -xzf SteamWorkshopDownloader-linux-x86_64.tar.gz
cd SteamWorkshopDownloader-linux-x86_64
./install.sh
```

`install.sh` installs the app to `~/.local/bin/SteamWorkshopDownloader`, adds a menu entry and icon for the current user, and needs no root access. You can also run `./SteamWorkshopDownloader` directly from the extracted folder.

What you may need on Arch / EndeavourOS:

| Use | Package |
| --- | --- |
| SteamCMD (32-bit program) | Enable the `multilib` repository, then `sudo pacman -S lib32-gcc-libs lib32-glibc` |
| **Open folder** button | `sudo pacman -S xdg-utils` |
| **Browse…** button | `sudo pacman -S xdg-desktop-portal xdg-desktop-portal-gtk` (or `zenity` as a fallback) |
| Steam account mode | A terminal window program such as `konsole`, `xfce4-terminal`, `gnome-terminal`, or `xterm` |
| Minimal Arch without a full desktop | `libx11 libxcursor libxi libxrandr libxkbcommon libxkbcommon-x11 libgl mesa wayland` |

Most desktop environments already include the last two rows. The full text is in `README-linux.txt` inside the archive.

On Linux the app keeps its data in `~/.local/share/SteamWorkshopDownloader` (or `$XDG_DATA_HOME/SteamWorkshopDownloader`).

**Also install into Steam** looks for Steam in `~/.local/share/Steam`, `~/.steam/steam`, `~/.steam/root`, the Flatpak Steam folder, and the Snap Steam folder, plus every library listed in `steamapps/libraryfolders.vdf`.

## How downloads work

1. Paste one or more Workshop links or IDs into the first box, or a collection link. After a short pause the preview appears with the item details, or with the collection's item count and titles.
2. Choose where to save items. Each item gets its own subfolder in that location.
3. Optional: turn on **Also install into Steam** to also copy each item into your Steam Workshop folder.
4. Select **Download item** (or **Download N items**). Items download one after another with SteamCMD. **Cancel** stops the current item and the rest of the queue.
5. When an item is saved, **Open folder** and **Copy path** help you find it. If a run holds several items, the result card lists each item with its own **Open folder** button, plus any failures and Steam install results.

Collections are expanded into their items, up to 200 items per run. Nested collections are followed up to four levels deep; deeper ones are skipped. Hidden, banned, or removed entries are skipped too. All skipped entries are counted in the preview. A link to a collection whose items all fail to load gives an error.

When **Also install into Steam** is on, the app picks the Steam library that already holds the item, else the library where the game is installed, else a library with Workshop content, else the first library. It copies the item's files into `steamapps/workshop/content/<game>/<item>` and replaces any old files for that item. If Steam is not found, the saved copy is kept and the result card says that the copy into Steam did not happen.

**Use a Steam account** works with queues too: SteamCMD opens its own window for sign-in before the download starts. In account mode, SteamCMD keeps the login for the rest of the session, so a queue normally asks for the password and Steam Guard code only at the first item.

## Recent downloads

Each saved item is listed in the **Recent downloads** card with the date, file count, and size. Select **Update** to check Steam for a newer version of that item:

- If Steam lists a newer version, the app downloads the item again and replaces the files in the same folder. Old files are removed; the folder keeps its name and place. If the folder was deleted, it is created again.
- If the saved version is already the newest one, the app says so and does not download anything.
- When either update date is unknown, the app downloads the item again.

The list is saved in `history.json` in the app data folder and keeps the last 50 items.

## How updates work

1. Open the app. The pill in the header (for example `v1.3.0`) shows your version, and the **App updates** card sits near the bottom of the window. If **Check for updates when the app starts** is on (the default), the app reads the newest GitHub release at start.
2. Select **Check for updates** (or **Check again**). The app reads the newest published release from the GitHub API. If you already have the newest version, it says so. If GitHub is busy or rate-limits the check, it shows a short message and you can try again. Turn **Check for updates when the app starts** off to skip the start-up check.
3. If a newer version exists, select **Update…**. A dialog asks: **Which version would you like to download?** and has a **What's new** link to the release page.
   - **Windows** — `SteamWorkshopDownloader.exe`
   - **Linux** — `SteamWorkshopDownloader-linux-x86_64.tar.gz`

   The card for the computer you are using is marked **This computer**.
4. Choose a file:
   - **Version for this computer:** the file is downloaded, checked against the SHA-256 checksum from GitHub, and put in place of the current app file. Select **Restart app** to start the new version.
     - On Windows the running app file is renamed to `SteamWorkshopDownloader.exe.old`, the new file takes its place, and the old file is removed at the next start.
     - On Linux the app is read from the `.tar.gz` archive, checked to be a 64-bit x86-64 Linux program, given run permissions, and swapped in.
   - **Version for the other system:** the file is saved to your Downloads folder with its version in the file name, for example `SteamWorkshopDownloader-1.3.0.exe` or `SteamWorkshopDownloader-1.3.0-linux-x86_64.tar.gz`. If a file with that name already exists, a number is added (` … (1).exe`) so nothing is overwritten. Use **Open folder** to find it. To also get the file for this computer without a restart, select **Also get the Windows version** (or **Also get the Linux version**) to open the choice dialog again.
5. The update buttons and Workshop downloads never run at the same time. While a Workshop download runs, the update buttons (including **Restart app** and **Open folder**) are disabled. While an update is checked or downloaded, the download button is disabled.

Updating in place needs write access to the folder that holds the app. If the app is in a read-only location, the app shows an error instead of a partial install; install the archive by hand in that case.

Files downloaded by the updater are first stored in `SteamWorkshopDownloader/updates` inside the app data folder and removed after they are installed or copied.

## Build from source

Requirements: a recent Rust toolchain, Git, a C toolchain, and OpenSSL development files. On Linux (Arch / EndeavourOS) install the packages listed in `README-linux.txt` plus `rust cargo pkgconf openssl base-devel`.

```sh
cargo build --release
```

The program is written to `target/release/steam-workshop-downloader` (`steam-workshop-downloader.exe` on Windows).

The release files on GitHub are built like this:

- **Windows:** `cargo build --release --target x86_64-pc-windows-gnu` with a MinGW gcc linker; the program is renamed to `SteamWorkshopDownloader.exe` and its icon and version information are set with `rcedit`. The Windows workflow (`.github/workflows/windows.yml`) runs the same steps on every push and pull request.
- **Linux:** built by the GitHub Actions workflow on Arch Linux and packed as `SteamWorkshopDownloader-linux-x86_64.tar.gz` with the binary, icon, desktop entry, `install.sh`, and `README-linux.txt`.
- **Release:** push a version tag such as `v1.3.0`. The Release workflow (`.github/workflows/release.yml`) checks that the tag matches `Cargo.toml`, runs the unit tests on both systems, builds both files, and publishes the GitHub release with notes from `CHANGELOG.md` and the SHA-256 checksums. A manual run builds the files without publishing; set **publish** to also create or update the release for an existing tag.

### Checks

```sh
cargo test --lib
```

This runs the unit tests, including the update tests (version comparison, release data parsing, trusted GitHub link checks, SHA-256 checksum checks, unique download names, Windows and Linux install steps), collection and link-list parsing, download history, Steam folder detection, and the in-place folder replace used by **Update**.

The GitHub Actions workflows run these tests and more:

- **Arch Linux** (`.github/workflows/linux.yml`): unit tests, a real SteamCMD download test, the release build, a window start test under Xvfb, packaging, and `install.sh` in a temporary home folder.
- **Windows** (`.github/workflows/windows.yml`): unit tests for the Windows target, the release `.exe` with icon and version, and its SHA-256 checksum.

Some tests that use SteamCMD and the Steam Web API are ignored by default because they need the internet:

```sh
cargo test --lib -- --ignored --test-threads=1
```

## Project layout

| Path | Purpose |
| --- | --- |
| `src/main.rs` | egui desktop app: window, cards, preview, queue, update dialog, worker threads |
| `src/update.rs` | GitHub release check, version rules, download, install and save steps |
| `src/downloader.rs` | SteamCMD setup, item download, folder copy and in-place replace |
| `src/workshop.rs` | Links, ID lists and collections, item metadata, game names, folder naming |
| `src/history.rs` | Recent downloads list and the newer-version check |
| `src/steam.rs` | Steam library lookup and copy into Steam's Workshop folder |
| `src/settings.rs` | App data and Downloads paths, small saved settings |
| `CHANGELOG.md` | Release notes; the release workflow publishes the section for the tag |
| `packaging/linux/` | Desktop entry, `install.sh`, `README-linux.txt` |
| `assets/` | App icon and README screenshots |
| `.github/workflows/` | Linux and Windows builds, and the tag-driven release workflow |

## Notes

- Downloads go through Valve's SteamCMD. SteamCMD is downloaded on first use into the app data folder.
- This app is not affiliated with Valve Corporation.
- Always follow the game's own rules and mod install steps. Downloaded items are saved as files only; moving them into your game is up to you, unless **Also install into Steam** copies them into Steam's Workshop folder.
