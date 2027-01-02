#!/bin/sh
# Installs RCSTalk for the current user, from the AppImage next to this script:
#
#   sh install.sh                      install, or replace the installed version
#   sh install.sh path/to/x.AppImage   the same, with another AppImage
#   sh install.sh --uninstall          remove it (your settings and your session are kept)
#
# It copies the AppImage to ~/.local/bin/rcstalk and adds RCSTalk to the applications menu. If system
# packages are missing, it shows the command that installs them and asks before running it: nothing
# else needs administrator rights.
set -eu

bin="$HOME/.local/bin/rcstalk"
data=${XDG_DATA_HOME:-$HOME/.local/share}
entry="$data/applications/rcstalk.desktop"
png="$data/icons/hicolor/256x256/apps/rcstalk.png"
svg="$data/icons/hicolor/scalable/apps/rcstalk.svg"
autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/rcstalk.desktop"

fail() {
  printf '%s\n' "$*" >&2
  exit 1
}

# Yes or no, from the terminal. No terminal: no.
ask() {
  printf '%s [y/N] ' "$1"
  answer=
  if [ -t 0 ]; then
    read -r answer || :
  fi
  case "$answer" in
    [yY] | [yY][eE][sS]) return 0 ;;
    *) return 1 ;;
  esac
}

refresh_menu() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$data/applications" >/dev/null 2>&1 || :
  fi
}

[ "$(id -u)" -ne 0 ] || fail "Run this script as your usual user, without sudo."

app=
case "${1:-}" in
  --uninstall)
    rm -f "$bin" "$bin.old" "$bin.new" "$entry" "$png" "$svg" "$autostart"
    refresh_menu
    echo "RCSTalk is removed. If it is still running, quit it from its icon."
    echo "Your settings and your session are kept. To delete them too:"
    echo "  rm -r ~/.config/RCSTalk ~/.local/share/RCSTalk ~/.cache/RCSTalk"
    exit 0
    ;;
  -*)
    sed -n '2,10s/^# \{0,1\}//p' "$0"
    exit 1
    ;;
  ?*)
    app=$1
    ;;
  *)
    here=$(dirname "$0")
    # The most recent version, if there are several.
    app=$(for f in "$here"/rcstalk-*.AppImage; do
      if [ -f "$f" ]; then printf '%s\n' "$f"; fi
    done | sort -V | tail -n 1)
    [ -n "$app" ] || fail "No rcstalk-*.AppImage next to this script. Download it to the same folder, or give its path:
  sh install.sh path/to/rcstalk.AppImage"
    ;;
esac
[ -f "$app" ] || fail "File not found: $app"
[ "$(dd if="$app" bs=1 skip=8 count=2 2>/dev/null)" = AI ] || fail "Not an AppImage, or an incomplete download: $app"

[ "$(uname -m)" = x86_64 ] || fail "RCSTalk needs a 64-bit Intel or AMD PC."
glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed 's/^glibc //')
[ "$(printf '%s\n' 2.39 "${glibc:-0}" | sort -V | head -n 1)" = 2.39 ] ||
  fail "This system is too old for RCSTalk: it needs glibc 2.39 or later (Ubuntu 24.04, Debian 13, Fedora 40)."

# System packages. ldconfig is not on the PATH of a Debian user.
libraries=$(PATH="$PATH:/usr/sbin:/sbin" ldconfig -p 2>/dev/null || :)
has_library() {
  printf '%s\n' "$libraries" | grep -F "$1 " | grep -q 'x86-64'
}
webkit='' xkb='' fuse='' sound=''
has_library libwebkit2gtk-4.1.so.0 || webkit=1
has_library libxkbcommon-x11.so.0 || xkb=1
# Mounts the AppImage.
command -v fusermount3 >/dev/null 2>&1 || command -v fusermount >/dev/null 2>&1 || fuse=1

if command -v pacman >/dev/null 2>&1; then
  # Optional for WebKitGTK on Arch, which crashes without it. The other ones always install it.
  pacman -Qq gst-plugins-good >/dev/null 2>&1 || sound=1
  install="pacman -S --needed"
  packages="${webkit:+ webkit2gtk-4.1}${xkb:+ libxkbcommon-x11}${sound:+ gst-plugins-good}${fuse:+ fuse3}"
elif command -v dnf >/dev/null 2>&1; then
  install="dnf install"
  packages="${webkit:+ webkit2gtk4.1}${xkb:+ libxkbcommon-x11}${fuse:+ fuse3}"
elif command -v apt-get >/dev/null 2>&1; then
  install="apt-get install"
  packages="${webkit:+ libwebkit2gtk-4.1-0}${xkb:+ libxkbcommon-x11-0}${fuse:+ fuse3}"
else
  install=
  packages="${webkit:+ WebKitGTK-4.1}${xkb:+ libxkbcommon-x11}${fuse:+ fuse3}"
fi

if [ -n "$packages" ]; then
  [ -n "$install" ] || fail "RCSTalk needs these, which your system does not have:$packages
Install them with your package manager, then run this script again."
  echo "RCSTalk needs system packages that are missing. This command installs them:"
  echo
  echo "  sudo $install$packages"
  echo
  ask "Run it now?" || fail "Nothing was installed. Run that command, then this script again."
  # The package manager shows the details and asks for its own confirmation.
  # shellcheck disable=SC2086 # one word per package
  sudo $install $packages || fail "The packages could not be installed: see the message above. RCSTalk was not installed."
fi

# Copied next to the old one, then renamed: never half a file, even if RCSTalk is running.
mkdir -p "${bin%/*}" "${entry%/*}" "${png%/*}" "${svg%/*}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp" "$bin.new"' EXIT
trap 'exit 1' HUP INT TERM
cp "$app" "$bin.new"
chmod 755 "$bin.new"

# The icon and the menu entry come from the AppImage. (Extracting does not need FUSE.)
(cd "$tmp" && "$bin.new" --appimage-extract 'usr/share/*' >/dev/null 2>&1) || :
share="$tmp/squashfs-root/usr/share"
[ -f "$share/applications/rcstalk.desktop" ] || fail "This AppImage cannot be read: $app"
cp "$share/icons/hicolor/256x256/apps/rcstalk.png" "$png"
cp "$share/icons/hicolor/scalable/apps/rcstalk.svg" "$svg"

# Path in an Exec line: quoted, with the escapes of .desktop files.
exec_path=$(printf '%s' "$bin" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in
    Exec=*) printf 'Exec="%s"\n' "$exec_path" ;;
    *) printf '%s\n' "$line" ;;
  esac
done < "$share/applications/rcstalk.desktop" > "$tmp/entry"
cp "$tmp/entry" "$entry"

mv -f "$bin.new" "$bin"

# "Launch when I log in" was turned on with an AppImage kept elsewhere.
if [ -f "$autostart" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      Exec=*) printf 'Exec="%s" --demarrage\n' "$exec_path" ;;
      *) printf '%s\n' "$line" ;;
    esac
  done < "$autostart" > "$tmp/autostart"
  cp "$tmp/autostart" "$autostart"
fi
refresh_menu

echo "RCSTalk is installed: open it from your applications menu."
echo "It updates itself. You can delete the file you downloaded."
if pgrep -x rcstalk >/dev/null 2>&1; then
  echo "RCSTalk is running: quit it from its icon, then open it again to use this version."
fi
case "${XDG_CURRENT_DESKTOP:-}" in
  *ubuntu*) ;;
  *GNOME*)
    echo "GNOME shows no notification area icon without the AppIndicator extension:"
    echo "  https://extensions.gnome.org/extension/615/appindicator-support/"
    ;;
esac
