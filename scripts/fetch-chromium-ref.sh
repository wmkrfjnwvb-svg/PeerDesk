#!/usr/bin/env bash
# 拉 Chrome 和 WebRTC 里采集、编解码、硬件编解码适配的源码，只读参考（BSD-3；借代码要在 THIRD_PARTY_NOTICES.md 注明）。
# 只取需要的目录（稀疏、不带历史，约 250 MB），放在仓库外面。目录清单和每块看什么见 docs/research/chrome-reference.md。
#
# 用法：scripts/fetch-chromium-ref.sh <目标目录>
# 下下来的是别人的代码：只读，不在里面执行任何东西。
set -euo pipefail
dest=${1:?用法：scripts/fetch-chromium-ref.sh <目标目录>}
mkdir -p "$dest"
cd "$dest"
if [ ! -d chromium ]; then
    git clone -q --depth 1 --filter=blob:none --sparse https://chromium.googlesource.com/chromium/src chromium
fi
git -C chromium sparse-checkout set \
    media/gpu/windows media/gpu/mac media/gpu/vaapi media/base/win gpu/config \
    media/capture/video/win media/capture/video/mac media/capture/video/linux \
    content/browser/media/capture \
    remoting/protocol remoting/codec remoting/base remoting/host remoting/client remoting/proto \
    media/gpu media/video media/filters media/renderers media/base media/capture media/mojo/clients \
    third_party/blink/renderer/platform/peerconnection third_party/blink/renderer/platform/webrtc \
    third_party/blink/renderer/modules/mediastream \
    components/viz/service/display ui/accelerated_widget_mac gpu/command_buffer/service/shared_image
if [ ! -d webrtc ]; then
    git clone -q --depth 1 --filter=blob:none --sparse https://webrtc.googlesource.com/src webrtc
fi
git -C webrtc sparse-checkout set modules/desktop_capture modules/video_coding modules/rtp_rtcp \
    modules/pacing modules/congestion_controller modules/remote_bitrate_estimator \
    video call api/video api/video_codecs api/transport api/units rtc_base/experiments
echo "Chromium $(git -C chromium rev-parse --short HEAD)，WebRTC $(git -C webrtc rev-parse --short HEAD)，放在 $dest"
