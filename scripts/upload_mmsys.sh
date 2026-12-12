#!/usr/bin/env bash
# Usage: bash upload_mmsys.sh [--check] OWNER/REPO [EXPORT_DIRECTORY]
# Requires a GitHub personal access token with Contents: Read and write.
set +x
set -euo pipefail
export LC_ALL=C GH_HOST=github.com GH_PROMPT_DISABLED=1
unset GH_DEBUG
token=${GH_TOKEN:-}
unset GH_TOKEN GITHUB_TOKEN

fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }
api() { GH_TOKEN="$token" gh api --hostname github.com "$@"; }

check_only=false
if [[ ${1:-} == --check ]]; then check_only=true; shift; fi
repo=${1:-}
[[ $repo =~ ^[a-zA-Z0-9-]+/[a-zA-Z0-9_.-]+$ && $# -le 2 ]] ||
    fail "Usage: bash upload_mmsys.sh [--check] OWNER/REPO [EXPORT_DIRECTORY]"
cd -- "${2:-.}"
command -v gh >/dev/null || fail "Install GitHub CLI with apt install gh."
tag=mmsys-2024-data
base="repos/$repo"
manifest=SHA256SUMS.txt

if [[ -z $token ]]; then
    IFS= read -rsp "Enter GitHub token: " token </dev/tty || fail "Cannot read token."
    printf '\n'
fi
[[ -n $token && $token != *[[:space:]]* ]] || fail "The token is empty or contains whitespace."
login=$(api user --jq .login) || fail "Cannot authenticate. Check network access and token expiration."
printf 'Signed in as %s. Checking %s.\n' "$login" "$repo"

metadata=$(api "$base" --jq '[.full_name,.private,.archived,.permissions.push] | @tsv') ||
    fail "Cannot access $repo. For a 404, check the token's resource owner and selected repositories."
IFS=$'\t' read -r full_name private archived push <<< "$metadata"
[[ ${full_name,,} == ${repo,,} && $private == true ]] || fail "Expected the requested private repository."
[[ $archived == false ]] || fail "The repository is archived."
[[ $push != false ]] || fail "The account needs write access to $repo."
matches=$(api "$base/releases?per_page=100" --paginate \
    --jq ".[] | select(.tag_name == \"$tag\") | [.id,.draft] | @tsv") ||
    fail "Cannot list releases. Check Contents access for $repo."
[[ $matches != *$'\n'* ]] || fail "Multiple releases have this tag. Review them before retrying."
IFS=$'\t' read -r id draft <<< "$matches"
if [[ -n $matches ]]; then
    [[ $id =~ ^[0-9]+$ && $draft == true ]] || fail "The tag already has a published release. No changes made."
    printf 'Found draft %s.\n' "$id"
fi
if $check_only; then
    echo "Private repository and release list are readable. Write permission was not tested."
    exit 0
fi

command -v curl >/dev/null || fail "Install curl with apt install curl."
[[ -f $manifest && ! -L $manifest ]] || fail "Missing or unsafe $manifest."
assets=()
while read -r hash name || [[ -n $hash ]]; do
    name=${name%$'\r'}
    [[ $hash =~ ^[[:xdigit:]]{64}$ && $name =~ ^mmsys-(sample|part-[0-9]+)\.zip$ ]] ||
        fail "Invalid entry in $manifest."
    [[ -f $name && ! -L $name ]] || fail "Missing or unsafe asset: $name"
    assets+=("$name")
done < "$manifest"
(( ${#assets[@]} > 0 )) || fail "Empty checksum list."
sha256sum --check --strict "$manifest"
assets+=("$manifest")

if [[ -z $id ]]; then
    id=$(api "$base/releases" --method POST -f tag_name="$tag" -F draft=true \
        -f name="MMSys 2024 Dataset" \
        -f body="Microsoft MMSys 2024 emulated dataset, CC BY 4.0" \
        --jq 'select(.draft == true) | .id') ||
        fail "Cannot create a draft. For a 403 or 404, grant Contents: Read and write on $repo and check token approval."
    [[ $id =~ ^[0-9]+$ ]] || fail "GitHub did not return a draft release ID."
    printf 'Created draft %s.\n' "$id"
fi

# Use the numeric draft ID. Never overwrite assets or publish a release.
for name in "${assets[@]}"; do
    remote=$(api "$base/releases/$id" --jq \
        "if .draft and .tag_name == \"$tag\" then ([.assets[] | select(.name == \"$name\") | .digest // \"unknown\"][0] // \"absent\") else \"closed\" end") ||
        fail "Cannot verify the draft. Check Contents permission and retry."
    if [[ $remote != absent ]]; then
        [[ $remote != closed ]] || fail "The release is no longer the expected draft."
        sum=$(sha256sum "$name")
        [[ $remote == "sha256:${sum%% *}" ]] || fail "Cannot verify existing $name. No files overwritten."
        printf 'Already uploaded and verified: %s\n' "$name"
        continue
    fi
    printf 'Uploading %s ...\n' "$name"
    # Pass the authorization header on stdin, outside the process argument list.
    code=$(curl -q -sS -o /dev/null -w '%{http_code}' --request POST --upload-file "$name" \
        --header 'Content-Type: application/octet-stream' --header @- \
        "https://uploads.github.com/$base/releases/$id/assets?name=$name" \
        <<< "Authorization: Bearer $token") || fail "Transfer interrupted. Run the script again."
    [[ $code == 201 ]] || fail "Upload failed for $name (HTTP $code). Check Contents: Read and write."
done
echo "Upload complete. The release is a draft."
