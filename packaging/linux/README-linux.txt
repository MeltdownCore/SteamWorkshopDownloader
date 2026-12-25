Workshop Downloader for Linux (x86_64)

Install (no root access needed):

  tar -xzf SteamWorkshopDownloader-linux-x86_64.tar.gz
  cd SteamWorkshopDownloader-linux-x86_64
  ./install.sh

Then start "Workshop Downloader" from your app menu, or run:

  ~/.local/bin/SteamWorkshopDownloader

You can also run ./SteamWorkshopDownloader directly from this folder.

Requirements for EndeavourOS / Arch Linux:

  SteamCMD is a 32-bit program. Enable the multilib repository and install:

    sudo pacman -S lib32-gcc-libs lib32-glibc

  For the "Open folder" button:

    sudo pacman -S xdg-utils

  For the "Browse..." button (EndeavourOS desktops already include this):

    sudo pacman -S xdg-desktop-portal xdg-desktop-portal-gtk

  If no desktop portal is available, zenity is used instead:

    sudo pacman -S zenity

  On a minimal Arch install without a full desktop, the window also needs
  these packages (EndeavourOS desktops include them):

    sudo pacman -S libx11 libxcursor libxi libxrandr libxkbcommon libxkbcommon-x11 libgl mesa wayland

  For "Use a Steam account", you need a terminal window program such as
  konsole, xfce4-terminal, gnome-terminal, or xterm. These are already
  installed with most desktop environments. SteamCMD opens there so you can
  type your password and Steam Guard code. This app never sees or saves them.

"Also install into Steam" copies each saved item into
<Steam library>/steamapps/workshop/content/<game>/<item>. The app looks for
Steam in ~/.local/share/Steam, ~/.steam/steam, ~/.steam/root, the Flatpak
Steam folder, the Snap Steam folder, and the libraries listed in
steamapps/libraryfolders.vdf.

The app downloads Valve's SteamCMD on first use into:

  ~/.local/share/SteamWorkshopDownloader/steamcmd

Files saved by the app stay in the folder you choose.
The app is not affiliated with Valve Corporation.
