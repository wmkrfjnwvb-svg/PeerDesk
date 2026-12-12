"""管理本机 15 分钟私有桌面实验。没有远程入口，删除时丢弃整个临时工作区。"""

import argparse
import json
import re
import secrets
import subprocess
import sys

import virtual_desktop_probe as probe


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


def managed(raw, cid):
    try:
        spec, = json.loads(raw)
        labels = spec["Config"]["Labels"]
        preset, size = labels["org.peerdesk.preset"], labels["org.peerdesk.workspace"]
        state = spec["State"]["Status"]
        if (spec["Id"] == cid and NAME.fullmatch(spec["Name"])
                and labels[probe.SANDBOX_LABEL] == "v1" and preset in probe.PRESETS
                and size in tuple(map(str, probe.SIZES))
                and state in ("configured", "created", "running", "paused", "stopped",
                              "stopping", "exited", "removing", "initialized", "unknown")):
            return {"id": cid, "preset": preset, "workspace_mib": int(size), "state": state}
    except (KeyError, TypeError, ValueError):
        return None
    return None


def inspect(cid):
    return probe.podman("inspect", "--type=container", cid)


def remove(cid):
    probe.podman("rm", "--force", "--ignore", cid)


def create(args):
    name = "peerdesk-sandbox-" + secrets.token_hex(16)
    cid = probe.create(args.image, preset=args.preset, mib=args.workspace_mib, name=name)
    if not CID.fullmatch(cid):
        raise Rejected("unknown_container_id")
    ready = False
    try:
        raw = inspect(cid)
        item = managed(raw, cid)
        if (not item or not probe.container_ok(raw, cid) or json.loads(raw)[0]["Name"] != name
                or item["preset"] != args.preset or item["workspace_mib"] != args.workspace_mib):
            raise Rejected("container_policy")
        probe.podman("start", cid)
        result = probe.podman("exec", "--user=1000:1000", cid, "/usr/bin/python3",
                              "-I", "-B", "-c", WAIT, timeout=25)
        if result != "ready":
            raise Rejected("desktop_not_ready")
        ready = True
        return {"id": cid, "preset": args.preset, "workspace_mib": args.workspace_mib}
    finally:
        if not ready:
            try:
                remove(cid)
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                raise Rejected("cleanup_failed") from error


def dispatch(args):
    if args.command == "create" and not probe.IMAGE.fullmatch(args.image):
        raise Rejected("image_reference")
    if args.command == "delete" and not CID.fullmatch(args.id):
        raise Rejected("invalid_id")
    issues = probe.prerequisites()
    # 缺少新建所需的控制器时仍允许本地管理员回收旧实例。
    if args.command != "create":
        issues = [issue for issue in issues if not issue.startswith("host_")]
    if issues:
        return {"issues": issues}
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
    ids = probe.podman("ps", "--all", "--no-trunc", "--quiet", f"--filter=label={probe.SANDBOX_LABEL}=v1")
    items = []
    for cid in ids.splitlines():
        if not CID.fullmatch(cid):
            raise Rejected("invalid_id")
        item = managed(inspect(cid), cid)
        if item:
            items.append(item)
    return {"items": items}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    new = commands.add_parser("create", help="创建并启动临时实例")
    new.add_argument("--image", required=True, help="本地已审核镜像的完整域名/仓库@sha256:摘要")
    new.add_argument("--preset", choices=probe.PRESETS, default="shell", help="预装终端程序")
    new.add_argument("--workspace-mib", type=int, choices=probe.SIZES, default=64, help="临时工作区容量上限")
    commands.add_parser("list", help="列出本地实验实例")
    commands.add_parser("delete", help="删除指定实例和临时文件").add_argument("id", help="完整实例 ID")
    try:
        result = dispatch(parser.parse_args(argv))
    except Rejected as error:
        result = {"issues": [str(error)]}
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        result = {"issues": ["runtime_failed"]}
    print(json.dumps({"remote_allowed": False, **result}))
    return 2 if result.get("issues") else 0


if __name__ == "__main__":
    sys.exit(main())
