use super::*;

fn request(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn init() -> Value {
    request(
        1,
        "initialize",
        json!({
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}
        }),
    )
}

fn ready() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
}

fn call(id: i64, arguments: Value) -> Value {
    request(
        id,
        "tools/call",
        json!({"name":"screenshot","arguments":arguments}),
    )
}

fn reply(session: &mut Session, request: Value) -> Value {
    let Action::Reply(value) = session.handle(request) else {
        panic!("缺少协议答复")
    };
    value
}

#[test]
fn mcp_handshake_and_discovery_do_not_use_the_permit() {
    let mut session = Session::default();
    assert!(reply(&mut session, call(10, json!({})))["error"].is_object());
    assert_eq!(
        reply(&mut session, init())["result"]["protocolVersion"],
        "2025-11-25"
    );
    assert!(reply(&mut session, call(11, json!({})))["error"].is_object());
    assert!(matches!(session.handle(ready()), Action::Ignore));
    let list = reply(&mut session, request(2, "tools/list", json!({})));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "screenshot");
    assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
    assert!(matches!(
        session.handle(call(3, json!({}))),
        Action::Run(_, None)
    ));
    assert_eq!(
        reply(&mut session, call(4, json!({})))["result"]["isError"],
        true
    );
}

#[test]
fn mcp_rejects_bad_regions_and_extra_fields_before_connecting() {
    let mut session = Session::default();
    session.handle(init());
    session.handle(ready());
    for (id, args) in [
        json!({"target":"private"}),
        json!({"path":"private"}),
        json!({"password":"private"}),
        json!({"command":"private"}),
        json!({"region":null}),
        json!({"region":{"x":0,"y":0,"width":1,"height":0}}),
        json!({"region":{"x":0,"y":0,"width":65535,"height":65535}}),
        json!({"region":{"x":65535,"y":0,"width":1,"height":1}}),
        json!({"region":{"x":0,"y":0,"width":1,"height":1,"path":"private"}}),
    ]
    .into_iter()
    .enumerate()
    {
        let value = reply(&mut session, call(20 + i64::try_from(id).unwrap(), args));
        assert_eq!(value["result"]["isError"], true);
        assert!(!value.to_string().contains("private"));
    }
    let valid = call(31, json!({"region":{"x":1,"y":2,"width":3,"height":4}}));
    assert!(matches!(session.handle(valid), Action::Run(_,Some(r)) if r==Rect::new(1,2,3,4)));
}

#[test]
fn mcp_returns_only_the_requested_pixels_in_a_png() {
    let screen = Screen::from_pixels(2, 2, vec![1, 2, 3, 0x0044_5566]).unwrap();
    let message = image(&json!(7), &screen, Some(Rect::new(1, 1, 1, 1)));
    let data = &message["result"];
    assert_eq!(data["isError"], false);
    assert_eq!(data["structuredContent"]["width"], 1);
    assert_eq!(data["content"][1]["mimeType"], "image/png");
    let bytes = STANDARD
        .decode(data["content"][1]["data"].as_str().unwrap())
        .unwrap();
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut pixels = [0_u8; 4];
    let info = decoder.next_frame(&mut pixels).unwrap();
    assert_eq!(
        (info.width, info.height, pixels),
        (1, 1, [0x44, 0x55, 0x66, 255])
    );
    let bad = image(&json!(9), &screen, Some(Rect::new(0, 0, 3, 1)));
    assert_eq!(bad["result"]["isError"], true);
    assert!(!bad.to_string().contains("image/png"));
}

#[test]
fn mcp_lines_are_bounded_and_only_protocol_replies_are_written() {
    let (tx, mut rx) = mpsc::channel(4);
    let mut bytes = format!("{{bad\n{}\n", init()).into_bytes();
    bytes.extend(vec![b' '; MAX_LINE + 1]);
    read_lines(io::Cursor::new(bytes), tx);
    assert!(matches!(rx.try_recv(), Ok(Input::Malformed)));
    assert!(matches!(rx.try_recv(),Ok(Input::Message(value)) if value==init()));
    assert!(matches!(rx.try_recv(), Ok(Input::Limit)));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn mcp_cancel_eof_and_limits_drop_a_pending_capture() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    struct Guard(Arc<AtomicBool>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    for stop in [
        Some(Input::Message(
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}),
        )),
        None,
        Some(Input::Limit),
    ] {
        let (tx, rx) = mpsc::channel(8);
        let (started, wait) = tokio::sync::oneshot::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let marker = closed.clone();
        let capture = async move {
            let _guard = Guard(marker);
            started.send(()).unwrap();
            pending().await
        };
        let mut out = Vec::new();
        let write = async move {
            for value in [init(), ready(), call(3, json!({}))] {
                tx.send(Input::Message(value)).await.unwrap();
            }
            wait.await.unwrap();
            if let Some(event) = stop {
                tx.send(event).await.unwrap();
            }
        };
        let (status, ()) = tokio::join!(
            serve(rx, &mut out, Permit::Screen(Box::pin(capture))),
            write
        );
        status.unwrap();
        assert!(closed.load(Ordering::SeqCst));
        let lines = String::from_utf8(out).unwrap();
        assert!(lines
            .lines()
            .all(|line| serde_json::from_str::<Value>(line).unwrap()["id"] != 3));
        assert!(!lines.contains("image/png"));
    }
}

