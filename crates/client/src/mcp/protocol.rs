//! MCP 2025-11-25 的 stdio 子集。协议层只接收一次性任务，拿不到连接参数或文件路径。
use std::collections::BTreeSet;
use std::future::{pending, Future};
use std::io::{self, BufRead, Read, Write};
use std::pin::Pin;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use peerdesk_core::screen::Screen;
use peerdesk_net::single::Direction;
use peerdesk_platform::clipboard::rgba_to_png;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::snapshot::{self, Failure, Rect};

const VERSION: &str = "2025-11-25";
const MAX_PIXELS: u64 = 3840 * 2160;
const MAX_LINE: usize = 64 * 1024;
const MAX_PNG: usize = 6 * 1024 * 1024;
const TOOL_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    New,
    Initializing,
    Ready,
    Used,
}

#[derive(Default)]
struct Session {
    tool: Tool,
    phase: Phase,
    ids: BTreeSet<String>,
}

enum Action {
    Ignore,
    Reply(Value),
    Run(Value, Option<Rect>),
    Cancel(Value),
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn result(id: &Value, data: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":data})
}

fn failure(id: &Value, kind: &str, message: &str) -> Value {
    result(
        id,
        json!({"isError":true, "structuredContent":{"error":kind},
        "content":[{"type":"text","text":message}]}),
    )
}

fn file_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Upload => "upload_file",
        Direction::Download => "download_file",
    }
}

#[derive(Default, Clone, Copy)]
enum Tool {
    #[default]
    Screen,
    File(Direction),
    Scroll,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Screen => "screenshot",
            Self::File(direction) => file_name(direction),
            Self::Scroll => "scroll_once",
        }
    }
}

fn tool(action: Tool) -> Value {
    if !matches!(action, Tool::Screen) {
        let description = if matches!(action, Tool::Scroll) {
            "Send one vertical wheel step to the document and region already approved on both devices. No retries."
        } else {
            "Transfer the one locally authorized file to its fixed new destination. Never overwrites. One attempt only."
        };
        return json!({
            "name":action.name(),"description":description,
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true},
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{}}
        });
    }
    let origin = json!({"type":"integer","minimum":0,"maximum":65534});
    let size = json!({"type":"integer","minimum":1,"maximum":65535});
    json!({
        "name":"screenshot",
        "description":"One screenshot of the authorized remote desktop. Omit region for the full frame. Coordinates are pixels from the top left. Maximum 3840 × 2160 pixels by area.",
        "annotations":{"readOnlyHint":true,"idempotentHint":false,"openWorldHint":true},
        "inputSchema":{"type":"object","additionalProperties":false,"properties":{
            "region":{"type":"object","additionalProperties":false,
                "required":["x","y","width","height"],
                "properties":{"x":origin,"y":origin,"width":size,"height":size}}
        }}
    })
}

fn region(args: Option<&Value>) -> Result<Option<Rect>, ()> {
    let Some(args) = args else { return Ok(None) };
    let fields = args.as_object().ok_or(())?;
    if fields.is_empty() {
        return Ok(None);
    }
    let r = fields.get("region").and_then(Value::as_object).ok_or(())?;
    if fields.len() != 1 || r.len() != 4 {
        return Err(());
    }
    let number = |name: &str| {
        r.get(name)
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
            .ok_or(())
    };
    let rect = Rect::new(
        number("x")?,
        number("y")?,
        number("width")?,
        number("height")?,
    );
    if rect.area() > MAX_PIXELS
        || rect.is_empty()
        || !Rect::whole((u16::MAX, u16::MAX)).contains(rect)
    {
        return Err(());
    }
    Ok(Some(rect))
}

fn valid_id(id: &Value) -> bool {
    id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 128)
}

