"""检查 H.264 职责表。锁定设计的读写边界，不声称已检查 Rust 的运行时行为。"""
from dataclasses import dataclass
from pathlib import Path

DESIGN = Path(__file__).resolve().parents[1] / 'docs/roadmap/00-h264-ownership.md'


@dataclass(frozen=True)
class Role:
    name: str
    side: str
    current: tuple[str, ...]
    previous: tuple[str, ...]
    outputs: tuple[str, ...]


def topics(value):
    return () if value == '—' else tuple(value.split())


def read_contract():
    part = DESIGN.read_text(encoding='utf-8').split('<!-- ownership:start -->')[1]
    lines = part.split('<!-- ownership:end -->')[0].strip().splitlines()[2:]
    roles = []
    for line in lines:
        name, side, task, current, previous, output, prohibited = line.strip('|').split('|')
        if not task or not prohibited or not topics(output):
            raise ValueError(f'{name} 缺职责、输出或禁止项')
        roles.append(Role(name, side, topics(current), topics(previous), topics(output)))
    return roles


def writers(roles):
    owners = {}
    for role in roles:
        for topic in role.outputs:
            if topic in owners:
                raise ValueError(f'{topic} 重复发布 {owners[topic].name} / {role.name}')
            owners[topic] = role
    return owners


def check_inputs(role, owners, ready):
    for topic in role.current + role.previous:
        if topic.startswith('@'):
            if topic in role.current:
                raise ValueError(f'{role.name} 外部事件不能作为同轮输出')
            continue
        if topic not in owners:
            raise ValueError(f'{role.name} 读取未定义输出 {topic}')
        source = owners[topic]
        if source.side == '观':
            raise ValueError(f'{role.name} 读取观测端输出 {topic}')
        if source.side != role.side and role.side != '观':
            if (topic, role.name) not in {('report', 'FeedbackIn'), ('datagram', 'RxIngress')}:
                raise ValueError(f'{role.name} 非法跨端读取 {topic}')
        if topic in role.current and topic not in ready:
            raise ValueError(f'{role.name} 同轮读取尚未发布的 {topic}')


def validate(roles):
    owners = writers(roles)
    if len(roles) != len(PERMISSIONS) or {r.name for r in roles} != PERMISSIONS.keys():
        raise ValueError('职责表缺少模块或模块重复')
    ready = set()
    for role in roles:
        side, outputs, current, previous = PERMISSIONS[role.name]
        if role.side != side or role.outputs != topics(outputs):
            raise ValueError(f'{role.name} 发布职责变更')
        check_inputs(role, owners, ready)
        if role.current != topics(current) or role.previous != topics(previous):
            raise ValueError(f'{role.name} 读取授权变更')
        ready.update(role.outputs)
    return owners


# 评审基线。端、独占写入、同轮读取、上次提交值或外部事件。变更须单独说明影响。
PERMISSIONS = {
    'RxIngress': ('收', 'arrival', '—', 'datagram'),
    'Reassembly': ('收', 'assembly holes', 'arrival', 'report'),
    'Decode': ('收', 'decoded', 'assembly', '@decoder'),
    'Present': ('收', 'shown', 'decoded', '@present'),
    'FeedbackOut': ('收', 'report', 'arrival holes assembly decoded shown', '@feedback_tick @feedback_io'),
    'FeedbackIn': ('发', 'receipts gaps arrival_map progress path_sample stages', '—', 'report @route @caps'),
    'Source': ('发', 'demand limits', '—', '@source @caps'),
    'PacketLedger': ('发', 'attempts packet_samples', 'arrival_map', 'sent'),
    'Flight': ('发', 'flight settlement', 'receipts progress gaps attempts', 'published sent @expiry @route'),
    'Reference': ('发', 'reference', 'settlement stages flight', 'published'),
    'Estimator': ('发', 'estimate', 'packet_samples path_sample', 'job queue supply @rtt @route @control_tick'),
    'LinkState': ('发', 'condition', 'estimate', '@route @control_tick'),
    'RateControl': ('发', 'target window pace_limit', 'estimate condition limits', '@control_tick'),
    'Repair': ('发', 'repair_intent', 'gaps progress attempts flight reference', 'published queue @rtt @retry'),
    'Protection': ('发', 'fec_intent', 'condition estimate reference', '—'),
    'Probe': ('发', 'probe_intent', 'condition estimate reference demand', 'sent @control_tick'),
    'Allocator': ('发', 'media_rate fec_credit repair_credit probe_credit send_credit', 'target window pace_limit repair_intent fec_intent probe_intent attempts', 'queue sent job encoded'),
    'FrameRate': ('发', 'interval', 'media_rate demand limits stages', 'supply'),
    'Resolution': ('发', 'dimensions', 'media_rate interval reference demand limits stages', 'supply'),
    'FrameBudget': ('发', 'frame_budget', 'media_rate interval dimensions', '—'),
    'Admission': ('发', 'job', 'reference flight demand frame_budget dimensions interval fec_credit stages', 'queue @capture'),
    'Encoder': ('发', 'encoded supply', 'job', '@encoded'),
    'Packetizer': ('发', 'published fragments', 'encoded', '—'),
    'Arbiter': ('发', 'order', 'fragments repair_intent probe_intent repair_credit probe_credit send_credit reference settlement attempts', 'queue sent'),
    'Pacer': ('发', 'queue dispatch', 'order pace_limit', '@pacing_tick sent'),
    'Transport': ('发', 'sent datagram', 'dispatch', '@transport'),
    'Quality': ('观', 'quality', 'shown sent arrival decoded settlement', '@truth'),
}


if __name__ == '__main__':
    entries = read_contract()
    outputs = validate(entries)
    print(f'{len(entries)} 个模块，{len(outputs)} 个独占输出，职责与读写边界一致')
