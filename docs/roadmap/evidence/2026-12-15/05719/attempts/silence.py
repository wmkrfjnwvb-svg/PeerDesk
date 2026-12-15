"""到期样本的接收端真值和反向包丢失。此表只能复盘，不是发送端信息源。"""

import sys
from pathlib import Path

from first import frame, next_picture, session
from verify import HERE, read, require, save

SWITCH = 10_999_890


def expired(folder, label):
    for seed in range(1, 13):
        d = folder / f"s{seed}"
        if not d.is_dir() and label == "coded":
            continue
        feedback = read(d / "feedback.csv")
        for row in read(d / "frames.csv"):
            if row["verdict"] != "timeout":
                continue
            f = int(row["frame_id"])
            at = int(row["settled_us"])
            receipts = []
            for report in feedback:
                age = int(report["floor"]) - f
                if int(report["generated_us"]) > at or not 0 <= age < 32:
                    continue
                if (int(report["delivered"]) >> age) & 1:
                    require(
                        report["processed_us"] == "NA", "回执到过发送端，需单独追踪"
                    )
                    receipts.append(report["seq"])
            require(receipts, "未找到实际肯定回执")
            yield {
                "variant": label,
                "seed": seed,
                "frame": f,
                "shown_us": row["shown_us"],
                "expiry_us": at,
                "lost_receipts": "|".join(receipts),
            }


def switch(folder, version):
    t = session(folder)
    f = frame(t, "196")
    require(f["shown_us"] == "10534909", "第 196 帧显示时间变化")
    (receipt,) = (r for r in read(folder / "feedback.csv") if r["seq"] == "240")
    require(
        receipt["floor"] == "196" and int(receipt["delivered"]) & 1, "反馈没有确认 196"
    )
    when = next_picture(t, SWITCH)
    (shown,) = (r for r in t.frames if r["shown_us"] == str(when))
    first = next(r for r in t.frames if int(r["captured_us"]) >= SWITCH)
    return {
        "case": version,
        "receipt_processed": receipt["processed_us"],
        "outcome": f["verdict"],
        "settled_us": f["settled_us"],
        "key_197": frame(t, "197")["key"],
        "first": first["frame_id"],
        "capture_delay": int(first["captured_us"]) - SWITCH,
        "shown": shown["frame_id"],
        "bytes": shown["payload_bytes"],
        "luma_db": shown["luma_psnr_db"],
        "wait_us": when - SWITCH,
        "fingerprint": t.fingerprint,
    }


def run(old, new, trial, restored, coded, dest):
    dest.mkdir()
    timeouts = [
        r
        for folder, label in [(old, "base"), (new, "coded"), (trial, "bytes")]
        for r in expired(folder, label)
    ]
    save(dest / "silence.csv", timeouts)
    records = [
        switch(folder, name)
        for folder, name in [
            (trial / "s5", "bytes"),
            (restored, "restored"),
            (coded, "restored_with_coding"),
        ]
    ]
    a, b, c = records
    require(
        a["receipt_processed"] == "NA" and a["outcome"] == "timeout", "没有复现超时"
    )
    require(
        b["receipt_processed"] == c["receipt_processed"] == "10566387", "恢复时刻不符"
    )
    require(
        all(
            b[k] == c[k]
            for k in ("first", "bytes", "luma_db", "shown", "capture_delay")
        ),
        "校验对照输入不同",
    )
    save(dest / "restored.csv", records)
    for name in ["silence.csv", "restored.csv"]:
        if (HERE / name).exists():
            require(read(HERE / name) == read(dest / name), "与归档不一致 " + name)


if __name__ == "__main__":
    run(*map(Path, sys.argv[1:]))