impl Session {
    fn handle(&mut self, request: Value) -> Action {
        let id = request.get("id").unwrap_or(&Value::Null);
        let Some(method) = request
            .get("method")
            .and_then(Value::as_str)
            .filter(|_| request.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))
        else {
            return Action::Reply(error(&Value::Null, -32600, "Invalid Request"));
        };
        let params = request.get("params").unwrap_or(&Value::Null);
        if request.get("id").is_none() {
            match method {
                "notifications/initialized"
                    if self.phase == Phase::Initializing
                        && (request.get("params").is_none() || params.is_object()) =>
                {
                    self.phase = Phase::Ready
                }
                "notifications/cancelled" => {
                    if let Some(key) = params.get("requestId").filter(|key| valid_id(key)) {
                        return Action::Cancel(key.clone());
                    }
                }
                _ => {}
            }
            return Action::Ignore;
        }
        if !valid_id(id) || !self.ids.insert(id.to_string()) {
            return Action::Reply(error(
                &Value::Null,
                -32600,
                "Invalid or repeated request ID",
            ));
        }
        if request.get("params").is_some() && !params.is_object() {
            return Action::Reply(error(id, -32602, "Expected object parameters"));
        }
        let value = match method {
            "ping" => result(id, json!({})),
            "initialize" if self.phase == Phase::New => {
                if !params.get("protocolVersion").is_some_and(Value::is_string)
                    || !params.get("capabilities").is_some_and(Value::is_object)
                    || !params
                        .pointer("/clientInfo/name")
                        .is_some_and(Value::is_string)
                    || !params
                        .pointer("/clientInfo/version")
                        .is_some_and(Value::is_string)
                {
                    return Action::Reply(error(id, -32602, "Invalid initialize parameters"));
                }
                self.phase = Phase::Initializing;
                result(
                    id,
                    json!({"protocolVersion":VERSION,"capabilities":{"tools":{}},
                    "serverInfo":{"name":"peerdesk","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "initialize" => error(id, -32600, "Already initialized"),
            "tools/list" | "tools/call"
                if matches!(self.phase, Phase::New | Phase::Initializing) =>
            {
                error(id, -32002, "Not initialized")
            }
            "tools/list" => result(id, json!({"tools":[tool(self.tool)]})),
            "tools/call" => return self.call(id, params),
            _ => error(id, -32601, "Method not found"),
        };
        Action::Reply(value)
    }

    fn call(&mut self, id: &Value, params: &Value) -> Action {
        if params.get("name").and_then(Value::as_str) != Some(self.tool.name())
            || !params.as_object().is_some_and(|p| {
                p.keys()
                    .all(|k| matches!(k.as_str(), "name" | "arguments" | "_meta"))
            })
        {
            return Action::Reply(error(id, -32602, "Unknown tool or invalid parameters"));
        }
        if self.phase == Phase::Used {
            return Action::Reply(failure(
                id,
                "authorization_used",
                "Start a new authorized session for another operation.",
            ));
        }
        if !matches!(self.tool, Tool::Screen)
            && params
                .get("arguments")
                .is_some_and(|args| !args.as_object().is_some_and(|fields| fields.is_empty()))
        {
            return Action::Reply(error(id, -32602, "This tool takes no arguments"));
        }
        let Ok(rect) = region(params.get("arguments")) else {
            return Action::Reply(failure(
                id,
                "invalid_region",
                "Use {} or a valid region with x, y, width and height only.",
            ));
        };
        self.phase = Phase::Used;
        Action::Run(id.clone(), rect)
    }
}

fn image(id: &Value, frame: &Screen, region: Option<Rect>) -> Value {
    image_with(id, frame, region, rgba_to_png)
}

fn image_with(
    id: &Value,
    frame: &Screen,
    region: Option<Rect>,
    encode: impl FnOnce(u32, u32, &[u8]) -> Result<Vec<u8>, String>,
) -> Value {
    let full = (frame.width(), frame.height());
    let rect = region.unwrap_or_else(|| Rect::whole(full));
    let limit = || {
        failure(
            id,
            "image_limit",
            "Use a smaller region in a new authorized session.",
        )
    };
    if rect.area() > MAX_PIXELS {
        return limit();
    }
    let Ok(area) = snapshot::select(Some(frame), region) else {
        return failure(
            id,
            "region_out_of_bounds",
            "The region must fit the decoded frame.",
        );
    };
    let rgba: Vec<u8> = area
        .pixels()
        .iter()
        .flat_map(|p| {
            let [_, r, g, b] = p.to_be_bytes();
            [r, g, b, 255]
        })
        .collect();
    let Ok(png) = encode(u32::from(rect.w), u32::from(rect.h), &rgba) else {
        return failure(id, "encoding_failed", "PNG encoding failed.");
    };
    if png.len() > MAX_PNG {
        return limit();
    }
    let info = json!({"frame_width":full.0,"frame_height":full.1,"x":rect.x,"y":rect.y,
        "width":rect.w,"height":rect.h,"bytes":png.len(),"format":"png",
        "all_black":area.pixels().iter().all(|p|*p==0)});
    result(
        id,
        json!({"isError":false,"structuredContent":info,
        "content":[{"type":"text","text":info.to_string()},
                   {"type":"image","mimeType":"image/png","data":STANDARD.encode(png)}]}),
    )
}

pub(super) enum Input {
    Message(Value),
    Malformed,
    Limit,
}

/// 读之前限长，不能等见到换行才检查。消息总数也有上限，给去重表设限。
pub(super) fn read_lines(mut input: impl BufRead, tx: mpsc::Sender<Input>) {
    for index in 0..=256 {
        let mut line = Vec::new();
        let read = (&mut input)
            .take(u64::try_from(MAX_LINE + 1).unwrap_or(u64::MAX))
            .read_until(b'\n', &mut line);
        if matches!(read, Ok(0) | Err(_)) {
            return;
        }
        if index == 256 || line.len() > MAX_LINE {
            break;
        }
        let message = if line.ends_with(b"\n") {
            serde_json::from_slice(&line).map_or(Input::Malformed, Input::Message)
        } else {
            Input::Malformed
        };
        if tx.blocking_send(message).is_err() {
            return;
        }
    }
    let _ = tx.blocking_send(Input::Limit);
}

async fn capture_reply(
    timeout: Duration,
    id: Value,
    region: Option<Rect>,
    capture: impl Future<Output = Result<Screen, Failure>>,
) -> Value {
    let answer = match tokio::time::timeout(timeout, capture).await {
        Ok(Ok(frame)) => image(&id, &frame, region),
        Ok(Err(Failure::NoFrame)) => failure(&id, "no_frame", "No decoded frame was available."),
        Ok(Err(Failure::PinMismatch)) => failure(
            &id,
            "pin_mismatch",
            "Check the configured identity before reconnecting.",
        ),
        Ok(Err(_)) => failure(
            &id,
            "session_failed",
            "Check authorization and connection settings.",
        ),
        Err(_) => failure(&id, "timeout", "The authorized session timed out."),
    };
    // 编码期间若来了取消或 EOF，丢弃答复，不再把图片交给调用方。
    tokio::task::yield_now().await;
    answer
}

async fn file_reply(
    timeout: Duration,
    id: Value,
    direction: Direction,
    job: impl Future<Output = Result<u32, Failure>>,
) -> Value {
    match tokio::time::timeout(timeout, job).await {
        Ok(Ok(bytes)) => {
            let data = json!({"tool":file_name(direction),"bytes":bytes});
            result(
                &id,
                json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data}),
            )
        }
        Ok(Err(_)) => failure(
            &id,
            "transfer_failed",
            "Check authorization, permissions, size and destination before trying again.",
        ),
        Err(_) => failure(
            &id,
            "timeout",
            "Check whether the destination was created before trying again.",
        ),
    }
}

async fn scroll_reply(id: Value, job: impl Future<Output = Result<(), Failure>>) -> Value {
    match tokio::time::timeout(TOOL_TIMEOUT, job).await {
        Ok(Ok(())) => {
            let data = json!({"tool":"scroll_once","sent":true});
            result(
                &id,
                json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data}),
            )
        }
        Ok(Err(_)) | Err(_) => failure(
            &id,
            "scroll_unconfirmed",
            "Check the visible document and authorization. Do not automatically retry.",
        ),
    }
}

