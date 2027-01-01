import { useState } from "react";
import { usePolled } from "./api.jsx";
import { DataTable, Icon, PageTitle } from "./ui.jsx";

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
  const [filter, select] = useState("nodes");
  const status = n => Object.hasOwn(STATES, n.state) ? n.state : "unknown";
  const options = [["nodes", "全部节点"], ...Object.entries(STATES)];
  if (nodes.some(n => status(n) === "unknown") || filter === "unknown") {
    options.push(["unknown", "状态未知"]);
  }
  const visible = filter === "nodes" ? nodes : nodes.filter(n => status(n) === filter);
  const groups = [...ROLES, ["other", "未分类"]].map(([key, title]) => {
    const members = visible.filter(n => key === "other"
      ? !ROLES.some(([role]) => role === n.role) : n.role === key);
    return { key, title, members };
  });
  return (
    <>
      <PageTitle title="集群总览" poll={poll} />
      {poll.data && (
        <>
          <div className="node-filters panel" role="group" aria-label="按节点状态筛选">
            {options.map(([key, label]) => {
              const count = key === "nodes" ? nodes.length : nodes.filter(n => status(n) === key).length;
              return (
                <button key={key} aria-pressed={filter === key} onClick={() => select(key)}
                  aria-label={label + " " + count}>
                  <span className={key}><Icon name={key} />{label}</span>
                  <strong>{count}</strong>
                </button>
              );
            })}
          </div>
          {filter !== "nodes" && !visible.length &&
            <p className="empty" role="status">没有符合条件的节点。选择“全部节点”可查看整个集群。</p>}
          {groups.map(({ key, title, members }) =>
            (members.length > 0 || (key !== "other" && filter === "nodes")) &&
              <Group key={key} title={title} nodes={members} />
          )}
        </>
      )}
    </>
  );
}
