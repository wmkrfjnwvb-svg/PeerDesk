"""管理本机最长 15 分钟私有桌面实验。没有远程入口，删除时丢弃整个临时工作区。"""

import argparse
from datetime import datetime
import json
import re
import secrets
import subprocess
import sys
import time

import sandbox_preview as preview
import virtual_desktop_probe as probe
from virtual_desktop import invalid_constant, unique_object


CID = re.compile("[0-9a-f]{64}")
NAME = re.compile("peerdesk-sandbox-[0-9a-f]{32}")
# 只运行固定的就绪检查，不转发用户指令、输入或图形套接字。
WAIT = """
from pathlib import Path
import time
for _ in range(200):
    if Path("/tmp/guest/.ready").is_file():
        print("ready")
        break
    time.sleep(0.1)
"""


class Rejected(Exception):
    pass


def catalog():
    # 只读标准输入，配置项不能指定文件路径、程序参数或容器选项。
    try:
        data = sys.stdin.buffer.read(65537)
        if len(data) > 65536:
            raise ValueError
        entries = json.loads(data.decode("utf-8"), object_pairs_hook=unique_object,
                             parse_constant=invalid_constant)
        if not isinstance(entries, dict) or not 1 <= len(entries) <= 64:
            raise ValueError
        for name, entry in entries.items():
            if (not re.fullmatch("[a-z][a-z0-9_-]{0,31}", name) or not isinstance(entry, dict)
                    or set(entry) != {"image", "preset", "workspace_mib", "ttl_seconds"}
                    or not probe.IMAGE.fullmatch(entry["image"]) or entry["preset"] not in probe.PRESETS
                    or type(entry["workspace_mib"]) is not int or entry["workspace_mib"] not in probe.SIZES
                    or type(entry["ttl_seconds"]) is not int
                    or not probe.MIN_TTL <= entry["ttl_seconds"] <= probe.MAX_TTL):
                raise ValueError
        return entries
    except (ValueError, TypeError, RecursionError, OSError) as error:
        raise Rejected("invalid_catalog") from error


def configure(args):
    if args.template is not None:
        if args.local_preview or any(value is not None for value in (args.preset, args.workspace_mib, args.ttl_seconds)):
            raise Rejected("template_override")
        entry = catalog().get(args.template)
        if entry is None:
            raise Rejected("unknown_template")
        vars(args).update(entry)
    else:
        if not probe.IMAGE.fullmatch(args.image):
            raise Rejected("image_reference")
        args.preset = args.preset or "shell"
        args.workspace_mib = args.workspace_mib or 64
        if args.ttl_seconds is None:
            args.ttl_seconds = probe.MAX_TTL
        if not probe.MIN_TTL <= args.ttl_seconds <= probe.MAX_TTL:
            raise Rejected("invalid_ttl")


def managed(raw, cid):
    try:
        spec, = json.loads(raw)
        labels = spec["Config"]["Labels"]
        preset, size = labels["org.peerdesk.preset"], labels["org.peerdesk.workspace"]
        state = spec["State"]["Status"]
        ttl = labels.get(probe.TTL_LABEL)
        if ttl is not None and (not re.fullmatch("[1-9][0-9]{1,2}", ttl)
                                or not probe.MIN_TTL <= int(ttl) <= probe.MAX_TTL):
            return None
        if (spec["Id"] == cid and NAME.fullmatch(spec["Name"])
                and labels[probe.SANDBOX_LABEL] == "v1" and preset in probe.PRESETS
                and size in tuple(map(str, probe.SIZES))
                and state in ("configured", "created", "running", "paused", "stopped",
                              "stopping", "exited", "removing", "initialized", "unknown")):
            item = {"id": cid, "preset": preset, "workspace_mib": int(size), "state": state}
            if ttl is not None:
                item["ttl_seconds"] = int(ttl)
            if labels.get(preview.LABEL) == "xwd-v1":
                item["local_preview"] = True
            return item
    except (KeyError, TypeError, ValueError):
        return None
    return None


def inspect(cid):
    return probe.podman("inspect", "--type=container", cid)


def remove(cid):
    probe.podman("rm", "--force", "--ignore", cid)