#[tokio::test]
async fn mcp_round_trip_accepts_one_call_and_keeps_stdout_clean() {
    struct Pipe(Vec<u8>, mpsc::UnboundedSender<Value>);
    impl Write for Pipe {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            assert_eq!(self.0.iter().filter(|&&b| b == b'\n').count(), 1);
            self.1
                .send(serde_json::from_slice(&self.0).unwrap())
                .unwrap();
            self.0.clear();
            Ok(())
        }
    }
    let (tx, rx) = mpsc::channel(8);
    let (replies, mut lines) = mpsc::unbounded_channel();
    let mut out = Pipe(Vec::new(), replies);
    let client = async move {
        let send = |v| tx.try_send(Input::Message(v)).unwrap();
        send(init());
        send(ready());
        send(request(2, "ping", json!({})));
        send(call(3, json!({})));
        assert_eq!(lines.recv().await.unwrap()["id"], 1);
        assert_eq!(lines.recv().await.unwrap()["id"], 2);
        let first = lines.recv().await.unwrap();
        assert_eq!(first["id"], 3);
        assert_eq!(first["result"]["isError"], false);
        send(call(4, json!({})));
        let second = lines.recv().await.unwrap();
        assert_eq!(
            second["result"]["structuredContent"]["error"],
            "authorization_used"
        );
        assert!(!second.to_string().contains("image/png"));
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            serve(
                rx,
                &mut out,
                Permit::Screen(Box::pin(async { Ok(Screen::new(3, 2, 0x12_34_56)) }))
            ),
            client
        )
    })
    .await
    .unwrap();
    result.unwrap();
}

#[test]
fn mcp_invalid_requests_and_notifications_do_not_start_a_capture() {
    let mut session = Session::default();
    assert_eq!(reply(&mut session, json!([]))["error"]["code"], -32600);
    assert_eq!(
        reply(&mut session, request(5, "unknown", json!({})))["error"]["code"],
        -32601
    );
    assert_eq!(
        reply(&mut session, request(5, "ping", json!({})))["error"]["code"],
        -32600
    );
    session.handle(init());
    session.handle(ready());
    let mut notification = call(9, json!({}));
    notification.as_object_mut().unwrap().remove("id");
    assert!(matches!(session.handle(notification), Action::Ignore));
    assert_eq!(
        reply(
            &mut session,
            request(11, "tools/call", json!({"name":"other"}))
        )["error"]["code"],
        -32602
    );
    assert!(matches!(
        session.handle(call(12, json!({}))),
        Action::Run(_, None)
    ));
}

#[tokio::test]
async fn mcp_session_errors_and_timeout_do_not_return_pixels() {
    let reply = capture_reply(Duration::ZERO, json!(3), None, pending()).await;
    assert_eq!(reply["result"]["structuredContent"]["error"], "timeout");
    for (failure, kind) in [
        (Failure::PinMismatch, "pin_mismatch"),
        (Failure::NoFrame, "no_frame"),
        (Failure::Session, "session_failed"),
    ] {
        let reply = capture_reply(TOOL_TIMEOUT, json!(3), None, async { Err(failure) }).await;
        assert_eq!(reply["result"]["structuredContent"]["error"], kind);
        assert_eq!(reply["result"]["isError"], true);
        assert!(!reply.to_string().contains("image/png"));
    }
}