pub(super) enum Permit {
    Scroll(Pin<Box<dyn Future<Output = Result<(), Failure>>>>),
    Screen(Pin<Box<dyn Future<Output = Result<Screen, Failure>>>>),
    File(
        Direction,
        Pin<Box<dyn Future<Output = Result<u32, Failure>>>>,
    ),
}

type Active = (Value, Pin<Box<dyn Future<Output = Value>>>);

fn send(out: &mut dyn Write, value: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &value)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// 不向后台分离任务。取消、断管、超时和 EOF 均销毁仍持有会话的 future。
pub(super) async fn serve(
    mut rx: mpsc::Receiver<Input>,
    out: &mut dyn Write,
    job: Permit,
) -> io::Result<()> {
    let tool = match &job {
        Permit::Screen(_) => Tool::Screen,
        Permit::Scroll(_) => Tool::Scroll,
        Permit::File(direction, _) => Tool::File(*direction),
    };
    let mut session = Session {
        tool,
        ..Session::default()
    };
    let mut permit = Some(job);
    let mut active: Option<Active> = None;
    let deadline = tokio::time::sleep(Duration::from_secs(300));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            biased;
            () = &mut deadline => return Ok(()),
            message = rx.recv() => {
                let action = match message {
                    None => return Ok(()),
                    Some(Input::Limit) => {
                        drop(active);
                        return send(out, error(&Value::Null, -32000, "Input limit exceeded"));
                    }
                    Some(Input::Malformed) => {
                        if let Some((id, task)) = active.take() {
                            drop(task);
                            send(out, failure(&id, "invalid_input", "Operation interrupted by malformed input."))?;
                        }
                        Action::Reply(error(&Value::Null, -32700, "Parse error"))
                    }
                    Some(Input::Message(value)) => session.handle(value),
                };
                match action {
                    Action::Ignore => {}
                    Action::Cancel(id) => {
                        if active.as_ref().is_some_and(|(key, _)| *key == id) {
                            active = None;
                        }
                    }
                    Action::Reply(value) => send(out, value)?,
                    Action::Run(id, rect) => {
                        if let Some(task) = permit.take() {
                            active=Some((id.clone(),match task {
                                Permit::Scroll(job)=>Box::pin(scroll_reply(id,job)),
                                Permit::Screen(capture)=>Box::pin(capture_reply(TOOL_TIMEOUT,id,rect,capture)),
                                Permit::File(direction,job)=>Box::pin(file_reply(TOOL_TIMEOUT,id,direction,job)),
                            }));
                        }
                    }
                }
            }
            value = async {
                match active.as_mut() {
                    Some((_, task)) => task.await,
                    None => pending().await,
                }
            } => {
                active = None;
                send(out, value)?;
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
