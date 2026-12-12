"""在本地 rootless Podman 中短暂验证私有 Xvfb 和图形终端，不接受连接。"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

import sandbox_preview as preview
from virtual_desktop import NAMESPACES, host_issues

PODMAN = "/usr/bin/podman"
PROGRAMS = {
    "shell": ["/bin/sh", "-i"],
    "python": ["/usr/bin/python3", "-I", "-B", "-q"],
    "nano": ["/usr/bin/nano", "--ignorerc"],
}
PRESETS = tuple(PROGRAMS)
MIN_TTL, MAX_TTL = 60, 900
TTL_LABEL = "org.peerdesk.ttl"
SIZES = (32, 64, 128)
MAX_INODES = 4096
SANDBOX_LABEL = "org.peerdesk.sandbox"
# 只接受带域名的本地镜像摘要，不让 Podman 将输入解释成传输协议、标签或路径。
IMAGE = re.compile(r"[a-z0-9-]+(?:\.[a-z0-9-]+)+(?::[0-9]{1,5})?"
                   r"(?:/[a-z0-9]+(?:[._-][a-z0-9]+)*)+@sha256:[a-f0-9]{64}")

# 固定来宾程序仅作为参数传给容器内的解释器。不可在宿主直接运行。
ISOLATION = (
    f"MAX_INODES = {MAX_INODES}\nPROGRAMS = {PROGRAMS!r}\nSIZES = {SIZES!r}\n"
    f"MIN_TTL, MAX_TTL = {MIN_TTL}, {MAX_TTL}\n"
) + r"""
import os
from pathlib import Path
import subprocess
import time
import sys

def require(ok):
    if not ok:
        raise SystemExit(1)

preset, mib, ttl, *host_ns = sys.argv[1:]
require(int(mib) in SIZES)
require((preset == "probe" and ttl == "30") or (preset in PROGRAMS and MIN_TTL <= int(ttl) <= MAX_TTL))
deadline = time.monotonic() + int(ttl)
require(len(host_ns) == 7)
for link in host_ns:
    kind = link.split(":", 1)[0]
    require(os.readlink("/proc/self/ns/" + kind) != link)