#[tokio::test]
async fn mcp_single_file_one_fixed_zero_argument_action() {
    for (direction, name) in [
        (Direction::Upload, "upload_file"),
        (Direction::Download, "download_file"),
    ] {
        let mut s = Session {
            tool: Tool::File(direction),
            ..Session::default()
        };
        reply(&mut s, init());
        s.handle(ready());
        let list = reply(&mut s, request(2, "tools/list", json!({})));
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], name);
        assert_eq!(tools[0]["inputSchema"]["properties"], json!({}));
        assert!(reply(&mut s, call(3, json!({})))["error"].is_object());
        for (id, bad) in (4..).zip([
            json!({"path":"secret"}),
            json!({"region":{}}),
            json!({"host":"secret"}),
            json!({"overwrite":true}),
            json!(null),
            json!([]),
        ]) {
            let failure = reply(
                &mut s,
                request(id, "tools/call", json!({"name":name,"arguments":bad})),
            );
            assert!(failure["error"].is_object());
            assert!(!failure.to_string().contains("secret"));
        }
        let fire = |id| request(id, "tools/call", json!({"name":name,"arguments":{}}));
        assert!(matches!(s.handle(fire(10)), Action::Run(_, None)));
        assert_eq!(
            reply(&mut s, fire(11))["result"]["structuredContent"]["error"],
            "authorization_used"
        );
        let result = file_reply(TOOL_TIMEOUT, json!(10), direction, async { Ok(9) }).await;
        assert_eq!(
            result["result"]["structuredContent"],
            json!({"tool":name,"bytes":9})
        );
        let failed = file_reply(TOOL_TIMEOUT, json!(12), direction, async {
            Err(Failure::Session)
        })
        .await;
        assert_eq!(failed["result"]["isError"], true);
    }
}

#[tokio::test]
async fn mcp_single_file_cancel_drops_job_and_burns_the_permit() {
    let (tx, rx) = mpsc::channel(8);
    let (triggered, started) = tokio::sync::oneshot::channel();
    let (guard, dropped) = tokio::sync::oneshot::channel::<()>();
    let job = async move {
        let _guard = guard;
        triggered.send(()).unwrap();
        pending().await
    };
    let permit = Permit::File(Direction::Download, Box::pin(job));
    let client = async move {
        let fire = |id| request(id, "tools/call", json!({"name":"download_file"}));
        for value in [init(), ready(), fire(2)] {
            tx.send(Input::Message(value)).await.unwrap();
        }
        started.await.unwrap();
        tx.send(Input::Message(
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}),
        ))
        .await
        .unwrap();
        assert!(dropped.await.is_err());
        tx.send(Input::Message(fire(3))).await.unwrap();
    };
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        let (status, ()) = tokio::join!(serve(rx, &mut out, permit), client);
        status.unwrap()
    })
    .await
    .unwrap();
    let lines = String::from_utf8(out).unwrap();
    assert!(!lines.contains("\"id\":2"));
    assert!(lines.contains("authorization_used"));
}

#[tokio::test]
async fn mcp_scroll_one_has_no_parameters_or_retries() {
    let mut session = Session {
        tool: Tool::Scroll,
        ..Session::default()
    };
    reply(&mut session, init());
    session.handle(ready());
    let list = reply(&mut session, request(2, "tools/list", json!({})));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "scroll_once");
    assert_eq!(tools[0]["inputSchema"]["additionalProperties"], false);
    let fire = |id, args| {
        request(
            id,
            "tools/call",
            json!({"name":"scroll_once","arguments":args}),
        )
    };
    for (id, bad) in (3..).zip([
        json!({"region":{}}),
        json!({"click":true}),
        json!({"host":"private"}),
        json!({"direction":"up"}),
        json!({"repeat":2}),
        json!({"command":"private"}),
    ]) {
        let err = reply(&mut session, fire(id, bad));
        assert!(err["error"].is_object());
        assert!(!err.to_string().contains("private"));
    }
    assert!(reply(&mut session, call(9, json!({})))["error"].is_object());
    assert!(matches!(
        session.handle(fire(10, json!({}))),
        Action::Run(_, None)
    ));
    assert_eq!(
        reply(&mut session, fire(11, json!({})))["result"]["structuredContent"]["error"],
        "authorization_used"
    );
    let answer = scroll_reply(json!(10), async { Ok(()) }).await;
    assert_eq!(
        answer["result"]["structuredContent"],
        json!({"tool":"scroll_once","sent":true})
    );
    let err = scroll_reply(json!(10), async { Err(Failure::Session) }).await;
    assert_eq!(err["result"]["isError"], true);
}

