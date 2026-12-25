# Workshop Downloader

A small desktop app for Windows and Linux that downloads a Steam Workshop item by link or ID and saves it to a folder you choose. It uses Valve's SteamCMD behind the scenes.

![Workshop Downloader main window](assets/screenshots/main-window.png)

## Features

- **Download by link or ID.** Paste a full Workshop link such as `https://steamcommunity.com/sharedfiles/filedetails/?id=454118349`, or just the number.
- **Your folder, your layout.** Pick any save folder with Browse. Each item gets its own new subfolder, so files from different items never mix.
- **Progress and details.** See the current step, a progress bar, the item name and game, and an activity log if something goes wrong.
- **Optional Steam account.** Some games block anonymous Workshop downloads. Turn on **Use a Steam account**, enter your Steam username, and SteamCMD opens in its own window for your password and Steam Guard code. This app never sees or saves them.
- **Built-in updates.** The header shows the current version. Use **Check for updates** to read the newest GitHub release. When a newer version exists, a dialog asks whether you want the Windows or Linux version. The version for the computer you are on is downloaded, checked against the SHA-256 checksum GitHub lists, and installed in place; select **Restart app** to start it. The version for the other system is saved to your Downloads folder.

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

## How updates work

1. Open the app. The pill in the header (for example `v1.2.1`) shows your version, and the **App updates** card sits at the bottom of the window.
2. Select **Check for updates**. The app reads the newest published release from the GitHub API. If you already have the newest version, it says so. If GitHub is busy or rate-limits the check, it shows a short message and you can try again.
3. If a newer version exists, select **Update…**. A dialog asks: **Which version would you like to download?**
   - **Windows** — `SteamWorkshopDownloader.exe`
   - **Linux** — `SteamWorkshopDownloader-linux-x86_64.tar.gz`

   The card for the computer you are using is marked **This computer**.
4. Choose a file:
   - **Version for this computer:** the file is downloaded, checked against the SHA-256 checksum from GitHub, and put in place of the current app file. Select **Restart app** to start the new version.
     - On Windows the running app file is renamed to `SteamWorkshopDownloader.exe.old`, the new file takes its place, and the old file is removed at the next start.
     - On Linux the app is read from the `.tar.gz` archive, checked to be a 64-bit x86-64 Linux program, given run permissions, and swapped in.
   - **Version for the other system:** the file is saved to your Downloads folder with its version in the file name, for example `SteamWorkshopDownloader-1.2.1.exe` or `SteamWorkshopDownloader-1.2.1-linux-x86_64.tar.gz`. If a file with that name already exists, a number is added (` … (1).exe`) so nothing is overwritten. Use **Open folder** to find it. To also get the file for this computer without a restart, select **Also get the Windows version** (or **Also get the Linux version**) to open the choice dialog again.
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

- **Windows:** `cargo build --release` with the `x86_64-pc-windows-gnu` toolchain; the program is renamed to `SteamWorkshopDownloader.exe` and its icon and version information are set with `rcedit`.
- **Linux:** built by the GitHub Actions workflow on Arch Linux and packed as `SteamWorkshopDownloader-linux-x86_64.tar.gz` with the binary, icon, desktop entry, `install.sh`, and `README-linux.txt`.

### Checks

```sh
cargo test --lib
```

This runs the unit tests, including the update tests (version comparison, release data parsing, trusted GitHub link checks, SHA-256 checksum checks, unique download names, Windows and Linux install steps). The GitHub Actions workflow runs the same tests on Arch Linux, builds the release binary, starts the app under Xvfb to confirm a visible window appears, and tests `install.sh` in a temporary home folder.

Some tests that use SteamCMD and the Steam Web API are ignored by default because they need the internet:

```sh
cargo test --lib -- --ignored --test-threads=1
```

## Project layout

| Path | Purpose |
| --- | --- |
| `src/main.rs` | egui desktop app: window, cards, update dialog, worker threads |
| `src/update.rs` | GitHub release check, version rules, download, install and save steps |
| `src/downloader.rs` | SteamCMD setup, item lookup, Workshop download, file copy |
| `src/workshop.rs` | Workshop link and ID parsing, Steam Web API lookup |
| `src/settings.rs` | App data and Downloads paths, small saved settings |
| `packaging/linux/` | Desktop entry, `install.sh`, `README-linux.txt` |
| `assets/` | App icon and README screenshots |
| `.github/workflows/linux.yml` | Linux test, build, packaging, and smoke test workflow |

## Notes

- Downloads go through Valve's SteamCMD. SteamCMD is downloaded on first use into the app data folder.
- This app is not affiliated with Valve Corporation.
- Always follow the game's own rules and mod install steps. Downloaded items are saved as files only; moving them into your game is up to you.
