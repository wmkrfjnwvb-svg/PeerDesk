# Chrome、WebRTC 参考源码：去哪儿看什么（2026-11-29）

产品负责人定：采集、编解码、硬件编解码适配拿不准时先看 Chrome 怎么做，Windows、macOS、Linux 都要看，Linux 包括 Intel 和 AMD。
拉源码：`scripts/fetch-chromium-ref.sh <仓库外的目录>`，只读。许可证是 BSD-3，借用代码时要在 `THIRD_PARTY_NOTICES.md` 里注明。

| 问题 | 看哪里 |
|---|---|
| Windows 硬件编码（Media Foundation，Quick Sync、AMD、NVIDIA） | Chromium `media/gpu/windows/media_foundation_video_encode_accelerator_win.cc`、`mf_video_encoder_util.cc`、`mf_video_encoder_shared_state.cc`；D3D12 编码 `d3d12_video_encode_*` |
| Windows 硬件解码 | Chromium `media/gpu/windows/d3d11_video_decoder*`、`d3d11_texture_*` |
| macOS 编解码 | Chromium `media/gpu/mac/video_toolbox_*`、`vt_video_encode_accelerator_mac.mm` |
| Linux 硬件编解码（Intel iHD、i965，AMD radeonsi） | Chromium `media/gpu/vaapi/`（`vaapi_wrapper.cc` 里有驱动识别和各家的特殊处理） |
| 各家驱动的已知问题 | Chromium `gpu/config/gpu_driver_bug_list.json`、`software_rendering_list.json` |
| 屏幕采集 | WebRTC `modules/desktop_capture/win`（DXGI、WGC）、`mac`、`linux`（X11、PipeWire）；Chrome 选哪个：Chromium `content/browser/media/capture/` |
| WebRTC 的 H.264 封装 | WebRTC `modules/video_coding/codecs/h264` |

逐项对照的结论：`chrome-windows.md`、`chrome-mac.md`、`chrome-linux.md`。

## Chrome 远程桌面（remoting/）

和我们同一个场景，比通用 WebRTC 更直接可抄。读过的结论见 `chrome-remote-desktop.md`。
