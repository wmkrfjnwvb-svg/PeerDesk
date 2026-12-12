"""PeerDesk 内嵌的 Linux 窗口采集子进程。只往管道写固定尺寸 RGBA。"""
import os
import secrets
import select
import sys

from gi.repository import Gio, GLib

BUS = "org.freedesktop.portal.Desktop"
ROOT = "/org/freedesktop/portal/desktop"
V = GLib.Variant
WINDOW = 2


def field(props, name, signature):
    value = props.lookup_value(name, GLib.VariantType.new(signature))
    if value is None:
        raise ValueError(f"门户没有提供有效的 {name}")
    return value


def window_serial(streams):
    if streams.n_children() != 1:
        raise ValueError("必须只选一个窗口")
    props = streams.get_child_value(0).get_child_value(1)
    if field(props, "source_type", "u").unpack() != WINDOW:
        raise ValueError("拒绝非窗口画面")
    serial = field(props, "pipewire-serial", "t").unpack()
    if serial in (0, 2**64 - 1):
        raise ValueError("无效的 PipeWire 序列号")
    return serial


def token():
    return "p" + secrets.token_hex(16)


def request(proxy, method, signature, args, **options):
    # 先订阅后调用，避免错过快速响应。只认同一门户进程、同一请求路径的信号。
    conn = proxy.get_connection()
    sender = conn.get_unique_name()[1:].replace(".", "_")
    handle = token()
    path = f"{ROOT}/request/{sender}/{handle}"
    options["handle_token"] = V("s", handle)
    loop = GLib.MainLoop()
    replies = []

    def respond(_conn, _sender, _path, _interface, _signal, params):
        replies.append(params)
        loop.quit()

    watch = conn.signal_subscribe(proxy.get_name_owner(), "org.freedesktop.portal.Request",
                                  "Response", path, None, Gio.DBusSignalFlags.NONE, respond)
    try:
        reply = proxy.call_sync(method, V(signature, (*args, options)),
                                Gio.DBusCallFlags.NONE, 10000, None)
        if reply.unpack() != (path,):
            raise ValueError("门户请求标识不匹配")
        loop.run()
    finally:
        conn.signal_unsubscribe(watch)
    response, = replies
    if response.get_child_value(0).unpack() != 0:
        raise ValueError("已取消或拒绝共享")
    return response.get_child_value(1)


def select_window(proxy, authorize):
    # 门户崩溃时不保证发送 Session.Closed。名字改由另一个进程持有时也要重新授权。
    owner = proxy.get_name_owner()
    if not owner:
        raise ValueError("桌面门户不可用")
    proxy.connect("notify::g-name-owner", lambda *_: os._exit(0))
    result = request(proxy, "CreateSession", "(a{sv})", (), session_handle_token=V("s", token()))
    session = field(result, "session_handle", "s").unpack()
    proxy.get_connection().signal_subscribe(
        proxy.get_name_owner(), "org.freedesktop.portal.Session", "Closed", session,
        None, Gio.DBusSignalFlags.NONE, lambda *_: os._exit(0))
    request(proxy, "SelectSources", "(oa{sv})", (session,), types=V("u", WINDOW),
            multiple=V("b", False), cursor_mode=V("u", 1), persist_mode=V("u", 0))
    result = request(proxy, "Start", "(osa{sv})", (session, ""))
    serial = window_serial(field(result, "streams", "a(ua{sv})"))
    authorize()
    if proxy.get_name_owner() != owner:
        raise ValueError("桌面门户已更换，请重新选窗")
    reply, fds = proxy.call_with_unix_fd_list_sync(
        "OpenPipeWireRemote", V("(oa{sv})", (session, {})), Gio.DBusCallFlags.NONE,
        10000, None, None)
    fd = fds.get(reply.unpack()[0])
    if fd < 0:
        raise ValueError("门户没有提供有效的 PipeWire 连接")
    return fd, serial


def confirm(gtk, viewer):
    dialog = gtk.MessageDialog(title="PeerDesk", text="允许这台设备观看刚选的窗口？")
    dialog.format_secondary_text(
        f"请核对观看设备的完整证书指纹：\n{viewer}\n\n"
        "仅限本次连接。对方可以录制窗口内的内容，不能操作键鼠或访问文件。")
    dialog.add_button("取消", gtk.ResponseType.CANCEL)
    dialog.add_button("允许本次观看", gtk.ResponseType.ACCEPT)
    dialog.set_default_response(gtk.ResponseType.CANCEL)
    try:
        if dialog.run() != gtk.ResponseType.ACCEPT:
            raise ValueError("已取消本次观看")
    finally:
        dialog.destroy()


