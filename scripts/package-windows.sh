#!/usr/bin/env bash
# 打包 Windows x64 测试版：ZIP（客户端加测试说明），有 Inno Setup 时再做一个安装程序。
# 服务端单独打一个 ZIP（普通用户用不到服务端，不放进客户端安装包）。
# 用法：scripts/package-windows.sh <输出目录> <名字> [服务端输出目录，默认 <输出目录>-server]
# 在 Windows 的 Git Bash 里运行。
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/webrtc/package.sh
out=$(mkdir -p "$1" && cd "$1" && pwd)
name=$2
server_out=$(mkdir -p "${3:-$1-server}" && cd "${3:-$1-server}" && pwd)
server_name=${name/peerdesk-/peerdesk-server-}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

target=x86_64-pc-windows-msvc
cargo build --locked --release --target "$target" -p peerdesk-server
cargo build --locked --release --target "$target" -p peerdesk
stage="target/package/$name"
rm -rf "$stage" && mkdir -p "$stage"
cp "target/$target/release/peerdesk.exe" "$stage/"
rtc_stage_runtime "$target" "$stage"
cp "packaging/windows/测试说明.txt" "$stage/"
ls -l "$stage"

# 7z a 会保留旧 ZIP 中的额外文件，每次均从当前暂存目录生成。
rm -f "$out/$name.zip"
(cd target/package && 7z a -tzip -bso0 "$out/$name.zip" "$name")
python3 -IB scripts/webrtc/check_package.py "$out/$name.zip"

iscc=$(command -v iscc || true)
for candidate in "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" "/c/Program Files/Inno Setup 6/ISCC.exe"; do
  if [ -z "$iscc" ] && [ -f "$candidate" ]; then iscc=$candidate; fi
done
if [ -n "$iscc" ]; then
  # Git Bash 会把以 / 开头的参数当成路径改写，对 iscc 的 /D 参数要关掉。
  MSYS2_ARG_CONV_EXCL='*' "$iscc" -Q "/DAppVersion=$version" "/DSourceDir=$(cygpath -w "$PWD/$stage")" \
    "/DOutputDir=$(cygpath -w "$out")" "/DOutputName=$name-setup" "$(cygpath -w "$PWD/packaging/windows/peerdesk.iss")"
  # 应用内更新：清单写在安装程序旁边，运营者把这两个文件拷进服务器的更新目录
  scripts/write-update-manifest.sh windows-x64 "$out/$name-setup.exe"
else
  echo "没有找到 Inno Setup（iscc），跳过安装程序。"
fi
ls -l "$out"

# 服务端：单独一个 ZIP
server_stage="target/package/$server_name"
rm -rf "$server_stage" && mkdir -p "$server_stage"
cp "target/$target/release/peerdesk-server.exe" "$server_stage/"
cp packaging/server-README.txt "$server_stage/README.txt"
rm -f "$server_out/$server_name.zip"
(cd target/package && 7z a -tzip -bso0 "$server_out/$server_name.zip" "$server_name")
ls -l "$server_out"
