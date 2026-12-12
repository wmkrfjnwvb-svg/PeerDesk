#!/usr/bin/env bash
# Usage: bash upload_mmsys.sh OWNER/REPO [EXPORT_DIRECTORY]
set +x
set -euo pipefail
export LC_ALL=C

repo=${1:?Usage: bash upload_mmsys.sh OWNER/REPO [EXPORT_DIRECTORY]}
cd -- "${2:-.}"
if ! command -v gh >/dev/null; then
    echo "GitHub CLI is missing. Install it with apt install gh." >&2
    exit 1
fi

# Upload only the ZIP files listed in the packer's checksum file.
assets=()
while read -r hash name; do
    name=${name%$'\r'}
    if [[ ! $hash =~ ^[[:xdigit:]]{64}$ || ! $name =~ ^mmsys-(sample|part-[0-9]+)\.zip$ ]]; then
        echo "Invalid entry in SHA256SUMS.txt." >&2
        exit 1
    fi
    assets+=("$name")
done < SHA256SUMS.txt
sha256sum --check --strict SHA256SUMS.txt

if [[ -z ${GH_TOKEN:-} ]]; then
    read -rsp "Enter GitHub token: " GH_TOKEN </dev/tty
    echo
fi
export GH_TOKEN
if [[ $(gh repo view "$repo" --json isPrivate --jq .isPrivate) != true ]]; then
    echo "Cannot verify a private destination. Check the repository and token." >&2
    exit 1
fi

gh release create mmsys-2024-data \
    --repo "$repo" \
    --title "MMSys 2024 Dataset" \
    --notes "Microsoft MMSys 2024 emulated dataset, CC BY 4.0" \
    --draft "${assets[@]}" SHA256SUMS.txt
echo "Upload complete. The release is a draft."
