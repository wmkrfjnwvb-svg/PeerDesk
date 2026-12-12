"""Linux 临时桌面只读预检。可从标准输入检查候选 OCI 配置，不启动任何会话。"""

import argparse
import json
import sys
from pathlib import Path

NAMESPACES = {"user": "user", "pid": "pid", "mount": "mnt", "network": "net",
              "ipc": "ipc", "uts": "uts", "cgroup": "cgroup"}
MAX_BYTES = 1024 * 1024


def words(path):
    try:
        return Path(path).read_text(encoding="ascii").split()
    except (OSError, UnicodeError):
        return []


def host_issues():
    if sys.platform != "linux":
        return ["unsupported_os"]
    issues = []
    if not all(Path("/proc/self/ns", name).is_symlink() for name in NAMESPACES.values()):
        issues.append("host_namespaces")
    limit = words("/proc/sys/user/max_user_namespaces")
    if len(limit) != 1 or not limit[0].isdecimal() or not limit[0].strip("0"):
        issues.append("host_userns")
    if "errno" not in words("/proc/sys/kernel/seccomp/actions_avail"):
        issues.append("host_seccomp")
    if not {"cpu", "memory", "pids"}.issubset(words("/sys/fs/cgroup/cgroup.controllers")):
        issues.append("host_cgroup")
    return issues


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError
    return result


def invalid_constant(_):
    raise ValueError


def obj(value):
    if not isinstance(value, dict):
        raise ValueError
    return value


def positive(value):
    return type(value) is int and 0 < value <= 2**63 - 1


def mapped(ranges, guest):
    # 初版限定一个从容器 0 开始的连续高位映射，实际分配权需要另行核验。
    if not isinstance(ranges, list) or len(ranges) != 1 or not positive(guest):
        return False
    entry = obj(ranges[0])
    base, size = entry.get("hostID"), entry.get("size")
    return (type(entry.get("containerID")) is int and entry["containerID"] == 0
            and positive(base) and base >= 65536 and positive(size)
            and guest < size and base + size <= 2**32 - 1)


def config_issues(config):
    root = obj(config.get("root", {}))
    process = obj(config.get("process", {}))
    user = obj(process.get("user", {}))
    linux = obj(config.get("linux", {}))
    resources = obj(linux.get("resources", {}))
    cpu = obj(resources.get("cpu", {}))
    issues = []
    if root.get("path") != "rootfs" or root.get("readonly") is not True:
        issues.append("root")
    if not all(positive(user.get(k)) for k in ("uid", "gid")) or user.get("additionalGids", []) != []:
        issues.append("identity")
    if not all(mapped(linux.get(k + "Mappings"), user.get(k)) for k in ("uid", "gid")):
        issues.append("id_mapping")
    if resources.get("unified", {}) != {}:
        issues.append("unified")
    if process.get("noNewPrivileges") is not True or any(
        caps != [] for caps in obj(process.get("capabilities", {})).values()
    ):
        issues.append("privileges")
    # 只接受七个全新空间。禁用 path，避免加入已有空间。
    ns = linux.get("namespaces")
    if not isinstance(ns, list) or len(ns) != len(NAMESPACES) or any(
        {"type": name} not in ns for name in NAMESPACES
    ):
        issues.append("namespaces")
    if linux.get("rootfsPropagation") != "private" or config.get("mounts", []) != []:
        issues.append("mounts")
    if config.get("hooks", {}) != {}:
        issues.append("hooks")
    # 拒绝额外设备和任何放行规则，包括 GPU。
    if linux.get("devices", []) != [] or resources.get("devices") != [
        {"allow": False, "access": "rwm"}
    ] or resources["devices"][0]["allow"] is not False:
        issues.append("devices")
    if obj(linux.get("seccomp", {})).get("defaultAction") != "SCMP_ACT_ERRNO":
        issues.append("seccomp")
    for controller in ("memory", "pids"):
        if not positive(obj(resources.get(controller, {})).get("limit")):
            issues.append(controller)
    if not all(positive(cpu.get(k)) for k in ("period", "quota")):
        issues.append("cpu")
    return issues


def run(source, output):
    issues = host_issues()
    if source is not None:
        try:
            raw = source.read(MAX_BYTES + 1)
            if len(raw) > MAX_BYTES:
                raise ValueError
            config = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_object,
                                parse_constant=invalid_constant)
            issues.extend(config_issues(obj(config)))
        except (OSError, ValueError, RecursionError):
            issues.append("invalid_config")
    # 没有运行时验证时，零发现也绝不能作为启动许可。
    print(json.dumps({"launch_allowed": False, "config_supplied": source is not None,
                      "issues": issues, "blocked_by": "no_verified_runtime"}), file=output)
    return 2 if issues else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--oci-stdin", action="store_true", help="从标准输入读入候选 OCI config.json")
    sys.exit(run(sys.stdin.buffer if parser.parse_args().oci_stdin else None, sys.stdout))
