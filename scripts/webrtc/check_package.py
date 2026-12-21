"""Check the packaged executable and its private desktop library, outside the build tree."""
from pathlib import Path
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build


def windows_images(package: Path, work: Path) -> Path:
    # Read only the two executable images. No archive-supplied path is used as a destination.
    with zipfile.ZipFile(package) as archive:
        for name in ("peerdesk.exe", "peerdesk_rtc.dll"):
            arcname = f"{package.stem}/{name}"
            if archive.namelist().count(arcname) != 1:
                raise ValueError(f"Missing or duplicate image: {arcname}")
            with archive.open(arcname) as source, (work / name).open("xb") as target:
                shutil.copyfileobj(source, target)
    return work / "peerdesk.exe"


def check(package: Path) -> None:
    package = package.resolve(strict=True)
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        env = {k: v for k, v in os.environ.items()
               if not k.upper().startswith(("PEERDESK_RTC_", "DYLD_", "LD_"))}
        if sys.platform == "win32":
            system = Path(env["SYSTEMROOT"])
            env["PATH"] = os.pathsep.join(map(str, (system / "System32", system)))
            command = [str(windows_images(package, work))]
            target = "x86_64-pc-windows-msvc"
        elif sys.platform == "darwin":
            # Run the host slice only. Packaging checks each slice's install name and rpath.
            arch = platform.machine()
            target = {"arm64": "aarch64", "x86_64": "x86_64"}[arch] + "-apple-darwin"
            library = package / "Contents/Frameworks/libpeerdesk_rtc.dylib"
            if not library.is_file() or library.is_symlink():
                raise ValueError("Missing private runtime")
            command = ["/usr/bin/arch", "-" + arch, str(package / "Contents/MacOS/peerdesk")]
            env["PATH"] = "/usr/bin:/bin"
        else:
            raise SystemExit("Run this check on the destination operating system")
        # Wait even for a Windows GUI subsystem executable. Require a positive
        # receipt to catch a process which exits successfully without the check.
        result = subprocess.run([*command, "rtc-check"], env=env, cwd=work, check=True,
                                stdout=subprocess.PIPE, timeout=30)
        expected = "rtc-check ok " + build.identity(target)
        if result.stdout.decode("utf-8").strip() != expected:
            raise ValueError(f"Unexpected RTC identity for {target}")
        print(expected)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Supply a signed macOS app directory or Windows portable ZIP")
    check(Path(sys.argv[1]))