def show_stop(gtk, viewer):
    dialog = gtk.MessageDialog(title="PeerDesk · 单窗口共享", text="正在等待观看设备连接")
    dialog.format_secondary_text(f"仅观看 · {viewer[:12]}…{viewer[-12:]}\n关闭此窗口也会停止共享。")
    dialog.add_button("停止共享", gtk.ResponseType.CLOSE)
    # 退出进程同时断开门户连接和像素管道。不能等下一帧，窗口可能静止。
    dialog.connect("response", lambda *_: os._exit(0))
    dialog.connect("destroy", lambda *_: os._exit(0))
    dialog.connect("unmap", lambda *_: os._exit(0))
    dialog.show_all()
    if not dialog.get_mapped():
        raise ValueError("无法显示停止共享按钮")

    def connected(*_):
        if os.read(0, 1) != b"+":
            os._exit(1)
        dialog.set_property("text", "正在共享一个窗口")
        return GLib.SOURCE_REMOVE

    GLib.io_add_watch(0, GLib.PRIORITY_DEFAULT, GLib.IO_IN, connected)
    return dialog


def capture():
    if os.environ.get("XDG_SESSION_TYPE") != "wayland":
        raise ValueError("单窗口共享只支持 Wayland 会话")
    import gi
    gi.require_version("Gst", "1.0")
    gi.require_version("GstVideo", "1.0")
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gst, Gtk

    viewer = sys.stdin.readline().strip()
    if len(viewer) != 64 or not all(c in "0123456789abcdefABCDEF" for c in viewer):
        raise ValueError("缺少观看设备指纹")

    # 隔开插件的标准输出，避免任何日志进入像素管道。
    output = os.fdopen(os.dup(1), "wb", buffering=0)
    os.dup2(2, 1)
    Gst.init(None)
    # 父进程被终止时即使窗口静止也要释放门户。
    GLib.io_add_watch(0, GLib.PRIORITY_DEFAULT, GLib.IO_HUP, lambda *_: os._exit(0))
    proxy = Gio.DBusProxy.new_for_bus_sync(
        Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, None, BUS, ROOT,
        "org.freedesktop.portal.ScreenCast", None)
    version = proxy.get_cached_property("version")
    if version is None or version.unpack() < 6:
        raise ValueError("需要 ScreenCast v6 和带序列号的窗口源")
    fd, serial = select_window(proxy, lambda: confirm(Gtk, viewer))
    width, height = map(int, sys.argv[1:])
    pipeline = Gst.parse_launch(
        f'pipewiresrc fd={fd} target-object="{serial}" dont-reconnect=true ! '
        'videoconvert ! videoscale add-borders=true ! '
        f'video/x-raw,format=RGBA,width={width},height={height},pixel-aspect-ratio=1/1 ! '
        'appsink name=frames sync=false max-buffers=1 drop=true')
    # 保留对话框引用直至进程结束。主动隐藏同样会触发停止回调。
    _stop = show_stop(Gtk, viewer)
    forward_frames(pipeline, output, width, height)


def check_session(context, bus, end):
    while context.pending():
        context.iteration(False)
    if bus.pop_filtered(end):
        raise ValueError("窗口采集已中止")


def write_frame(output, check, pixels):
    # 管道只能放下一帧的一小部分。反压时仍要处理停止、撤权、父进程断开。
    remaining = memoryview(pixels)
    while remaining:
        check()
        try:
            count = os.write(output.fileno(), remaining)
        except BlockingIOError:
            select.select([], [output], [], 0.02)
            continue
        if not count:
            raise BrokenPipeError("像素管道已关闭")
        remaining = remaining[count:]


def forward_frames(pipeline, output, width, height):
    from gi.repository import Gst, GstVideo
    sink = pipeline.get_by_name("frames")
    bus = pipeline.get_bus()
    context = GLib.MainContext.default()
    size = width * height * 4

    def check():
        check_session(context, bus, Gst.MessageType.ERROR | Gst.MessageType.EOS)

    try:
        os.set_blocking(output.fileno(), False)
        if pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
            raise ValueError("无法启动窗口采集")
        while True:
            check()
            sample = sink.emit("try-pull-sample", Gst.SECOND // 10)
            if sample is None:
                continue
            buf = sample.get_buffer()
            check_layout(GstVideo.buffer_get_video_meta(buf), buf.get_size(), width, height)
            pixels = buf.extract_dup(0, size)
            if len(pixels) != size:
                raise ValueError("单窗口画面不完整")
            write_frame(output, check, pixels)
    finally:
        # 先令读取方收到 EOF，不能让 GStreamer 清理延误断开连接。
        output.close()
        pipeline.set_state(Gst.State.NULL)


def check_layout(meta, size, width, height):
    if size != width * height * 4 or (meta and (meta.offset[0] or meta.stride[0] != width * 4)):
        raise ValueError("无法确认窗口像素布局")


if __name__ == "__main__":
    try:
        capture()
    except (ValueError, GLib.Error, ImportError, OSError) as error:
        sys.exit(f"无法共享窗口：{error}")
