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
            for event in ("response", "destroy"):
                callbacks[event]()
                exit_now.assert_called_once_with(0)
                exit_now.reset_mock()
