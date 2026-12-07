#!/usr/bin/env bash
# 给一个安装包写应用内更新用的清单，放在安装包旁边：<安装包>.manifest.toml。
# 运营者只要把安装包和这份清单两个文件拷进服务器的更新目录（见 docs/deploy-server.md），客户端就会提示更新。
# 用法：scripts/write-update-manifest.sh <平台> <安装包路径>
#   平台：windows-x64、macos-universal（和客户端 crates/client/src/gui/update.rs 里的 platform() 一致）
# 提交号和提交时间用和 crates/client/build.rs 同样的取法，保证和安装包里程序自带的一致，客户端才判断得对谁新。
set -euo pipefail
cd "$(dirname "$0")/.."
platform=$1
package=$2
[ -f "$package" ] || { echo "找不到安装包：$package" >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
commit=$(git rev-parse --short=7 HEAD 2>/dev/null || true)
commit=${commit:-$(printf '%s' "${GITHUB_SHA:-}" | cut -c1-7)}
commit_time=$(git log -1 --format=%ct 2>/dev/null || true)
[ -n "$commit" ] && [ -n "$commit_time" ] || { echo "取不到提交号或提交时间" >&2; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then
  sha=$(sha256sum "$package" | cut -d' ' -f1)
else
  sha=$(shasum -a 256 "$package" | cut -d' ' -f1)
fi
size=$(wc -c < "$package" | tr -d ' ')
file=$(basename "$package")
cat > "$package.manifest.toml" <<MANIFEST
platform = "$platform"
version = "$version"
commit = "$commit"
commit_time = $commit_time
file = "$file"
size = $size
sha256 = "$sha"
MANIFEST
echo "已写更新清单：$package.manifest.toml"
cat "$package.manifest.toml"