def create(args):
    name = "peerdesk-sandbox-" + secrets.token_hex(16)
    cid = probe.create(args.image, preset=args.preset, mib=args.workspace_mib, name=name,
                       ttl=args.ttl_seconds, local_preview=args.local_preview)
    if not CID.fullmatch(cid):
        raise Rejected("unknown_container_id")
    ready = False
    try:
        raw = inspect(cid)
        item = managed(raw, cid)
        if (not item or not probe.container_ok(raw, cid) or json.loads(raw)[0]["Name"] != name
                or item["preset"] != args.preset or item["workspace_mib"] != args.workspace_mib
                or item.get("ttl_seconds") != args.ttl_seconds
                or item.get("local_preview", False) != args.local_preview):
            raise Rejected("container_policy")
        probe.podman("start", cid)
        result = probe.podman("exec", "--user=1000:1000", cid, "/usr/bin/python3",
                              "-I", "-B", "-c", WAIT, timeout=25)
        if result != "ready":
            raise Rejected("desktop_not_ready")
        ready = True
        del item["state"]
        return item
    finally:
        if not ready:
            try:
                remove(cid)
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                raise Rejected("cleanup_failed") from error


def candidates():
    ids = probe.podman("ps", "--all", "--no-trunc", "--quiet", f"--filter=label={probe.SANDBOX_LABEL}=v1")
    entries = ids.splitlines()
    if not all(CID.fullmatch(cid) for cid in entries):
        raise Rejected("invalid_id")
    return list(dict.fromkeys(entries))


def expired(raw, cid, now):
    item = managed(raw, cid)
    if not item or not probe.container_ok(raw, cid) or "ttl_seconds" not in item:
        return False
    if item["state"] not in ("configured", "created", "exited", "stopped"):
        return False
    try:
        spec, = json.loads(raw, object_pairs_hook=unique_object)
        state = spec["State"]
        if state["Running"] is not False or state["Paused"] is not False:
            return False
        stamp = spec["Created"]
        if not isinstance(stamp, str):
            return False
        created = datetime.fromisoformat(stamp.removesuffix("Z") + ("+00:00" if stamp.endswith("Z") else ""))
        return created.tzinfo is not None and 0 < created.timestamp() <= now - item["ttl_seconds"]
    except (KeyError, TypeError, ValueError, OverflowError, OSError):
        return False


def reap(apply):
    # 首次扫描只做快照。即使实例随后被其他进程启动，非强制 rm 也不能停掉它。
    now = time.time()
    eligible = [cid for cid in candidates() if expired(inspect(cid), cid, now)]
    report = {"preview": not apply, "eligible": eligible, "removed": [], "skipped": [], "failed": []}
    if apply:
        for cid in eligible:
            try:
                if not expired(inspect(cid), cid, now):
                    report["skipped"].append(cid)
                    continue
                probe.podman("rm", "--ignore", cid)
                report["removed"].append(cid)
            except (OSError, ValueError, subprocess.SubprocessError):
                report["failed"].append(cid)
        if report["failed"]:
            report["issues"] = ["cleanup_failed"]
    return report


def preview_json(*args):
    raw = preview.bounded([probe.PODMAN, "--remote=false", *args], 1024 * 1024, 5)
    parsed = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_object, parse_constant=invalid_constant)
    return raw, parsed


def running(item, state):
    if item["state"] != "running" or state["Running"] is not True or state["Paused"] is not False:
        return False
    started = datetime.fromisoformat(state["StartedAt"])
    return started.tzinfo is not None and 0 <= time.time() - started.timestamp() < item["ttl_seconds"]


def selected(cid):
    raw, specs = preview_json("inspect", "--type=container", cid)
    item = managed(raw, cid)
    if not item or not item.get("local_preview") or not probe.container_ok(raw, cid):
        raise Rejected("preview_denied")
    spec, = specs
    state, config = spec["State"], spec["Config"]
    if not running(item, state):
        raise Rejected("desktop_not_ready")
    # 不能只信任标签。要求完整创建记录和本版的固定参数、隔离程序一致。
    expected = probe.create_args(config["Image"], name=spec["Name"], preset=item["preset"],
                                 mib=item["workspace_mib"], ttl=item["ttl_seconds"], local_preview=True)
    if config["CreateCommand"] != [probe.PODMAN, "--remote=false", *expected]:
        raise Rejected("preview_denied")
    return item, state["StartedAt"], config["CreateCommand"]


