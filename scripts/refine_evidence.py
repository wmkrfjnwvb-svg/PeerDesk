"""核对拒绝的 H.264 静止细化与独立副本的同一次提交。"""


def events(lines):
    return [dict(item.split("=", 1) for item in line.split()) for line in lines]


def matched(before, after, attempts):
    return []
