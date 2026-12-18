import { usePolled } from "./api.jsx";
import { DataTable, Metrics, PageTitle } from "./ui.jsx";

const STATES = { alive: "在线", suspect: "心跳异常", dead: "离线" };
const ROLES = [["paid", "付费集群"], ["free", "免费集群"]];
const columns = [
  ["节点", "id"], ["区域"], ["状态", "health"], ["集群地址", "address"],
  ["信令", "address"], ["中继", "address"], ["负载", "load"], ["会话", "num"],
];

export function Health({ state }) {
  const known = Object.hasOwn(STATES, state);
  return <span className={"health-label " + (known ? state : "")}>{known ? STATES[state] : "状态未知"}</span>;
}

export function NodeId({ node }) {
  return <>{node.id}{node.self && <span className="tag">本节点</span>}</>;
}

export function Load({ permille }) {
  if (!Number.isFinite(permille)) return "–";
  const pct = Math.round(permille / 10);
  const level = permille >= 900 ? "dead" : permille >= 700 ? "suspect" : "alive";
  return (
    <span className={"meter " + level}>
      <span className="track" aria-hidden="true"><span style={{ width: Math.min(pct, 100) + "%" }} /></span>
      {pct}%
    </span>
  );
}

function Group({ title, nodes }) {
  const rows = nodes.map(n => [n.id, [
    <NodeId node={n} />, n.region, <Health state={n.state} />, n.addr || "–", n.signal || "未启用",
    n.relay || "未启用", <Load permille={n.load_permille} />, n.sessions,
  ]]);
  return (
    <section className="panel">
      <h3>{title} <span className="muted small">{nodes.length} 台</span></h3>
      {nodes.length ? <DataTable label={title} kind="cluster" columns={columns} rows={rows} />
        : <p className="empty">暂无节点。请检查节点角色或在管理操作中加入节点。</p>}
    </section>
  );
}

export default function Cluster() {
  const poll = usePolled("/api/cluster");
  const nodes = poll.data?.nodes ?? [];
  const other = nodes.filter(n => !ROLES.some(([key]) => n.role === key));
  const counts = Object.entries(STATES).map(([key, label]) =>
    [label, nodes.filter(n => n.state === key).length, key]
  );
  return (
    <>
      <PageTitle title="集群总览" poll={poll} />
      {poll.data && (
        <>
          <Metrics items={[["全部节点", nodes.length, "nodes"], ...counts]} />
          {ROLES.map(([key, label]) =>
            <Group key={key} title={label} nodes={nodes.filter(n => n.role === key)} />
          )}
          {other.length > 0 && <Group title="未分类" nodes={other} />}
        </>
      )}
    </>
  );
}
