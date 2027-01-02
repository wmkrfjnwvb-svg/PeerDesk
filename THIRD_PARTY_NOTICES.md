# 第三方声明

PeerDesk 以 Apache-2.0 许可发布。下列代码改编自其他项目，按其许可证要求保留版权和许可声明。

## 设备示意图

客户端的设备插画位于 `crates/client/assets/devices/`，其中四张屏幕小图采用 [Unsplash 许可](https://unsplash.com/license)的风景照片。插画随客户端分发，运行时无需联网下载，不会采集远端桌面截图。

| 插画 | 照片来源 |
|---|---|
| laptop | https://images.unsplash.com/photo-1512273222628-4daea6e55abb |
| monitor | https://images.unsplash.com/photo-1519681393784-d120267933ba |
| studio | https://images.unsplash.com/photo-1493246507139-91e8fad9978e |
| office | https://images.unsplash.com/photo-1469474968028-56623f02e42e |

## Airhand

平台层（`crates/platform`）的系统胶水部分改编自 Airhand 的被控端代码：

| PeerDesk 文件 | 改编自 Airhand 的文件 |
|---|---|
| `crates/platform/src/x11.rs` | `client/src-tauri/src/host/x11.rs`、`client/src-tauri/src/host/capture/x11.rs`、`client/src-tauri/src/host/input/x11.rs` |
| `crates/platform/src/windows.rs` | `client/src-tauri/src/host/capture/dxgi.rs`、`client/src-tauri/src/host/input/windows.rs`、`client/src-tauri/src/host/mod.rs` |
| `crates/platform/src/macos.rs` | `client/src-tauri/src/host/sck.rs`、`client/src-tauri/src/host/macos.rs`、`client/src-tauri/src/host/capture/sck.rs`、`client/src-tauri/src/host/input/macos.rs` |

```text
MIT License

Copyright (c) 2026 sqlpxc

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Chromium（Windows 硬件编码的容错逻辑、硬件解码的 DXVA 数据结构）

媒体层（`crates/media`）和平台层里 Windows 硬件 H.264 编码的容错逻辑、D3D11/DXVA 硬件解码的数据层，移植自 Chromium（BSD-3-Clause，和 Apache-2.0 兼容）。
移植的是规则和数据（驱动问题清单的条目、各厂商的编码参数和尺寸限制、版本比较的语义、每个 DXVA 字段该填什么、slice 数据装进码流缓冲的方法），用 Rust 重写，没有拷贝 C++ 代码：

移植的 Chromium 版本：`b620a4358dba923494ff8ab332778726579c28ab`（2026-11-28）。以后对照 Chrome 对驱动问题清单和厂商怪癖的修改，从这个提交往后比；`gpu_quirks.rs` 里每个条目的 `id` 就是 `gpu_driver_bug_list.json` 里的 `id`。

| PeerDesk 文件 | 移植自 Chromium 的文件 | 内容 |
|---|---|---|
| `crates/media/src/gpu_quirks.rs` | `gpu/config/gpu_driver_bug_list.json`、`gpu/config/gpu_control_list.cc`、`gpu/config/gpu_util.cc` | Windows 上和视频编解码、Media Foundation、D3D11 视频处理、NV12 相关的条目，匹配规则（厂商、设备号、驱动和系统版本范围）和版本比较的语义，UMD 驱动版本的拆法 |
| `crates/media/src/gpu_quirks.rs` | `media/gpu/windows/media_foundation_video_encode_accelerator_win.cc`、`media/gpu/windows/mf_video_encoder_util.cc` | 按厂商选场景，各厂商的最小编码尺寸（NVIDIA 跳过受约束 Baseline 那一条没有采用，原因见 `gpu_quirks.rs` 的 `NOT_PORTED`），按 `MF_VIDEO_MAX_MB_PER_SEC` 算最大尺寸 |
| `crates/media/src/mf.rs` | 同上，另有 `media/base/win/mf_helpers.cc` | 用 `MFTEnum2` 和 `MFT_ENUM_ADAPTER_LUID`（blob）按显卡找编码器，厂商号 `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`，打开编码器时的检查 |
| `crates/platform/src/wingpu.rs` | `gpu/config/gpu_driver_bug_list.json` | 视频处理器做颜色转换和缩放的条目 |
| `crates/media/src/dxva_h264.rs` | `media/gpu/windows/d3d_h264_accelerator.cc`（Copyright 2016 The Chromium Authors） | `DXVA_PicParams_H264` 的逐字段填法、参考帧表、`DXVA_Qmatrix_H264` 的缩放矩阵选取 |
| `crates/media/src/dxva_h264.rs` | `media/gpu/windows/d3d_video_decoder_wrapper.cc`（Copyright 2023 The Chromium Authors） | `DXVA_Slice_H264_Short`、起始码、缓冲边界切开 slice 和 `wBadSliceChopping` |
| `crates/media/src/sps.rs` | （不是移植，思路来自 Chromium 对“编码器出的档次和请求的不一样”这类问题的处理） | 读 SPS 检查码流档次 |

```text
Copyright 2015 The Chromium Authors

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * Neither the name of Google LLC nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## libopus（声音编解码，编译进客户端）

来源：https://opus-codec.org/ ，经 Rust crate `opus` / `opusic-sys` 自带源码编译。许可证 BSD-3-Clause，原文如下：

```
Copyright 2001-2023 Xiph.Org, Skype Limited, Octasic,
                    Jean-Marc Valin, Timothy B. Terriberry,
                    CSIRO, Gregory Maxwell, Mark Borgerding,
                    Erik de Castro Lopo, Mozilla, Amazon

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

- Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

- Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

- Neither the name of Internet Society, IETF or IETF Trust, nor the
names of specific contributors, may be used to endorse or promote
products derived from this software without specific prior written
permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER
OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

Opus is subject to the royalty-free patent licenses which are
specified at:

Xiph.Org Foundation:
https://datatracker.ietf.org/ipr/1524/

Microsoft Corporation:
https://datatracker.ietf.org/ipr/1914/

Broadcom Corporation:
https://datatracker.ietf.org/ipr/1526/
```

## Phosphor Icons（界面图标）

来源：https://phosphoricons.com ，经 Rust crate `egui-phosphor`（MIT OR Apache-2.0）。客户端只带用到的图标（`crates/client/assets/fonts/phosphor-subset.ttf`，由 `scripts/build-fonts.py` 从原字体裁出）。图标字体许可证 MIT：

```
MIT License

Copyright (c) 2020 Phosphor Icons

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Inter、Noto Sans SC（思源黑体）、Noto Emoji、JetBrains Mono（界面和终端的字体，打进客户端）

客户端自带界面字体的子集（`crates/client/assets/fonts/`，由 `scripts/build-fonts.py` 生成），
都以 SIL Open Font License 1.1 授权。子集是修改版，仍以 OFL 1.1 授权；没有使用保留字体名
（Inter 没有保留名；思源黑体的保留名是 “Source”，我们的文件叫 Noto Sans SC）。

- Inter 4.0（拉丁字母，Regular、Medium、SemiBold；数字换成了等宽数字）
  来源：https://github.com/rsms/inter
  Copyright 2016 The Inter Project Authors
- Noto Sans CJK SC 2.004（中文 Regular：GB 2312 的全部汉字和符号）
  来源：https://github.com/notofonts/noto-cjk
  © 2014-2021 Adobe (http://www.adobe.com/).
- Noto Sans SC（中文 500、600 字重：只含界面文案里出现的字）
  来源：Google Fonts，经 npm 包 `@fontsource/noto-sans-sc` 5.3.1
  (c) 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font Name 'Source'.
- Noto Emoji（单色表情符号，来自 Rust crate `epaint_default_fonts` 0.32，未修改）
  来源：https://github.com/googlefonts/noto-emoji
  Copyright 2013 Google Inc. All Rights Reserved.
- JetBrains Mono 2.304（终端的等宽字体，Regular、Bold；字符全部保留，去掉了字形替换、定位表和微调指令，
  没有使用保留字体名：JetBrains Mono 没有声明保留名）
  来源：https://github.com/JetBrains/JetBrainsMono
  Copyright 2020 The JetBrains Mono Project Authors (https://github.com/JetBrains/JetBrainsMono)

许可证全文：

```
-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded,
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION & CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
```

## Microsoft MMSys 2024 带宽估计挑战赛数据（仓库自带的 24 通评测通话）

`crates/e2e/traces/ms-*.csv` 是从该挑战赛仓库自带的 `data/` 目录（24 通仿真评测通话，带真实带宽和丢包）中摘取的轨迹，
由 `scripts/ms-traces.py` 转换：只保留变化最多的 40 秒、只记变化时刻、百分数换成千分比、缺失值沿用上一步。
`crates/e2e/bench/ms144/worlds/*.world`（固定的对比基准）里内联的是同样的轨迹，许可相同。

- 来源：Microsoft，https://github.com/microsoft/RL4BandwidthEstimationChallenge （`data/` 目录）。
- 论文：Khairy et al., "ACM MMSys 2024 Bandwidth Estimation in Real Time Communications Challenge", arXiv:2403.06324。
- 许可：两种说法都照办。
  - 该仓库的 LICENSE 文件是 MIT，原文见下。
  - 仓库 README 写明仓库里的文档和其他内容按 Creative Commons Attribution 4.0 授权（https://creativecommons.org/licenses/by/4.0/）。

```
MIT License

Copyright (c) Microsoft Corporation.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE
```

## Microsoft MMSys 2024 带宽估计挑战赛 Azure 仿真数据摘录

`crates/e2e/traces/mmsys24/` 来自 Microsoft，ACM MMSys 2024 Bandwidth Estimation Challenge，
[项目仓库](https://github.com/microsoft/RL4BandwidthEstimationChallenge)、
[Azure 仿真数据](https://dnschallengepublic.blob.core.windows.net/bwechallenge-2023/emulated_dataset/)。
引用 Khairy et al., [arXiv:2403.06324](https://arxiv.org/abs/2403.06324)。

数据按 [Creative Commons Attribution 4.0 International](https://creativecommons.org/licenses/by/4.0/) 授权，
由挑战赛作者于 2026-12-01 确认。PeerDesk 仅摘取成对的容量与丢包率，去掉共同缺失的尾部，
按名义 60 ms 步长截窗，将数值取整至 bps 和千分比，只记录变化时刻。场景分类与组合由 PeerDesk 生成。
默认 75 个代表窗口与 dev、holdout 下的压缩表使用相同授权。dev 提供每通开发样本的一个派生窗口；
holdout 是 1,982 通留出通话的同样派生窗口（2027-01-02 用 `scripts/pack_mmsys.py`、`scripts/pack_mmsys_holdout.py`
从 Azure 仿真数据原包生成，修改内容同上），只当验证集（`crates/e2e/traces/SPLIT.md`）。
`crates/e2e/bench/mmsys-startup/` 中的世界文件使用上述派生数据的开头 10 秒，仿真条件、场景与观测结果由 PeerDesk 生成。
此处不含原始压缩文件或 testbed 数据。代码许可证不改变上述数据的许可。

## UCC 4G LTE 数据集（仓库自带的 135 条吞吐轨迹）

`crates/e2e/traces/ucc-4g/*.csv` 摘自 University College Cork 的 4G LTE 数据集，由 `scripts/ucc4g-traces.py` 转换。

- 来源：Darijo Raca、Jason J. Quinlan、Ahmed H. Zahran、Cormac J. Sreenan，“Beyond Throughput: a 4G LTE Dataset with Channel and Context Metrics”，
  ACM MMSys 2018（doi:10.1145/3204949.3208123）；数据在 Zenodo，doi:10.5281/zenodo.1219679。
- 许可：Creative Commons Attribution 4.0 International（CC BY 4.0，https://creativecommons.org/licenses/by/4.0/）。
  Zenodo 记录的许可字段是 `cc-by-4.0`（2026-11-28 核对）。
- **已修改**：
  - 五种移动场景各取两条，每条只留前 600 秒；
  - 只留每秒的下行、上行吞吐；
  - 去掉经纬度、服务小区的位置和距离、小区号、运营商、速度和信号各列；
  - 同一秒重复的行去掉。
- 2027-01-02：其余 109 条也转入（数据集的 135 条全部在仓库里），整段保留、不截 600 秒，只留同样的三列；
  文件名是移动场景加测量开始时刻（`ucc4g-<场景>-<日期>-<时分秒>.csv`），运营商字母不写。原 26 条不变。
  原始压缩包 `LTE_Dataset.zip`（md5 27da16b90a94ded3511bad9682f2e166）来自上面的 Zenodo 记录，不进仓库。

## Starlink 单向延迟数据集（仓库自带的 3 次测量）

`crates/e2e/traces/starlink/*.csv` 摘自 Karlstad 大学的 Starlink 单向延迟数据集，由 `scripts/starlink-traces.py` 转换。
合成的 Starlink 类型（`crates/e2e/src/nettype.rs`）的参数也是用同一个脚本从这份数据算的。

- 来源：Johan Garcia、Simon Sundberg、Anna Brunstrom，“A Detailed Characterization of Starlink One-way Delay”，ACM LEONET 2025
  （doi:10.1145/3748749.3749090）；数据在 Zenodo，doi:10.5281/zenodo.16275284。
- 许可：Creative Commons Attribution 4.0 International（CC BY 4.0，https://creativecommons.org/licenses/by/4.0/）。
  Zenodo 记录的许可字段是 `cc-by-4.0`（2026-11-28 核对），记录和数据集的 README 没有另外的限制。
- **已修改**：只取三次测量（2025-04-11 15:16:16、04-15 18:56:16、04-20 18:46:16），下行、上行各一个文件；
  按 60 ms 一格取单向延迟的中位，没有包的格沿用上一格。

## Lumos5G 1.0（仓库自带的 5G 毫米波下行吞吐）

`docs/research/data/lumos5g/lumos5g-v1.0-no-location.csv.xz`（产品负责人下载、主会话去掉位置列）和由它转换的
`crates/e2e/traces/lumos5g/*.csv`（`scripts/lumos5g-traces.py`）。

- 来源：Arvind Narayanan、Eman Ramadan、Rishabh Mehta 等，“Lumos5G: Mapping and Predicting Commercial mmWave 5G Throughput”，
  ACM IMC 2020（doi:10.1145/3419394.3423629），数据集 Lumos5G 1.0。
- 许可：Creative Commons Attribution 4.0 International（CC BY 4.0，https://creativecommons.org/licenses/by/4.0/），原文见那个目录下的 `LICENSE`。
- **已修改**：
  - 去掉了位置列（latitude、longitude、compassDirection）；
  - 转成仿真轨迹：步行、开车各取最长的 4 次测量（步行前 600 秒），只留每秒的下行吞吐和是否在 5G。
  - 2027-01-02：其余 110 次测量整段转出，同样三列。
- 官方压缩包链接（项目负责人提供，https://networking.umn.edu/lumos5g 页面上的下载链接，2027-01-02 取用核对）：https://drive.google.com/file/d/1spFuxOe5VFyWOHdeJsBeHPHbHiGidw22/view

## 5Gophers 1.0（仓库自带的 5G 吞吐和毫米波延迟）

`docs/research/data/5gophers/5gophers-v1.0.tar.xz`（产品负责人下载，原样打包）和由它转换的
`crates/e2e/traces/5gophers/*.csv`（`scripts/5gophers-traces.py`）。

- 来源：Arvind Narayanan、Eman Ramadan、Jason Carpenter、Qingxu Liu、Yu Liu、Feng Qian、Zhi-Li Zhang，
  “A First Look at Commercial 5G Performance on Smartphones”，The Web Conference（WWW'20），2020
  （doi:10.1145/3366423.3380169），数据集 5Gophers 1.0。
- 许可：Creative Commons Attribution 4.0 International（CC BY 4.0，https://creativecommons.org/licenses/by/4.0/），原文见那个目录下的 `LICENSE`。
- **已修改**：转成仿真轨迹：三家运营商开车的两条拆成每家一个文件、只留每秒的下行吞吐；步行的一条只留每秒的下行吞吐、
  是否在 5G、是否切换；毫米波 ping 只取 5G 到第一跳的 10 条，只留每个探测的往返。
  2027-01-02：其余时间序列也转出（静止吞吐 120 次、ping 24 条、视距 94 次、遮挡 2 次、朝向 18 次、距离 60 次），
  只留每秒吞吐或每个探测的往返；遮挡两条另留在不在 5G、切换、遮挡物。
- 官方压缩包链接（项目负责人提供，https://networking.umn.edu/5gophers 页面上的下载链接，2027-01-02 取用核对）：https://drive.google.com/file/d/1lmyDBMJEK9aCGcbd9CxHyDu4hxvyLyif/view

## Sunway 大学马来西亚蜂窝数据（两份）

`crates/e2e/traces/sunway/`：上行吞吐轨迹由第一份转换（已修改：按秒平均、去掉位置和小区信息），`upstream/` 是两份数据的原样压缩包。两份均为 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。

- Kabeer, Nuriftitah, Nordin (2026), “Multi-Operator Dataset for Throughput Prediction Across Diverse Mobility Modes”, Mendeley Data, V1, doi:10.17632/8vvn3k3hmz.1
- Kabeer, Nordin, Behjati (2026), “An Urban Multi-Operator QoE-Aware Dataset for Cellular Networks in Dense Environments”, Mendeley Data, V2, doi:10.17632/dx5xyyfz2y.2

## cros-codecs、cros-libva（Linux 硬件编解码、Windows 硬解的解析器，编译进客户端）

来源：https://github.com/chromeos/cros-codecs 、https://github.com/chromeos/cros-libva 。许可证 BSD-3-Clause，原文如下。
cros-codecs 版本 0.0.6（crates.io），对应上游提交 `7a4211c57ac2e791412f40df2c22fd2cf81104f6`；
Linux 带 `vaapi` 特性（硬件编解码），Windows 不带任何特性，只用 `codec::h264` 的解析器和 DPB；macOS、手机不依赖它。

```
Copyright 2022 The ChromiumOS Authors

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software without
   specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

`crates/media/src/h264_dec.rs`（H.264 解码状态机，Windows 硬件解码用）的解码流程改编自 cros-codecs 0.0.6 的
`src/decoder/stateless/h264.rs`（Copyright 2023 The ChromiumOS Authors，BSD-3-Clause，原文见上）；解析器和 DPB 直接用它的 `codec::h264`。
`crates/media/testdata/h264/` 里的两个 H.264 测试码流（`64x64-I-P-B-P-high.h264`、`64x64-I-P-B-P.h264`）拷自 cros-codecs 0.0.6 的
`src/codec/h264/test_data/`（Copyright 2022 The ChromiumOS Authors，BSD-3-Clause，原文见上），只用在测试里。

## libva 头文件（编译 Linux 硬件编解码时用）

来源：https://github.com/intel/libva 2.20.0，放在 `third_party/libva/include`，未修改。MIT 许可，原文如下（各文件开头也有）：

```
Copyright (c) 2007-2009 Intel Corporation. All Rights Reserved.

Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sub license, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice (including the
next paragraph) shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NON-INFRINGEMENT.
IN NO EVENT SHALL INTEL AND/OR ITS SUPPLIERS BE LIABLE FOR
ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT,
TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE
SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
/
```

## 系统托盘（关闭退到托盘，编进客户端）

这些是依赖库，没有拷贝它们的代码。按各自许可证随二进制发布，这里写明来源和许可：

| 库 | 用在 | 许可证 | 版权 |
|---|---|---|---|
| `tray-icon` 0.24 及其依赖 `muda` 0.19 | Windows、macOS 的托盘（菜单栏）图标和右键菜单 | MIT OR Apache-2.0（我们按 MIT 使用） | Copyright (c) 2022-2022 Tauri Programme within The Commons Conservancy |
| `ksni` 0.3 | Linux 的托盘图标（StatusNotifierItem，纯 Rust 的 D-Bus） | Unlicense（公有领域） | 无 |

Linux 不用 `tray-icon`，所以不依赖 GTK3 和 libayatana-appindicator（LGPL 系统库）：`ksni` 不需要任何系统库，
运行时只要桌面有 StatusNotifierWatcher（KDE、XFCE、Cinnamon、MATE 自带；GNOME 要 AppIndicator 扩展）。
`Cargo.lock` 里会出现 `tray-icon` 在 Linux 上的可选依赖（gtk、libappindicator 等，MIT）和 `dirs-sys` 用到的 `option-ext`（MPL-2.0），
它们只在 `tray-icon` 的 Linux 实现里用到，我们的构建不编译、不分发。

`tray-icon` 的 MIT 许可证原文：

```
MIT License

Copyright (c) 2022-2022 Tauri Programme within The Commons Conservancy

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Implib.so（只借思路，没有拷贝代码）

`crates/media/src/vadl.rs` 用“转发桩 + `dlopen`/`dlsym` 填槽”的办法让 libva、libgbm 在运行时才加载，思路来自
[Implib.so](https://github.com/yugr/Implib.so)（MIT）。桩的汇编和加载代码是本仓库自己写的，没有使用它的代码，所以不需要附带它的许可证文本；
在这里写明出处。

## 网络仿真的独立实测数据

全部外部数据的来源和许可总表见 `docs/DATASETS.md` 和 `crates/e2e/traces/SOURCES.csv`。

`crates/e2e/traces/measurements/` 收录 7 个来源的实测摘录。[来源、作者、原始链接及变更说明](crates/e2e/traces/measurements/README.md#署名与许可)和[逐表许可](crates/e2e/traces/measurements/catalog.csv)须随数据保留。
其中 [LENS 派生数据](crates/e2e/traces/measurements/data/by-sa/NOTICE.md) 按 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) 单独分发。另六组按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 提供。项目 Apache-2.0 许可不替代原数据许可。

## vt100（手机端远程终端）

移动端使用 [vt100 0.16.2](https://github.com/doy/vt100-rust) 解析终端输出，并向界面提供字符网格与光标位置。

```text
The MIT License (MIT)

Copyright (c) 2016 Jesse Luehrs

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
