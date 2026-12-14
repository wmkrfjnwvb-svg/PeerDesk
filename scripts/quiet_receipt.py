"""仿真离线归因。按世界指纹和结算边界核对超时帧，不能把 NA 当作丢包。"""
import csv
from pathlib import Path
import sys

from ack_evidence import bit, rows


def time(value):
    return None if value == "NA" else int(value)


def picture(at, deadline):
    if at is None:
        return "none"
    if at == deadline:
        return "same_time"
    return "before" if at < deadline else "after"


def classify(reports, frame, published, expired, shown):
    if expired < published or (shown is not None and shown < published):
        raise ValueError("帧时序矛盾")
    before, processed = [], []
    for r in reports:
        start, end = int(r["generated_us"]), time(r["processed_us"])
        if end is not None and end < start:
            raise ValueError("回报在生成前被处理")
        if start < published or bit(int(r["floor"]), int(r["delivered"]), frame) != 1:
            continue
        if start < expired:
            before.append((start, int(r["seq"]), end, int(r["wire_bytes"])))
        if end is not None:
            processed.append(end)
    start, seq, _, size = min(before, default=(None,) * 4)
    return dict(picture=picture(shown, expired), positive_before=len(before),
                unprocessed_before=sum(item[2] is None for item in before),
                first_seq=seq, first_generated_us=start, first_wire_bytes=size,
                first_processed_us=min(processed, default=None))


def silence(f, expired):
    active = int(f["active_us"])
    progress, request = time(f["last_progress_us"]), time(f["last_request_us"])
    if active > expired or any(t is not None and t > active for t in (progress, request)):
        raise ValueError("活动时间与超时次序矛盾")
    signal = {(False, False): "none", (True, False): "progress",
              (False, True): "request", (True, True): "both"}
    return dict(prior_signal=signal[progress is not None, request is not None], silent_us=expired-active)


def inspect(folder, identity):
    summary = (folder / "phases.txt").read_text(encoding="utf-8").splitlines()
    if not summary or summary[-1].split()[-1] != identity["fingerprint"]:
        raise ValueError(f"{folder} 指纹与对照不符")
    reports = list(rows(folder, "feedback", "seq generated_us processed_us floor delivered wire_bytes"))
    for f in rows(folder, "frames", "frame_id encoded_us settled_us verdict shown_us last_progress_us last_request_us active_us"):
        if f["verdict"] != "timeout":
            continue
        frame = int(f["frame_id"])
        published, expired, shown = int(f["encoded_us"]), int(f["settled_us"]), time(f["shown_us"])
        yield dict(**identity, frame_id=frame, published_us=published, expired_us=expired,
                   shown_us=shown, **silence(f, expired), **classify(reports, frame, published, expired, shown))


def audit(table, root):
    with table.open(encoding="utf-8", newline="") as stream:
        seen = set()
        for r in csv.DictReader(stream):
            key = r["world_hash"]
            if key in seen or r["error"] or not r["fingerprint"]:
                raise ValueError(f"对照重复或缺失 {key}")
            seen.add(key)
            identity = {k: r[k] for k in ("world_hash", "name", "seed", "fingerprint")}
            yield from inspect(root / key, identity)


def write(result, stream):
    fields = ("world_hash name seed fingerprint frame_id published_us expired_us shown_us "
              "prior_signal silent_us picture positive_before unprocessed_before "
              "first_seq first_generated_us first_wire_bytes first_processed_us").split()
    writer = csv.DictWriter(stream, fieldnames=fields, lineterminator="\n")
    writer.writeheader()
    writer.writerows(result)


if __name__ == "__main__":
    write(list(audit(Path(sys.argv[1]), Path(sys.argv[2]))), sys.stdout)
