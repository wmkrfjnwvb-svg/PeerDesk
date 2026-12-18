#!/usr/bin/env bash
# Aggregate the existing per-platform artifacts of a single Actions run.
set -euo pipefail

src=${1:?artifact directory}
dest=${2:?new bundle directory}
revision=${3:?full commit id}
short=${4:?artifact commit prefix}
[[ "$revision" =~ ^[a-f0-9]{40}$ && "$short" =~ ^[a-f0-9]{7,40}$ && "$revision" == "$short"* ]]
mkdir "$dest"
mkdir "$dest/Clients" "$dest/Servers"

# Only include the named deliverables from this revision, never other artifacts or logs.
copy_package() {
    local folder=$1 package=$2 file
    shift 2
    mkdir "$dest/$folder/$package"
    for file in "$@"; do
        local path="$src/$package/$file"
        if [[ ! -f "$path" || ! -s "$path" || -L "$path" ]]; then
            echo "Missing or invalid $package/$file" >&2
            exit 1
        fi
        cp "$path" "$dest/$folder/$package/"
    done
}
windows="peerdesk-$short-windows-x64"
mac="peerdesk-$short-macos-universal"
linux="peerdesk-$short-linux-x64"
android="peerdesk-$short-android-arm64"
ios="peerdesk-$short-ios-simulator"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
copy_package Clients "$windows" "$windows.zip" "$windows-setup.exe" "$windows-setup.exe.manifest.toml"
copy_package Clients "$mac" "$mac.dmg" "$mac.dmg.manifest.toml"
copy_package Clients "$linux" "$linux.tar.gz" "peerdesk_${version}~${short}_amd64.deb"
copy_package Clients "$android" "$android.apk"
copy_package Clients "$ios" "$ios.zip"
copy_package Servers "peerdesk-server-$short-windows-x64" "peerdesk-server-$short-windows-x64.zip"
copy_package Servers "peerdesk-server-$short-macos-universal" "peerdesk-server-$short-macos-universal.tar.gz"
copy_package Servers "peerdesk-$short-linux-server" "peerdesk-server-$short-linux-x64.tar.gz"

cp docs/mobile-tools.md "$dest/README.md"
cp THIRD_PARTY_NOTICES.md LICENSE "$dest/"
printf '%s\n' "$revision" > "$dest/COMMIT"
(
    cd "$dest"
    find Clients Servers -type f -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS
    sha256sum --check SHA256SUMS
)
