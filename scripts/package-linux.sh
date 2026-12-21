#!/usr/bin/env bash
# 打包 Linux x64 客户端：tar.gz（二进制、图标、桌面快捷方式、安装脚本、测试说明）和 .deb。
# 图标由 scripts/make-icons.py 生成（packaging/icons/）。
# 用法：scripts/package-linux.sh [输出目录，默认 dist]
# 在尽量老的发行版上构建（CI 用 Ubuntu 22.04），新的发行版都能运行（glibc 向后兼容）。
# 前置：sudo apt install libasound2-dev libva-dev libgbm-dev libdrm-dev libclang-dev nasm（libva、libgbm 只在构建时要；运行时可选）
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/webrtc/package.sh
out=$(mkdir -p "${1:-dist}" && cd "${1:-dist}" && pwd)
short=$(git rev-parse --short=7 HEAD 2>/dev/null || echo dev)
name="peerdesk-$short-linux-x64"

# NASM 缺失时上游会静默退回通用代码；只看程序能否编过会漏掉旧缓存。
# fat LTO 采用最终目标的优化级别，只调媒体依赖仍可能按体积优化颜色转换。
target=x86_64-unknown-linux-gnu
binary=$(cargo --config 'profile.release.package.peerdesk.opt-level=3' build \
  --locked --release --target "$target" -p peerdesk --bin peerdesk --message-format=json-render-diagnostics |
  python3 -I scripts/check-linux-openh264.py)
stage="target/package/$name"
rm -rf "$stage" && mkdir -p "$stage"
cp "$binary" "$stage/peerdesk"
rtc_stage_runtime "$target" "$stage"
strip "$stage/peerdesk" || true
client_elf=$(LC_ALL=C readelf -d "$stage/peerdesk")
rtc_elf=$(LC_ALL=C readelf -d "$stage/libpeerdesk_rtc.so")
if ! grep -Fq 'Shared library: [libpeerdesk_rtc.so]' <<<"$client_elf" ||
   ! grep -Eq '\((RUNPATH|RPATH)\).*\[\$ORIGIN\]' <<<"$client_elf" ||
   ! grep -Fq 'Library soname: [libpeerdesk_rtc.so]' <<<"$rtc_elf"; then
  echo '客户端应从 $ORIGIN 加载内置的 libpeerdesk_rtc.so。' >&2
  exit 1
fi
# 防回退：libva、libgbm 必须是运行时加载（crates/media/src/vadl.rs），不能出现在 DT_NEEDED 里，
# 否则没装这几个库的机器上程序在 main 之前就被系统加载器拒绝，连软件编码的退路都走不到
if grep -E 'NEEDED.*(libva|libgbm|libdrm)' <<<"$client_elf$rtc_elf"; then
  echo "错误：peerdesk 硬性依赖了 libva、libgbm（见上面的 NEEDED），没装这些库的机器起不来。检查 crates/media/src/vadl.rs 的转发桩是不是少了函数。" >&2
  exit 1
fi
cp packaging/linux/peerdesk.desktop "packaging/linux/测试说明.txt" "$stage/"
cp packaging/icons/peerdesk-256.png "$stage/peerdesk.png"
cat > "$stage/install.sh" <<'SH'
#!/usr/bin/env bash
# 装到当前用户（~/.local）。卸载时移除 bin/peerdesk、lib/peerdesk 和下面的桌面文件与图标。
set -euo pipefail
cd "$(dirname "$0")"
app=~/.local/lib/peerdesk
mkdir -p ~/.local/bin "$app/webrtc" ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
install -m 644 libpeerdesk_rtc.so "$app/"
install -m 644 webrtc/{WEBRTC.lock,peerdesk_rtc.version,WEBRTC_LICENSE,WEBRTC_PATENTS,WEBRTC_THIRD_PARTY_NOTICES} "$app/webrtc/"
install -m 755 peerdesk "$app/"
ln -sfnT ../lib/peerdesk/peerdesk ~/.local/bin/peerdesk
sed "s|^Exec=.*|Exec=$HOME/.local/bin/peerdesk|" peerdesk.desktop > ~/.local/share/applications/peerdesk.desktop
cp peerdesk.png ~/.local/share/icons/hicolor/256x256/apps/peerdesk.png
echo "已安装：应用菜单里搜索 PeerDesk。"
# 硬件编码用的库是可选的（运行时才加载，没有就用软件编码）：缺了提醒一下，不拦
libs=$({ ldconfig -p 2>/dev/null || /sbin/ldconfig -p 2>/dev/null || true; })
for so in libva.so.2 libva-drm.so.2 libgbm.so.1; do
  if ! grep -q "$so" <<<"$libs"; then
    echo "提示：没找到 $so，PeerDesk 会用软件编码（能用，但更占 CPU）。"
    echo "      Debian / Ubuntu 上运行 sudo apt install libva2 libva-drm2 libgbm1 可开启硬件编码。"
    break
  fi
