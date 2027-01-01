import { MOCK, REFRESH_MS } from "./api.jsx";

const paths = {
  cluster: "M3 3h7v6H3zM14 3h7v6h-7zM8 15h8v6H8zM6.5 9v3h11V9M12 12v3",
  usage: "M4 3v17h17M9 15v-4m5 4V5m5 10V8",
  admin: "M14 11a6 6 0 1 0-1.8-5.8L3 14.5V21h6v-4h4v-4zM17 6.8v.4",
  status: "M2 12h5l3-9 4 18 3-9h5",
  refresh: "M20 10A8 8 0 1 0 19 16M20 4v6h-6",
  nodes: "M3 4h18v6H3zM3 14h18v6H3zM7 7h1m-1 10h1",
  alive: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM8 12l3 3 5-6",
  suspect: "M12 3 1.5 21h21ZM12 10v4m0 3v.2",
  dead: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM8 12h8",
  unknown: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM9 9a3 3 0 1 1 4 3q-1 0-1 2m0 3v.1",
  copy: "M8 8h13v13H8zM4 16H3V3h13v1",
};

export function Icon({ name }) {
  return <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round"><path d={paths[name]} /></svg>;
}

export function PageTitle({ title, poll }) {
  return (
    <>
      <div className="page-title">
        <h2>{title}</h2>
        {poll && !MOCK && (
          <div className="refresh muted">
            <span>{poll.updated && poll.updated.toLocaleTimeString("zh-CN") + " 更新 · "}
              <span className="cadence">每 {REFRESH_MS / 1000} 秒刷新</span>
            </span>
            <button onClick={poll.refresh} disabled={poll.loading}>
              <Icon name="refresh" />{poll.loading ? "刷新中…" : "刷新"}
            </button>
          </div>
        )}
      </div>
      {poll?.error && <p role="alert" className="notice error">
        {poll.error}{poll.data ? " 下方显示上次成功刷新的数据。" : " 正在自动重试。"}
      </p>}
      {poll?.loading && !poll.data && <p className="muted" role="status">正在读取{title}…</p>}
    </>
  );
}

export function Metrics({ items }) {
  return (
    <dl className="metrics panel">
      {items.map(([name, value, icon]) => (
        <div key={name}>
          <dt>{icon && <span className={"emblem " + icon}><Icon name={icon} /></span>}{name}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

function address(text) {
  if (typeof text !== "string") return "–";
  if (!text.includes("]")) return text;
  // 允许 IPv6 在分组之间换行，不向复制结果插入空格或不可见字符。
  return text.split(":").map((part, i) =>
    <span key={i}>{i > 0 && <>:<wbr /></>}{part}</span>
  );
}

// 表头和紧凑布局的字段名共享同一份定义。保留 table、th、scope，视觉重排不改变阅读顺序。
export function DataTable({ label, columns, rows, total, kind }) {
  const cells = (values, Tag) => values.map((value, i) => {
    const [name, className] = columns[i];
    return (
      <Tag key={name} className={className}>
        <span className="cell-label" aria-hidden="true">{name}</span>
        <div className="cell">{className === "address" ? address(value) : value}</div>
      </Tag>
    );
  });
  return (
    <table aria-label={label} className={kind}>
      <thead><tr>{columns.map(([name, className]) =>
        <th scope="col" className={className} key={name}>{name}</th>
      )}</tr></thead>
      <tbody>{rows.map(([id, values]) => <tr key={id}>{cells(values, "td")}</tr>)}</tbody>
      {total && <tfoot><tr>{cells(total, "td")}</tr></tfoot>}
    </table>
  );
}
