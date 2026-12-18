import { useState } from "react";
import { getJson, problem, usePolled } from "./api.jsx";
import { Health, Load, NodeId } from "./Cluster.jsx";
import { DataTable, Metrics, PageTitle } from "./ui.jsx";

const columns = [
  ["节点"], ["区域"], ["地址", "address"], ["状态"], ["负载"], ["会话", "num"], ["最近心跳", "num"],
];

function RouteTester() {
  const [region, setRegion] = useState("");
  const [result, setResult] = useState(null);
  const [busy, setBusy] = useState(false);
  async function submit(event) {
    event.preventDefault();
    if (!region.trim() || busy) return;
    setBusy(true);
    setResult(null);
    try {
      const { node } = await getJson("/api/route?region=" + encodeURIComponent(region.trim()));
      setResult({ text: "节点 " + node.id + "（" + node.region + "）" });
    } catch (err) {
      setResult({ error: problem(err) });
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="panel">
      <h3>区域路由查询</h3>
      <form onSubmit={submit}>
        <label htmlFor="region">客户端所在区域</label>
        <div className="row">
          <input id="region" readOnly={busy} value={region} placeholder="例如 cn-east"
            onChange={e => { setRegion(e.target.value); setResult(null); }} />
          <button type="submit" className="primary" disabled={busy || !region.trim()}>{busy ? "查询中…" : "查询"}</button>
        </div>
        {result?.text && <output className="feedback success">{result.text}</output>}
        {result?.error && <p role="alert" className="feedback error">{result.error}</p>}
      </form>
    </section>
  );
}

function Security({ data }) {
  return (
    <section className="panel">
      <h3>加密策略</h3>
      <p>加密套件（按优先级）</p>
      <p className="mono">{data.crypto.join(", ") || "未配置"}</p>
      {data.cluster_auth === false && <p className="notice warning">集群心跳未认证，请在每个节点设置 <code>cluster_secret</code>。</p>}
      {data.plaintext_allowed && <p className="notice error">当前允许明文会话，仅可在可信内网使用。</p>}
    </section>
  );
}

function uptime(ms) {
  const s = Math.floor(ms / 1000);
  if (s < 60) return s + " 秒";
  if (s < 3600) return Math.floor(s / 60) + " 分钟";
  if (s < 86400) return Math.floor(s / 3600) + " 小时 " + Math.floor(s / 60 % 60) + " 分钟";
  return Math.floor(s / 86400) + " 天 " + Math.floor(s / 3600 % 24) + " 小时";
}

function Nodes({ data }) {
  const nodes = [{ ...data.node, self: true, state: "alive" }, ...data.members];
  const rows = nodes.map(n => [n.id, [
    <NodeId node={n} />, n.region, n.addr || "–", <Health state={n.state} />, <Load permille={n.load_permille} />,
    n.sessions, n.idle_ms == null ? "–" : n.idle_ms + " ms",
  ]]);
  const metrics = [["已运行", uptime(data.uptime_ms)], ["在线节点", data.alive + " / " + nodes.length]];
  if (data.signal) metrics.push(["信令在线设备", data.signal.enabled ? data.signal.online : "未启用"]);
  if (data.relay) metrics.push(["当前中继会话", data.relay.enabled ? data.relay.sessions : "未启用"]);

  return (
    <>
      <Metrics items={metrics} />
      <section className="panel">
        <h3>节点状态 <span className="muted small">版本 v{data.version}</span></h3>
        <DataTable label="节点状态" kind="status" columns={columns} rows={rows} />
      </section>
    </>
  );
}

export default function Status() {
  const poll = usePolled("/api/status");
  return (
    <>
      <PageTitle title="本节点状态" poll={poll} />
      {poll.data && (
        <>
          <Nodes data={poll.data} />
          <div className="pair">
            <RouteTester />
            <Security data={poll.data} />
          </div>
        </>
      )}
    </>
  );
}
