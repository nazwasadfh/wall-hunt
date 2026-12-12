#!/usr/bin/env bash
# Installs wall-hunt and hooks it into an Illogical Impulse (end-4 dots)
# quickshell config, so .lwall scenes work like video wallpapers there.
#
# Usage: integrations/illogical-impulse/install.sh [QUICKSHELL_CONFIG_DIR]
#   QUICKSHELL_CONFIG_DIR defaults to ~/.config/quickshell/ii
#
# Steps:
#   1. builds wall-hunt and installs it to ~/.local/bin/wall-hunt, with the
#      palette switcher ~/.local/bin/wall-hunt-palette
#   2. copies the scenes to ~/.local/revolt-os/wallpapers-live
#   3. applies quickshell-ii.patch to the config with `git apply --3way`
#      (or `patch` if the config is not a git repository)
#   4. copies config.example.toml to ~/.config/wall-hunt/config.toml, unless
#      that file already exists
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
config="${1:-$HOME/.config/quickshell/ii}"
bin_dir="$HOME/.local/bin"
live_dir="$HOME/.local/revolt-os/wallpapers-live"

if [[ ! -f "$config/scripts/colors/switchwall.sh" ]]; then
    echo "error: $config does not look like an Illogical Impulse quickshell config" >&2
    exit 1
fi

echo ":: building wall-hunt"
cargo build --release --manifest-path "$repo/Cargo.toml"
install -Dm755 "$repo/target/release/wall-hunt" "$bin_dir/wall-hunt"
echo "   installed $bin_dir/wall-hunt"
sed "s|@II_DIR@|$config|" "$here/wall-hunt-palette" > "$bin_dir/wall-hunt-palette"
chmod 755 "$bin_dir/wall-hunt-palette"
echo "   installed $bin_dir/wall-hunt-palette"

echo ":: copying scenes to $live_dir"
mkdir -p "$live_dir"
for toml in "$repo"/scenes/*.toml; do
    name="$(basename "$toml" .toml)"
    "$bin_dir/wall-hunt" pack "$toml" "$live_dir/$name.lwall" >/dev/null
    echo "   $live_dir/$name.lwall"
done

echo ":: patching $config"
patch_file="$here/quickshell-ii.patch"
if git -C "$config" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    if git -C "$config" apply --check -R "$patch_file" 2>/dev/null; then
        echo "   already applied"
    else
        git -C "$config" apply --3way "$patch_file"
        echo "   applied (review with: git -C '$config' diff)"
    fi
else
    if patch -d "$config" -p1 -R --dry-run -s -f < "$patch_file" >/dev/null 2>&1; then
        echo "   already applied"
    else
        patch -d "$config" -p1 -b < "$patch_file"
        echo "   applied (originals kept as *.orig)"
    fi
fi

config_file="${XDG_CONFIG_HOME:-$HOME/.config}/wall-hunt/config.toml"
if [[ -e "$config_file" ]]; then
    echo ":: keeping $config_file"
else
    install -Dm644 "$repo/config.example.toml" "$config_file"
    echo ":: wrote $config_file (terminal gaze settings)"
fi

cat <<EOF

Done. Quickshell reloads the changed files by itself.
Open the wallpaper picker: the live scenes are listed first in every folder.
For the eye to find the text in kitty, see "Terminal gaze" in the README.
EOF