def view(cid):
    info, _ = preview_json("info", "--format=json")
    if not probe.runtime_ok(info):
        raise Rejected("runtime_policy")
    selection = selected(cid)
    item = selection[0]
    try:
        display = preview.local_display()
    except (OSError, ValueError) as error:
        raise Rejected("local_display_required") from error
    argv = [probe.PODMAN, "--remote=false", "exec", "--user=1000:1000", cid,
            "/usr/bin/python3", "-I", "-B", "-S", "-c", probe.ISOLATION + preview.CAPTURE,
            item["preset"], str(item["workspace_mib"]), str(item["ttl_seconds"]), *probe.host_namespaces()]
    try:
        pixels = preview.ppm(preview.bounded(argv, preview.FRAME_SIZE, 5))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise Rejected("frame_unavailable") from error
    if selected(cid) != selection:
        raise Rejected("desktop_changed")
    try:
        preview.show(display, cid, pixels)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise Rejected("preview_window_failed") from error
    return {"id": cid, "frames": 1}


def dispatch(args):
    if args.command == "templates":
        return {"templates": catalog()}
    if args.command == "create":
        configure(args)
    if args.command in ("delete", "preview") and not CID.fullmatch(args.id):
        raise Rejected("invalid_id")
    issues = probe.prerequisites()
    # 缺少新建所需的控制器时仍允许本地管理员回收旧实例。
    if args.command not in ("create", "preview"):
        issues = [issue for issue in issues if not issue.startswith("host_")]
    if issues:
        return {"issues": issues}
    if args.command == "preview":
        return view(args.id)
    info = probe.podman("info", "--format=json")
    if args.command == "create":
        if not probe.runtime_ok(info):
            raise Rejected("runtime_policy")
        return create(args)
    if json.loads(info)["host"]["security"]["rootless"] is not True:
        raise Rejected("runtime_policy")
    if args.command == "delete":
        if not managed(inspect(args.id), args.id):
            raise Rejected("not_managed")
        remove(args.id)
        return {"deleted": args.id}
    if args.command == "reap":
        return reap(args.apply)
    items = []
    for cid in candidates():
        item = managed(inspect(cid), cid)
        if item:
            items.append(item)
    return {"items": items}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    new = commands.add_parser("create", help="创建并启动临时实例", allow_abbrev=False)
    new.add_argument("--local-preview", action="store_true", help="允许本机预览，占用约 3.52 MiB 临时空间")
    commands.add_parser("templates", help="从标准输入读取并离线校验预装应用模板清单")
    source = new.add_mutually_exclusive_group(required=True)
    source.add_argument("--template", help="从标准输入的清单中选择一个模板")
    source.add_argument("--image", help="本地已审核镜像的完整域名/仓库@sha256:摘要")
    new.add_argument("--preset", choices=probe.PRESETS, help="预装终端程序")
    new.add_argument("--workspace-mib", type=int, choices=probe.SIZES, help="临时工作区容量上限")
    new.add_argument("--ttl-seconds", type=int, help="运行时限 60 到 900 秒，默认 900 秒")
    cleanup = commands.add_parser("reap", help="预览已过期且未运行的残留实例", allow_abbrev=False)
    cleanup.add_argument("--apply", action="store_true", help="复核后删除，不强制停止运行中的实例")
    commands.add_parser("list", help="列出本地实验实例")
    commands.add_parser("preview", help="在本机只读查看一帧").add_argument("id", help="完整实例 ID")
    commands.add_parser("delete", help="删除指定实例和临时文件").add_argument("id", help="完整实例 ID")
    try:
        result = dispatch(parser.parse_args(argv))
    except Rejected as error:
        result = {"issues": [str(error)]}
    except (OSError, ValueError, KeyError, TypeError, OverflowError, RecursionError, subprocess.SubprocessError):
        result = {"issues": ["runtime_failed"]}
    print(json.dumps({"remote_allowed": False, **result}))
    return 2 if result.get("issues") else 0


if __name__ == "__main__":
    sys.exit(main())
