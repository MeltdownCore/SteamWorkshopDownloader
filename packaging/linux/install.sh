#!/bin/sh
# Install Workshop Downloader for the current user. No root access is needed.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
bin_dir="$HOME/.local/bin"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
apps_dir="$data_dir/applications"
icon_dir="$data_dir/icons/hicolor/256x256/apps"

if [ ! -f "$here/SteamWorkshopDownloader" ]; then
    echo "SteamWorkshopDownloader is missing from $here." >&2
    exit 1
fi

install -d "$bin_dir" "$apps_dir" "$icon_dir"
install -m 755 "$here/SteamWorkshopDownloader" "$bin_dir/SteamWorkshopDownloader"
install -m 644 "$here/steam-workshop-downloader.png" "$icon_dir/steam-workshop-downloader.png"

# Use the full path in the menu entry so it works even if ~/.local/bin is not in PATH.
exec_path="$bin_dir/SteamWorkshopDownloader"
escaped=$(printf '%s' "$exec_path" | sed 's/[\\"`$]/\\&/g')
sed "s|@EXEC@|\"$escaped\"|" "$here/steam-workshop-downloader.desktop" > "$apps_dir/steam-workshop-downloader.desktop"
chmod 644 "$apps_dir/steam-workshop-downloader.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$data_dir/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Installed to $exec_path"
echo "Start \"Workshop Downloader\" from your app menu, or run: $exec_path"
echo
echo "Requirements for SteamCMD on EndeavourOS / Arch:"
echo "  Enable the multilib repository, then install: sudo pacman -S lib32-gcc-libs lib32-glibc"
echo "  For Open folder: sudo pacman -S xdg-utils"
echo "  For Browse: sudo pacman -S xdg-desktop-portal xdg-desktop-portal-gtk (or zenity)"
echo "  Minimal Arch without a desktop also needs: libx11 libxcursor libxi libxrandr libxkbcommon libxkbcommon-x11 libgl mesa wayland"
