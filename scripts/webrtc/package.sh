# Sourced from the repository root by the desktop packagers. Only the runtime
# and its notices are distributable. Never copy a whole SDK or Cargo directory.
rtc_runtime_name() {
  case "$1" in
    *-apple-darwin) echo libpeerdesk_rtc.dylib ;;
    *-windows-msvc) echo peerdesk_rtc.dll ;;
    *-linux-gnu) echo libpeerdesk_rtc.so ;;
    *) echo "Unsupported RTC target $1" >&2; return 1 ;;
  esac
}

rtc_sdk_dir() {
  local target=$1 root=${PEERDESK_RTC_DIR:?Set PEERDESK_RTC_DIR to the output of scripts/webrtc/build.py}
  local dir rev abi manifest file library
  library=$(rtc_runtime_name "$target") || return 1
  if [[ "$target" == *-windows-msvc ]]; then
    root=$(cygpath -u "$root") || return 1
  fi
  dir="$root/$target"
  for file in "$library" peerdesk_rtc.version WEBRTC_LICENSE WEBRTC_PATENTS WEBRTC_THIRD_PARTY_NOTICES; do
    if [[ ! -s "$dir/$file" || ! -f "$dir/$file" || -L "$dir/$file" ]]; then
      echo "Missing or invalid RTC SDK file $dir/$file" >&2
      return 1
    fi
  done
  rev=$(sed -n 's/^revision=//p' crates/rtc/WEBRTC.lock | tr -d '\r') || return 1
  abi=$(sed -nE 's/^[[:space:]]*PDR_ABI = ([0-9]+),.*/\1/p' crates/rtc/native/peerdesk_rtc.h) || return 1
  manifest=$(tr -d '\r' < "$dir/peerdesk_rtc.version") || return 1
  if [[ ! "$rev" =~ ^[0-9a-f]{40}$ || ! "$abi" =~ ^[0-9]+$ || "$manifest" != "$rev $target $abi" ]]; then
    echo "Unexpected RTC SDK version for $target" >&2
    return 1
  fi
  # Matching upstream and ABI alone does not guarantee a matching local bridge.
  python3 scripts/webrtc/build.py --verify-sdk "$root" --target "$target" >&2 || return 1
  printf '%s\n' "$dir"
}

rtc_copy_notices() {
  local sdk=$1 dest=$2
  mkdir -p "$dest"
  cp crates/rtc/WEBRTC.lock "$sdk"/{peerdesk_rtc.version,WEBRTC_LICENSE,WEBRTC_PATENTS,WEBRTC_THIRD_PARTY_NOTICES} "$dest/"
}

rtc_stage_runtime() {
  local target=$1 dest=$2 sdk library
  sdk=$(rtc_sdk_dir "$target") || return 1
  library=$(rtc_runtime_name "$target") || return 1
  cp "$sdk/$library" "$dest/"
  rtc_copy_notices "$sdk" "$dest/webrtc"
}
