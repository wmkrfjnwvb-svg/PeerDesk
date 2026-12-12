"""只用内存里的 D-Bus 消息，不连接桌面。"""
import unittest

from gi.repository import GLib
from portal import window_serial


def stream(kind=2, serial=901):
    props = {}
    if kind is not None:
        props["source_type"] = GLib.Variant("u", kind)
    if serial is not None:
        props["pipewire-serial"] = GLib.Variant("t", serial)
    return 7, props


class PortalTest(unittest.TestCase):
    def test_window_only(self):
        result = GLib.Variant("a(ua{sv})", [stream(serial=2**40)])
        self.assertEqual(window_serial(result), 2**40)

    def test_refuse(self):
        for streams in ([], [stream(), stream()], [stream(1)], [stream(3)],
                        [stream(4)], [stream(None)], [stream(serial=None)],
                        [stream(serial=0)], [stream(serial=2**64 - 1)]):
            with self.subTest(streams=streams), self.assertRaises(ValueError):
                window_serial(GLib.Variant("a(ua{sv})", streams))

    def test_wrong_type(self):
        node, props = stream()
        props["source_type"] = GLib.Variant("i", 2)
        with self.assertRaises(ValueError):
            window_serial(GLib.Variant("a(ua{sv})", [(node, props)]))

    def test_single_window_request_no_restore_and_no_remote_on_bad_source(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        proxy = Mock()
        session = GLib.Variant("a{sv}", {"session_handle": GLib.Variant("s", "/session")})
        for kind in (1, 2):
            streams = GLib.Variant("a(ua{sv})", [stream(kind)])
            result = GLib.Variant("a{sv}", {"streams": streams})
            with patch("portal.request", side_effect=[session, None, result]) as call:
                authorize = Mock()
                if kind == 1:
                    with self.assertRaises(ValueError):
                        select_window(proxy, authorize)
                    authorize.assert_not_called()
                    proxy.call_with_unix_fd_list_sync.assert_not_called()
                else:
                    fds = Mock()
                    fds.get.return_value = 0
                    proxy.call_with_unix_fd_list_sync.return_value = GLib.Variant("(h)", (0,)), fds
                    self.assertEqual(select_window(proxy, authorize), (0, 901))
                    authorize.assert_called_once_with()
                select = call.call_args_list[1]
                self.assertEqual(select.args[1], "SelectSources")
                self.assertEqual({k: v.unpack() for k, v in select.kwargs.items()},
                                 dict(types=2, multiple=False, cursor_mode=1, persist_mode=0))

    def test_reject_padding_and_truncation(self):
        from types import SimpleNamespace
        from portal import check_layout

        check_layout(None, 48, 3, 4)
        check_layout(SimpleNamespace(offset=[0], stride=[12]), 48, 3, 4)
        for offset, stride, size in [(0, 8, 7), (0, 8, 9), (0, 12, 8), (1, 8, 8)]:
            with self.assertRaises(ValueError):
                check_layout(SimpleNamespace(offset=[offset], stride=[stride]), size, 2, 1)

    def test_cancel_unsubscribes_and_aborts(self):
        from unittest.mock import Mock
        from portal import request

        proxy = Mock()
        conn = proxy.get_connection.return_value
        conn.get_unique_name.return_value = ":1.7"

        def invoke(_method, args, *_):
            token = args.unpack()[0]["handle_token"]
            path = "/org/freedesktop/portal/desktop/request/1_7/" + token
            watch = conn.signal_subscribe.call_args.args
            self.assertEqual(watch[3], path)
            GLib.idle_add(watch[-1], None, None, None, None, None,
                          GLib.Variant("(ua{sv})", (1, {})))
            return GLib.Variant("(o)", (path,))

        proxy.call_sync.side_effect = invoke
        with self.assertRaisesRegex(ValueError, "取消"):
            request(proxy, "CreateSession", "(a{sv})", ())
        conn.signal_unsubscribe.assert_called_once_with(conn.signal_subscribe.return_value)

    def test_confirm_after_selection_requires_explicit_accept(self):
        from unittest.mock import Mock
        from portal import confirm

        gtk = Mock()
        dialog = gtk.MessageDialog.return_value
        viewer = "f1" * 32
        for response in (gtk.ResponseType.CANCEL, gtk.ResponseType.DELETE_EVENT,
                         gtk.ResponseType.NONE):
            dialog.run.return_value = response
            with self.assertRaises(ValueError):
                confirm(gtk, viewer)
        dialog.run.return_value = gtk.ResponseType.ACCEPT
        confirm(gtk, viewer)
        dialog.set_default_response.assert_called_with(gtk.ResponseType.CANCEL)
        self.assertIn(viewer, dialog.format_secondary_text.call_args.args[0])
        self.assertEqual(dialog.destroy.call_count, 4)

    def test_cancel_after_valid_selection_does_not_open_pipewire(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        proxy = Mock()
        session = GLib.Variant("a{sv}", {"session_handle": GLib.Variant("s", "/session")})
        streams = GLib.Variant("a(ua{sv})", [stream()])
        result = GLib.Variant("a{sv}", {"streams": streams})
        with patch("portal.request", side_effect=[session, None, result]):
            with self.assertRaisesRegex(ValueError, "拒绝"):
                select_window(proxy, Mock(side_effect=ValueError("拒绝")))
        proxy.call_with_unix_fd_list_sync.assert_not_called()

    def test_stop_must_be_visible_and_closes_on_button_or_window_close(self):
        from unittest.mock import Mock, patch
        from portal import show_stop

        gtk = Mock()
        dialog = gtk.MessageDialog.return_value
        dialog.get_mapped.return_value = False
        with self.assertRaises(ValueError):
            show_stop(gtk, "f" * 64)
        dialog.get_mapped.return_value = True
        with patch("portal.GLib.io_add_watch") as watch, patch("portal.os._exit") as exit_now:
            show_stop(gtk, "f" * 32 + "a" * 32)
            self.assertIn("ffffffffffff…aaaaaaaaaaaa", dialog.format_secondary_text.call_args.args[0])
            self.assertEqual(watch.call_args.args[0], 0)
            dialog.set_property.assert_not_called()
            with patch("portal.os.read", return_value=b"") as read:
                exit_now.side_effect = SystemExit
                with self.assertRaises(SystemExit):
                    watch.call_args.args[-1]()
                read.assert_called_once_with(0, 1)
                exit_now.assert_called_once_with(1)
                exit_now.reset_mock(side_effect=True)
            with patch("portal.os.read", return_value=b"+"):
                watch.call_args.args[-1]()
            dialog.set_property.assert_called_once_with("text", "正在共享一个窗口")
            callbacks = dict(c.args for c in dialog.connect.call_args_list)
            for event in ("response", "destroy", "unmap"):
                callbacks[event]()
                exit_now.assert_called_once_with(0)
                exit_now.reset_mock()

    def test_missing_portal_owner_cannot_create_a_session(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        proxy = Mock()
        proxy.get_name_owner.return_value = None
        with patch("portal.request", side_effect=AssertionError("不能向未知门户请求授权")) as call:
            with self.assertRaisesRegex(ValueError, "门户"):
                select_window(proxy, Mock())
            call.assert_not_called()

    def test_portal_replacement_during_confirmation_ends_the_session(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        proxy = Mock()
        proxy.get_name_owner.return_value = ":1.7"
        session = GLib.Variant("a{sv}", {"session_handle": GLib.Variant("s", "/session")})
        streams = GLib.Variant("a(ua{sv})", [stream()])
        result = GLib.Variant("a{sv}", {"streams": streams})

        def replaced():
            proxy.get_name_owner.return_value = ":1.8"
            proxy.connect.assert_called_once()
            signal, callback = proxy.connect.call_args.args
            self.assertEqual(signal, "notify::g-name-owner")
            callback(proxy, None)

        with patch("portal.request", side_effect=[session, None, result]), \
                patch("portal.os._exit", side_effect=SystemExit) as abort:
            with self.assertRaises(SystemExit):
                select_window(proxy, replaced)
            abort.assert_called_once_with(0)
        proxy.call_with_unix_fd_list_sync.assert_not_called()
        # 即使通知尚未分发，也不能沿用上个门户的选择。
        proxy.get_name_owner.return_value = ":1.7"
        with patch("portal.request", side_effect=[session, None, result]):
            def change_owner():
                proxy.get_name_owner.return_value = ":1.8"

            with self.assertRaisesRegex(ValueError, "重新选窗"):
                select_window(proxy, change_owner)
        proxy.call_with_unix_fd_list_sync.assert_not_called()

    def test_stop_while_pixel_pipe_full_precedes_any_new_frame(self):
        # 管道填满之后不消费像素。定时清空只为使有阻塞缺陷的版本也能返回。
        import os
        import threading
        from types import SimpleNamespace
        from unittest.mock import Mock, patch
        import gi.repository
        from portal import forward_frames

        reader, writer = os.pipe()
        self.addCleanup(os.close, reader)
        output = os.fdopen(writer, "wb", buffering=0)
        self.addCleanup(output.close)
        os.set_blocking(writer, False)
        with self.assertRaises(BlockingIOError):
            while True:
                os.write(writer, bytes(4096))
        os.set_blocking(writer, True)
        drained = threading.Event()

        def rescue():
            drained.set()
            os.read(reader, 4096)

        timer = threading.Timer(3, rescue)
        state = SimpleNamespace(PLAYING=1, NULL=0)
        gst = SimpleNamespace(State=state, StateChangeReturn=SimpleNamespace(FAILURE=-1),
                              MessageType=SimpleNamespace(ERROR=1, EOS=2), SECOND=10**9)
        video = Mock()
        video.buffer_get_video_meta.return_value = None
        pipeline = Mock()
        pipeline.get_bus.return_value.pop_filtered.return_value = None
        sample = pipeline.get_by_name.return_value.emit.return_value
        buf = sample.get_buffer.return_value
        buf.get_size.return_value = 4
        buf.extract_dup.return_value = b"RGBA"
        context = Mock()
        context.pending.side_effect = [False, False, True]
        context.iteration.side_effect = InterruptedError("停止共享")
        timer.start()
        try:
            with patch.dict(gi.repository.__dict__, Gst=gst, GstVideo=video), \
                    patch("portal.GLib.MainContext.default", return_value=context):
                with self.assertRaisesRegex(InterruptedError, "停止共享"):
                    forward_frames(pipeline, output, 1, 1)
            self.assertFalse(drained.is_set(), "停止不应该依赖观看方继续读取")
            context.iteration.assert_called_once_with(False)
            buf.extract_dup.assert_called_once_with(0, 4)
            self.assertEqual(pipeline.get_by_name.return_value.emit.call_count, 1)
            pipeline.set_state.assert_called_with(state.NULL)
            self.assertTrue(output.closed)
        finally:
            timer.cancel()
            timer.join()

    def test_short_writes_do_not_repeat_pixels_and_parent_loss_stops_output(self):
        import os
        from unittest.mock import Mock, patch
        from portal import write_frame

        reader, writer = os.pipe()
        os.set_blocking(reader, False)
        with os.fdopen(writer, "wb", buffering=0) as output:
            send = os.write
            parts = []

            def short(fd, remaining):
                parts.append(bytes(remaining[:3]))
                return send(fd, remaining[:3])

            pixels = bytes(range(32))
            try:
                with patch("portal.os.write", side_effect=short):
                    write_frame(output, Mock(), pixels)
                self.assertEqual(b"".join(parts), pixels)
                self.assertEqual(os.read(reader, 64), pixels)
            finally:
                os.close(reader)
            with self.assertRaises(BrokenPipeError):
                write_frame(output, Mock(), pixels)

    def test_end_of_stream_during_write_discards_the_remaining_pixels(self):
        from unittest.mock import Mock, patch
        from portal import write_frame, check_session

        context, bus = Mock(), Mock()
        context.pending.return_value = False
        bus.pop_filtered.side_effect = [None, object()]
        with patch("portal.os.write", return_value=2) as write:
            with self.assertRaisesRegex(ValueError, "中止"):
                write_frame(Mock(), lambda: check_session(context, bus, 3), b"RGBA")
            self.assertEqual(write.call_count, 1)
        bus.pop_filtered.assert_called_with(3)

    def test_cancel_at_each_portal_stage_never_opens_pipewire(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        session = GLib.Variant("a{sv}", {"session_handle": GLib.Variant("s", "/session")})
        for completed in ([], [session], [session, None]):
            proxy, consent = Mock(), Mock()
            replies = completed + [ValueError("用户取消")]
            with self.subTest(stage=len(completed)), patch("portal.request", side_effect=replies):
                with self.assertRaisesRegex(ValueError, "取消"):
                    select_window(proxy, consent)
                consent.assert_not_called()
                proxy.call_with_unix_fd_list_sync.assert_not_called()

    def test_session_closed_while_choosing_does_not_ask_for_consent(self):
        from unittest.mock import Mock, patch
        from portal import select_window

        session = GLib.Variant("a{sv}", {"session_handle": GLib.Variant("s", "/session")})
        proxy, consent = Mock(), Mock()

        def request(_proxy, method, *_args, **_kwargs):
            if method == "CreateSession":
                return session
            args = proxy.get_connection.return_value.signal_subscribe.call_args.args
            self.assertEqual(args[:4], (proxy.get_name_owner.return_value,
                                       "org.freedesktop.portal.Session", "Closed", "/session"))
            args[-1]()

        with patch("portal.request", side_effect=request), \
                patch("portal.os._exit", side_effect=SystemExit) as abort:
            with self.assertRaises(SystemExit):
                select_window(proxy, consent)
            abort.assert_called_once_with(0)
        consent.assert_not_called()
        proxy.call_with_unix_fd_list_sync.assert_not_called()