done
SH
chmod +x "$stage/install.sh"
echo "需要的动态库（目标机器上要有）："
deps=$(env -u LD_LIBRARY_PATH -u LD_PRELOAD LC_ALL=C ldd "$stage/peerdesk")
if grep -Fq 'not found' <<<"$deps" ||
   ! grep -Fq "libpeerdesk_rtc.so => $(realpath "$stage")/libpeerdesk_rtc.so " <<<"$deps"; then
  printf '%s\n' "$deps" >&2
  exit 1
fi
awk '{print "  " $1}' <<<"$deps"
tar -C target/package -czf "$out/$name.tar.gz" "$name"

# Debian / Ubuntu 安装包（.deb）：双击用“软件”安装，或 sudo apt install ./xxx.deb（会自动装依赖）。
# Ubuntu 24.04 起 libasound2 改名为 libasound2t64，两个名字都接受。
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
deb="target/package/deb"
rm -rf "$deb" && mkdir -p "$deb/DEBIAN" "$deb/usr/bin" "$deb/usr/share/applications" "$deb/usr/share/doc/peerdesk"
for size in 16 24 32 48 64 128 256 512; do
  install -D -m 644 "packaging/icons/peerdesk-$size.png" "$deb/usr/share/icons/hicolor/${size}x${size}/apps/peerdesk.png"
done
install -D -m 644 packaging/icons/peerdesk.svg "$deb/usr/share/icons/hicolor/scalable/apps/peerdesk.svg"
mkdir -p "$deb/usr/lib/peerdesk"
install -m 755 "$stage/peerdesk" "$deb/usr/lib/peerdesk/"
install -m 644 "$stage/libpeerdesk_rtc.so" "$deb/usr/lib/peerdesk/"
ln -s ../lib/peerdesk/peerdesk "$deb/usr/bin/peerdesk"
cp -R "$stage/webrtc" "$deb/usr/share/doc/peerdesk/"
sed "s|^Exec=.*|Exec=/usr/bin/peerdesk|" packaging/linux/peerdesk.desktop > "$deb/usr/share/applications/peerdesk.desktop"
cp "packaging/linux/测试说明.txt" "$deb/usr/share/doc/peerdesk/"
size=$(du -sk "$deb/usr" | cut -f1)
cat > "$deb/DEBIAN/control" <<CTRL
Package: peerdesk
Version: $version~$short
Architecture: amd64
Maintainer: PeerDesk <noreply@peerdesk.invalid>
Installed-Size: $size
Depends: libc6 (>= 2.35), libasound2 | libasound2t64, libxkbcommon0, libxkbcommon-x11-0, libgl1, libegl1, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, libxtst6, libxdamage1, libxfixes3, libxext6
Recommends: fonts-noto-cjk, libva2, libva-drm2, libgbm1, gnome-keyring | kwalletmanager
Section: net
Priority: optional
Homepage: https://github.com/wmkrfjnwvb-svg/PeerDesk
Description: PeerDesk remote desktop (test build)
 Low-latency peer-to-peer remote desktop over QUIC. 远程桌面测试版。
CTRL
dpkg-deb --root-owner-group --build "$deb" "$out/peerdesk_${version}~${short}_amd64.deb"
ls -l "$out"
