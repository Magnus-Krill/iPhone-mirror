#!/usr/bin/env bash
# Install iphone-mirror on Linux: system packages, Rust, the binary, optionally autostart.
# Run from a clone, or: curl -fsSL https://raw.githubusercontent.com/Magnus-Krill/iphone-mirror-windows/main/tools/install.sh | bash
set -euo pipefail

REPO=https://github.com/Magnus-Krill/iphone-mirror-windows.git
RUST_MIN=1.92

. /etc/os-release
case " $ID ${ID_LIKE:-} " in
  *" arch "*)
    sudo pacman -S --needed git base-devel bluez bluez-utils dbus gstreamer gst-plugins-base \
      gst-plugins-good gst-plugins-bad gst-libav vulkan-icd-loader ;;
  *" debian "* | *" ubuntu "*)
    sudo apt-get install -y git curl build-essential pkg-config libdbus-1-dev libgstreamer1.0-dev \
      libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
      gstreamer1.0-libav bluez mesa-vulkan-drivers
    # Debian and Ubuntu let only the bluetooth group talk to BlueZ.
    if ! id -nG | grep -qw bluetooth; then
      sudo usermod -aG bluetooth "$USER"
      echo "Added you to the bluetooth group: log out and back in before pairing."
    fi ;;
  *" fedora "*)
    sudo dnf install -y git curl gcc pkgconf dbus-devel gstreamer1-devel gstreamer1-plugins-base-devel \
      gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-libav bluez mesa-vulkan-drivers ;;
  *)
    echo "Unknown distribution '$ID'. Install the dependencies by hand (linux/README.md), then rerun." >&2
    exit 1 ;;
esac

# Distro Rust is often older than the project needs; rustup gets a current one.
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
have=$(rustc --version 2>/dev/null | cut -d' ' -f2 || true)
if [ -z "$have" ] || [ "$(printf '%s\n' "$RUST_MIN" "$have" | sort -V | head -1)" != "$RUST_MIN" ]; then
  if command -v rustup >/dev/null; then
    rustup update stable
  else
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  fi
  . "$HOME/.cargo/env"
fi

# Use the clone this script lives in, or make one.
dir=$(cd "$(dirname "${BASH_SOURCE[0]:-.}")/.." 2>/dev/null && pwd)
if [ ! -f "$dir/linux/Cargo.toml" ]; then
  dir=$PWD/iphone-mirror-windows
  [ -d "$dir" ] || git clone "$REPO" "$dir"
fi
cargo install --path "$dir/linux" --locked

auto=n
if { : </dev/tty; } 2>/dev/null; then
  read -rp "Start iphone-mirror automatically with your desktop? [y/N] " auto </dev/tty
fi
if [[ $auto == [yYjJ]* ]]; then
  mkdir -p ~/.config/systemd/user
  cp "$dir/linux/iphone-mirror.service" ~/.config/systemd/user/
  systemctl --user daemon-reload
  systemctl --user enable iphone-mirror
fi

echo
echo "Done. Next:"
echo "  1. Run iphone-mirror pair and tap this PC in the device's Bluetooth settings."
echo "  2. Follow 'Device setup' in linux/README.md."
if [[ $auto == [yYjJ]* ]]; then
  echo "  3. Run systemctl --user start iphone-mirror (it starts by itself from the next login on)."
else
  echo "  3. Run iphone-mirror and start Screen Mirroring on the device."
fi