require(os.getuid() == os.getgid() == 1000)
status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text().splitlines())
require(status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2")
require(all(int(status[key], 16) == 0 for key in ("CapEff", "CapPrm", "CapBnd", "CapAmb", "CapInh")))
require(set(os.listdir("/sys/class/net")) <= {"lo"})
require(not any(Path(path).exists() for path in ("/dev/dri", "/dev/nvidia0", "/run/dbus")))
require(os.statvfs("/").f_flag & os.ST_RDONLY)
# inspect 不包含运行时自动添加的所有挂载。再次核对来宾看到的挂载点。
mounts = {}
for line in Path("/proc/self/mountinfo").read_text().splitlines():
    fields, extra = line.split(" - ", 1)
    target, options = fields.split()[4:6]
    require(target in {"/", "/dev", "/dev/pts", "/dev/shm", "/dev/mqueue", "/proc", "/sys",
                       "/tmp", "/etc/hostname", "/run/.containerenv"}
            or target.startswith(("/proc/", "/sys/")))
    mounts[target] = (extra.split()[0], set(options.split(",")))
kind, flags = mounts["/tmp"]
require(kind == "tmpfs" and {"noexec", "nodev", "nosuid", "rw"} <= flags)
space = os.statvfs("/tmp")
require(0 < space.f_files <= MAX_INODES)
require(space.f_blocks * space.f_frsize == int(mib) * 1024**2)
kind, flags = mounts["/dev/shm"]
require(kind == "tmpfs" and {"nodev", "nosuid", "noexec"} <= flags)
shared = os.statvfs("/dev/shm")
require(0 < shared.f_blocks * shared.f_frsize <= 32 * 1024**2)
cg = Path("/sys/fs/cgroup")
require(int((cg / "memory.swap.max").read_text()) == 0)
require(0 < int((cg / "memory.max").read_text()) <= 536870912)
require(0 < int((cg / "pids.max").read_text()) <= 64)
quota, period = map(int, (cg / "cpu.max").read_text().split())
require(0 < quota <= period)

"""

GUEST_PREFLIGHT = ISOLATION + "require(os.getpid() == 1)\n"
DESKTOP = r"""
home = Path("/tmp/guest")
home.mkdir(mode=0o700)
os.environ.clear()
os.environ.update(HOME=str(home), PATH="/usr/bin:/bin", DISPLAY=":77", LANG="C")
os.chdir(home)
quiet = dict(stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
server = subprocess.Popen(["/usr/bin/Xvfb", ":77", "-screen", "0", "1280x720x24",
                           "-nolisten", "tcp", "-noreset", *fb_options], **quiet)

def wait_for(child, ready):
    for _ in range(80):
        require(server.poll() is None and child.poll() is None)
        if ready():
            return
        time.sleep(0.1)
    raise SystemExit(1)

wait_for(server, lambda: Path("/tmp/.X11-unix/X77").is_socket())
if fb_options:
    import fcntl
    # 等服务器初始化完毕。此时还没有运行应用，目录由 PID 1 独占。
    subprocess.run(["/usr/bin/xwininfo", "-root"], timeout=2, check=True, **quiet)
    with pin(home / "Xvfb_screen0") as source:
        require(fcntl.fcntl(source, fcntl.F_DUPFD_CLOEXEC, frame_fd) == frame_fd)
# 只有图形终端实际分配了 PTY 并打开可写家目录，才会出现标记。
program = ["/usr/bin/sleep", "10"] if preset == "probe" else PROGRAMS[preset]
require(os.access(program[0], os.X_OK))
term = subprocess.Popen(["/usr/bin/xterm", "-title", "PeerDeskProbe", "-e", "/bin/sh",
                         "-c", 'test -t 0 && test -t 1 && echo $$ > .probe && exec "$@"',
                         "peerdesk", *program], **quiet)
# 标记可能比 exec 更早出现，核对终端子进程已经换成指定的可执行文件。
def application_started():
    marker = Path(".probe")
    pid = marker.read_text().strip() if marker.is_file() else ""
    return pid.isdecimal() and Path("/proc", pid, "exe").samefile(program[0])

wait_for(term, application_started)
tree = subprocess.check_output(["/usr/bin/xwininfo", "-root", "-tree"], timeout=2)
require(b"PeerDeskProbe" in tree and term.poll() is None and server.poll() is None)
if preset == "probe":
    print("desktop_ready", flush=True)
else:
    Path(".ready").touch(exist_ok=False)
    while time.monotonic() < deadline and term.poll() is None and server.poll() is None:
        time.sleep(0.25)
# PID 1 退出时，私有 PID 空间中的所有进程由内核终止。
"""


GUEST = GUEST_PREFLIGHT + "fb_options = []\n" + DESKTOP
PREVIEW_GUEST = (GUEST_PREFLIGHT + preview.PIN
                 + 'fb_options = ["-fbdir", "/tmp/guest"]\n' + DESKTOP)


def prerequisites():
    issues = host_issues()
    if sys.platform == "linux":
        if os.geteuid() == 0:
            issues.append("root_forbidden")
        if not os.access(PODMAN, os.X_OK):
            issues.append("podman_missing")
    return issues


def podman(*args, timeout=15):
    env = {key: os.environ[key] for key in ("HOME", "USER", "XDG_RUNTIME_DIR") if key in os.environ}
    env["PATH"] = "/usr/bin:/bin"
    return subprocess.run(
        [PODMAN, "--remote=false", *args], env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=timeout, text=True, check=True,
    ).stdout.strip()


def host_namespaces():
    return [os.readlink("/proc/self/ns/" + key) for key in NAMESPACES.values()]


def create_args(image, *, preset="probe", mib=64, name=None, ttl=MAX_TTL, local_preview=False):
    if not IMAGE.fullmatch(image) or preset not in ("probe", *PRESETS) or mib not in SIZES:
        raise ValueError
    if type(ttl) is not int or not MIN_TTL <= ttl <= MAX_TTL:
        raise ValueError
    meta = []
    if name:
        meta = ["--name=" + name, f"--label={SANDBOX_LABEL}=v1",
                "--label=org.peerdesk.preset=" + preset, f"--label=org.peerdesk.workspace={mib}",
                f"--label={TTL_LABEL}={ttl}"]
    if local_preview:
        if not name or preset == "probe":
            raise ValueError
        meta.append(f"--label={preview.LABEL}=xwd-v1")
    lifetime = 30 if preset == "probe" else ttl
    return (
        "create", "--pull=never", "--rm", f"--timeout={lifetime}", "--network=none", *meta,
        "--userns=auto:size=65536", "--user=1000:1000", "--pid=private", "--ipc=private",
        "--uts=private", "--cgroupns=private", "--cap-drop=ALL",
        "--security-opt=no-new-privileges", "--systemd=false", "--no-healthcheck",
        "--read-only", "--read-only-tmpfs=false", "--image-volume=ignore",
        f"--tmpfs=/tmp:rw,noexec,nosuid,nodev,size={mib}m,nr_inodes={MAX_INODES},mode=1777,notmpcopyup",
        "--shm-size=32m", "--memory=512m", "--memory-swap=512m", "--pids-limit=64",
        "--cpus=1", "--log-driver=none", "--unsetenv-all", "--http-proxy=false",
        "--no-hosts", "--dns=none", "--workdir=/", "--entrypoint=/usr/bin/python3", image,
        "-I", "-B", "-c", PREVIEW_GUEST if local_preview else GUEST,
        preset, str(mib), str(lifetime), *host_namespaces(),
    )


def create(image, **options):
    return podman(*create_args(image, **options))


def runtime_ok(raw):
    try:
        host = json.loads(raw)["host"]
        security = host["security"]
        return (host["cgroupVersion"] == "v2" and security["rootless"] is True
                and security["seccompEnabled"] is True)
    except (ValueError, KeyError, TypeError):
        return False


def container_ok(raw, cid):
    try:
        spec, = json.loads(raw)
        config = spec["Config"]
        host = spec["HostConfig"]
        return (spec["Id"] == cid and spec["Mounts"] == [] and config["User"] == "1000:1000"
                and not config.get("Secrets") and host["Privileged"] is False
                and host["ReadonlyRootfs"] is True and host["NetworkMode"] == "none"
                and host["Binds"] in (None, []) and host["Devices"] in (None, []))
    except (ValueError, KeyError, TypeError):
        return False


def check(image):
    if not IMAGE.fullmatch(image):
        return ["image_reference"]
    issues = prerequisites()
    if issues:
        return issues
    stage = "info"
    cid = None
    try:
        if not runtime_ok(podman("info", "--format=json")):
            return ["runtime_policy"]
        stage = "create"
        result = create(image)
        if not re.fullmatch("[a-f0-9]{64}", result):
            return ["unknown_container_id"]
        cid = result
        stage = "inspect"
        if not container_ok(podman("inspect", "--type=container", cid), cid):
            issues.append("container_policy")
        else:
            stage = "start"
            if podman("start", "--attach", cid, timeout=40) != "desktop_ready":
                issues.append("desktop_not_ready")
    except subprocess.TimeoutExpired:
        issues.append(stage + "_timeout")
    except (OSError, ValueError, subprocess.CalledProcessError):
        issues.append(stage + "_failed")
    finally:
        if cid:
            try:
                podman("rm", "--force", "--ignore", cid)
            except (OSError, ValueError, subprocess.SubprocessError):
                issues.append("cleanup_failed")
    return issues


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, help="已审核并预装的本地镜像（完整域名/仓库@sha256:摘要）")
    problems = check(parser.parse_args().image)
    print(json.dumps({"probe_passed": not problems, "remote_allowed": False, "issues": problems}))
    sys.exit(2 if problems else 0)
