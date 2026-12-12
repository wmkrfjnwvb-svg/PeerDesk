"""仅供离线测量的本机 OpenH264 2.6.0 适配。仅编码可信图片，禁止输入外部码流。"""
import ctypes as c
from contextlib import contextmanager
from functools import cache
import platform
import re

import numpy as np


def check_size(h, w):
    if (min(h, w) < 16 or h % 2 or w % 2 or max(w, h) > 4096 or w * h > 3840 * 2160):
        raise ValueError("需要 16..4096 的偶数尺寸，面积不超过 3840×2160")


def planes(rgb):
    """crates/media/src/color.rs 的 BT.601 有限范围、整块 2×2 色度平均。"""
    h, w = rgb.shape[:2]
    check_size(h, w)
    if rgb.shape != (h, w, 3) or rgb.dtype != np.uint8:
        raise ValueError("需要 RGB8")
    sums = rgb.reshape(h // 2, 2, w // 2, 2, 3).sum(axis=(1, 3), dtype=np.int32)
    y = (rgb @ np.array([66, 129, 25], np.int32) >> 8) + 16
    u = (sums @ np.array([-38, -74, 112], np.int32) >> 10) + 128
    v = (sums @ np.array([112, -94, -18], np.int32) >> 10) + 128
    return tuple(np.ascontiguousarray(x, dtype=np.uint8) for x in (y, u, v))


def display(frame):
    """crates/core/src/frame.rs 的 nv12_to_rgb，U/V 已分开。"""
    y, u, v = frame
    base = 298 * (y.astype(np.int32) - 16) + 128
    d, e = (p.astype(np.int32).repeat(2, axis=0).repeat(2, axis=1) - 128 for p in (u, v))
    rgb = np.stack((base + 409*e, base - 100*d - 208*e, base + 516*d), axis=2)
    return (rgb >> 8).clip(0, 255).astype(np.uint8)


# 仅声明 Wels 2.6.0 的 C 接口中需要的字段。未使用的配置保留 GetDefaultParams 返回值。
I, P, F = c.c_int, c.c_void_p, c.c_float


class Spatial(c.Structure):
    _fields_ = [("w", I), ("h", I), ("fps", F), ("bps", I), ("peak", I),
                ("profile", I), ("level", I), ("qp", I), ("rest", c.c_byte * 168)]


class Params(c.Structure):
    _fields_ = [("usage", I), ("w", I), ("h", I), ("bps", I), ("rc", I), ("fps", F),
                ("temporal", I), ("spatial", I), ("layers", Spatial * 4),
                ("complexity", I), ("intra", I), ("refs", I), ("strategy", I),
                ("flags", c.c_byte * 4), ("padding", I), ("entropy", I),
                ("skip", c.c_bool), ("peak", I), ("max_qp", I), ("min_qp", I),
                ("nal_ltr_threads_filters", c.c_byte * 32), ("denoise", c.c_bool),
                ("background", c.c_bool), ("adaptive", c.c_bool), ("rest", c.c_byte * 128)]


class Picture(c.Structure):
    _fields_ = [("format", I), ("stride", I * 4), ("data", P * 4),
                ("w", I), ("h", I), ("timestamp", c.c_int64), ("psnr", c.c_bool * 3)]


class Layer(c.Structure):
    _fields_ = [("ids", I), ("frame_type", I), ("layer", I), ("sequence", I),
                ("count", I), ("lengths", c.POINTER(I)), ("data", P), ("psnr", F * 3)]


class Bitstream(c.Structure):
    _fields_ = [("count", I), ("layers", Layer * 128), ("frame_type", I),
                ("size", I), ("timestamp", c.c_int64)]


class Buffer(c.Structure):
    _fields_ = [("ready", I), ("timestamps", c.c_uint64 * 2), ("w", I), ("h", I),
                ("format", I), ("stride", I * 2), ("data", P * 3)]


class Encoder(c.Structure):
    _fields_ = [("base", P), ("init", c.CFUNCTYPE(I, P, P)),
                ("defaults", c.CFUNCTYPE(I, P, P)), ("stop", c.CFUNCTYPE(I, P)),
                ("encode", c.CFUNCTYPE(I, P, P, P))]


class Decoder(c.Structure):
    _fields_ = [("init", c.CFUNCTYPE(c.c_long, P, P)), ("stop", c.CFUNCTYPE(c.c_long, P)),
                ("legacy", P), ("decode", c.CFUNCTYPE(I, P, P, I, P, P)),
                ("delayed", P), ("flush", c.CFUNCTYPE(I, P, P, P))]


@cache
def library():
    if (platform.system(), platform.machine(), c.sizeof(P)) != ("Linux", "x86_64", 8):
        raise RuntimeError("仅支持 Linux x86_64")
    lib = c.CDLL("libopenh264.so.8")
    version = (c.c_uint * 4)()
    lib.WelsGetCodecVersionEx.restype = None
    lib.WelsGetCodecVersionEx(c.byref(version))
    if version[:3] != [2, 6, 0] or Params.adaptive.offset != 910 or c.sizeof(Layer) != 56:
        raise RuntimeError("仅支持已核对的 OpenH264 2.6.0 ABI")
    lib.WelsDestroySVCEncoder.restype = lib.WelsDestroyDecoder.restype = None
    return lib


def check(status):
    if status:
        raise RuntimeError(f"OpenH264 返回 {status}")


@contextmanager
def opened(kind):
    lib = library()
    handle = P()
    create, destroy = ((lib.WelsCreateSVCEncoder, lib.WelsDestroySVCEncoder)
                       if kind is Encoder else (lib.WelsCreateDecoder, lib.WelsDestroyDecoder))
    check(create(c.byref(handle)))
    try:
        api = c.cast(handle, c.POINTER(c.POINTER(kind))).contents.contents
        yield handle, api
    finally:
        destroy(handle)


def encode(frame, profile, qp):
    """单幅启动，无码控。返回本机 SPS、PPS 与单片 IDR。"""
    if profile not in (66, 77) or qp not in (25, 24, 20, 12):
        raise ValueError("不支持的档次或 QP")
    h, w = frame[0].shape
    sizes = [(h, w), (h // 2, w // 2), (h // 2, w // 2)]
    check_size(h, w)
    if (len(frame) != 3 or any(p.shape != shape or not p.flags.c_contiguous or p.dtype != np.uint8
                for p, shape in zip(frame, sizes))):
        raise ValueError("I420 平面不符")
    params = Params()
    with opened(Encoder) as (handle, api):
        check(api.defaults(handle, c.byref(params)))
        layer = params.layers[0]
        params.w = layer.w = w
        params.h = layer.h = h
        params.fps = layer.fps = 30
        params.bps = layer.bps = layer.peak = 20_000_000
        params.usage, params.rc, params.min_qp = 1, -1, 12
        params.skip = params.background = params.adaptive = False
        params.entropy = int(profile == 77)
        layer.profile, layer.level, layer.qp = profile, 52, qp
        check(api.init(handle, c.byref(params)))
        picture = Picture(23, (I * 4)(w, w // 2, w // 2), (P * 4)(*(p.ctypes.data for p in frame)), w, h)
        output = Bitstream()
        check(api.encode(handle, c.byref(picture), c.byref(output)))
        data = bitstream(output)
        check(api.stop(handle))
    check_layout(data, profile)
    return data


def bitstream(output):
    if not 1 <= output.count <= 3 or output.frame_type != 1:
        raise ValueError("没有独立 IDR")
    chunks = []
    for item in output.layers[:output.count]:
        if not 1 <= item.count <= 3 or not item.data or not item.lengths:
            raise ValueError("NAL 数量或缓冲无效")
        size = sum(item.lengths[:item.count])
        if not 0 < size <= 8 * 1024**2:
            raise ValueError("码流长度无效")
        chunks.append(c.string_at(item.data, size))
    return b"".join(chunks)


def check_layout(data, profile):
    # 本机首张图的 PPS、SPS 编号均为 0，后接 entropy_coding_mode_flag。
    nals = re.split(b"\x00\x00\x00?\x01", data)
    if (len(nals) != 4 or nals[0] or any(len(n) < 2 for n in nals[1:])
            or [n[0] & 31 for n in nals[1:]] != [7, 8, 5] or nals[1][1] != profile
            or nals[2][1] >> 5 != (7 if profile == 77 else 6)):
        raise ValueError("首图布局、档次或 PPS 熵编码标志不符")


def decode(data, size):
    """独立回解本进程刚生成的单帧，Main 可能需要排空重排序队列。"""
    h, w = size
    check_size(h, w)
    param = c.create_string_buffer(128)
    param[12] = b"\xff"  # SDecodingParam.uiTargetDqLayer
    with opened(Decoder) as (handle, api):
        check(api.init(handle, c.byref(param)))
        pointers, info = (P * 3)(), Buffer()
        check(api.decode(handle, data, len(data), pointers, c.byref(info)))
        if not info.ready:
            check(api.flush(handle, pointers, c.byref(info)))
        if info.ready != 1 or (info.h, info.w) != size or info.format != 23:
            raise ValueError("实际解码尺寸或格式不符")
        result = []
        for i, ptr in enumerate(pointers):
            stride = info.stride[min(i, 1)]
            rows, cols = (h, w) if i == 0 else (h // 2, w // 2)
            if not ptr or not cols <= stride <= 8192:
                raise ValueError("解码平面无效")
            plane = np.ctypeslib.as_array((c.c_uint8 * (rows * stride)).from_address(ptr))
            result.append(plane.reshape(rows, stride)[:, :cols].copy())
        check(api.stop(handle))
        return tuple(result)