#[test]
fn mcp_bad_handshakes_and_cancels_cannot_change_the_session() {
    let mut session = Session::default();
    for (id, params) in [(2, json!([])), (3, json!({"capabilities":{}}))] {
        let response = reply(&mut session, request(id, "initialize", params));
        assert_eq!(response["error"]["code"], -32602);
        assert_eq!(response["id"], id);
    }
    session.handle(ready());
    assert_eq!(
        reply(&mut session, call(4, json!({})))["error"]["code"],
        -32002
    );
    assert!(reply(&mut session, init())["result"].is_object());
    session.handle(ready());
    assert_eq!(
        reply(&mut session, request(5, "initialize", json!({})))["error"]["code"],
        -32600
    );
    for id in [json!(null), json!("x".repeat(129)), json!(false)] {
        let message =
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}});
        assert!(matches!(session.handle(message), Action::Ignore));
    }
    assert!(matches!(
        session.handle(call(6, json!({}))),
        Action::Run(_, None)
    ));
}

#[test]
fn mcp_reader_rejects_incomplete_records_and_stops_on_disconnect() {
    let (tx, mut rx) = mpsc::channel(2);
    read_lines(&b"{}\n{}"[..], tx);
    assert!(matches!(rx.try_recv(),Ok(Input::Message(value)) if value==json!({})));
    assert!(matches!(rx.try_recv(), Ok(Input::Malformed)));
    assert!(rx.is_closed());

    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let mut input = &b"{}\n{}\n"[..];
    read_lines(&mut input, tx);
    assert_eq!(input, b"{}\n");

    let (tx, mut rx) = mpsc::channel(257);
    read_lines(io::Cursor::new(b"{}\n".repeat(257)), tx);
    for _ in 0..256 {
        assert!(matches!(rx.try_recv(), Ok(Input::Message(_))));
    }
    assert!(matches!(rx.try_recv(), Ok(Input::Limit)));
}

#[tokio::test]
async fn mcp_malformed_input_aborts_scroll_and_prevents_a_second_attempt() {
    let (tx, rx) = mpsc::channel(8);
    let fire = |id| Input::Message(request(id, "tools/call", json!({"name":"scroll_once"})));
    for event in [
        Input::Message(init()),
        Input::Message(ready()),
        fire(2),
        Input::Malformed,
        fire(3),
    ] {
        tx.try_send(event).unwrap();
    }
    drop(tx);
    let mut out = Vec::new();
    let job = async { panic!("损坏输入后不应触发滚动") };
    serve(rx, &mut out, Permit::Scroll(Box::pin(job)))
        .await
        .unwrap();
    let replies: Vec<Value> = serde_json::Deserializer::from_slice(&out)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(
        replies[1]["result"]["structuredContent"]["error"],
        "invalid_input"
    );
    assert_eq!(replies[2]["error"]["code"], -32700);
    assert_eq!(
        replies[3]["result"]["structuredContent"]["error"],
        "authorization_used"
    );
}

#[tokio::test]
async fn mcp_file_timeout_returns_no_byte_count_and_drops_the_job() {
    let (guard, done) = tokio::sync::oneshot::channel::<()>();
    let job = async move {
        let _guard = guard;
        pending().await
    };
    let answer = file_reply(Duration::ZERO, json!(42), Direction::Upload, job).await;
    assert!(done.await.is_err());
    assert_eq!(answer["id"], 42);
    assert_eq!(
        answer["result"]["structuredContent"],
        json!({"error":"timeout"})
    );
}

#[test]
fn mcp_failed_encoding_and_oversized_images_never_return_pixels() {
    let large = Screen::new(3841, 2160, 0);
    let response = image(&json!(8), &large, None);
    assert_eq!(
        response["result"]["structuredContent"]["error"],
        "image_limit"
    );
    let frame = Screen::new(1, 1, 0x123456);
    for (encoded, expected) in [
        (Err("private".to_owned()), "encoding_failed"),
        (Ok(vec![0; MAX_PNG + 1]), "image_limit"),
    ] {
        let answer = image_with(&json!(9), &frame, None, |w, h, pixels| {
            assert_eq!((w, h), (1, 1));
            assert_eq!(pixels, [0x12, 0x34, 0x56, 255]);
            encoded
        });
        assert_eq!(answer["result"]["structuredContent"]["error"], expected);
        assert_eq!(answer["result"]["content"].as_array().unwrap().len(), 1);
        assert_eq!(answer["result"]["content"][0]["type"], "text");
        assert!(!answer.to_string().contains("private"));
    }
}
