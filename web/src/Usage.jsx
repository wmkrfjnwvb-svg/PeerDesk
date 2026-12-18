import { useState } from "react";
import { formatBytes, formatYuan, usePolled } from "./api.jsx";
import { DataTable, PageTitle } from "./ui.jsx";

const FREE_ACCOUNT = "0000000000000000";
const columns = [
  ["账户"], ["本节点流量", "num"], ["全集群流量", "num"], ["会话数", "num"], ["金额（本节点）", "num"],
];

function currentMonth() {
  const d = new Date();
  return d.getFullYear() + "-" + String(d.getMonth() + 1).padStart(2, "0");
}

function UsageTable({ accounts }) {
  const sum = key => accounts.reduce((n, account) => n + account[key], 0);
  if (!accounts.length) return <p className="empty">所选月份暂无中继用量，请尝试其他月份。</p>;
  const rows = accounts.map(a => [a.account, [
    a.account === FREE_ACCOUNT ? "免费用户（公共）" : <span className="mono">{a.account}</span>,
    formatBytes(a.bytes), formatBytes(a.cluster_bytes), a.sessions, formatYuan(a.cents),
  ]]);
  const total = ["合计", formatBytes(sum("bytes")), formatBytes(sum("cluster_bytes")),
    sum("sessions"), formatYuan(sum("cents"))];
  return <DataTable label="账户用量" kind="usage" columns={columns} rows={rows} total={total} />;
}

export default function Usage() {
  const [month, setMonth] = useState(currentMonth);
  const poll = usePolled("/api/usage?month=" + month.replace("-", ""));
  const data = poll.data;
  const free = data?.free;

  return (
    <>
      <PageTitle title="中继用量与计费" poll={poll} />
      <section className="panel">
        <div className="toolbar">
          <label>月份 <input type="month" value={month} onChange={e => setMonth(e.target.value || currentMonth())} /></label>
          {data && <span className="muted">本节点 {data.node} · 单价 {formatYuan(data.price_cents_per_gb)}/GB</span>}
        </div>
        {data && <UsageTable accounts={data.accounts} />}
      </section>
      {free && (
        <section className="panel">
          <h3>免费集群限额</h3>
          <p>每台客户端每 {Math.round(free.window_secs / 60)} 分钟可用 {formatBytes(free.limit_bytes)}，
            当前有 {free.limited_now} 台客户端被限流。</p>
        </section>
      )}
    </>
  );
}
