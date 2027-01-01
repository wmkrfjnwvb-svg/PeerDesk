import { useState, useSyncExternalStore } from "react";
import { MOCK } from "./api.jsx";
import { Icon } from "./ui.jsx";
import Admin from "./Admin.jsx";
import Cluster from "./Cluster.jsx";
import Usage from "./Usage.jsx";
import Status from "./Status.jsx";
import logo from "../../crates/client/assets/window-icon.png";

const TABS = [
  ["cluster", "集群总览"],
  ["usage", "中继用量与计费"],
  ["admin", "管理操作"],
  ["status", "本节点状态"],
];

const rail = window.matchMedia("(min-width: 74rem)");
function watchLayout(listener) {
  rail.addEventListener("change", listener);
  return () => rail.removeEventListener("change", listener);
}

function initialTab() {
  if (window.location.pathname === "/admin") return "admin";
  try {
    const saved = sessionStorage.getItem("peerdesk.tab");
    if (TABS.some(([key]) => key === saved)) return saved;
  } catch { /* 浏览器禁止存储时仍可使用。 */ }
  return "cluster";
}

// 方向键只移动焦点，Enter 或空格才切页。浏览其他页签时不丢掉一次性令牌。
function navigate(event, index) {
  const vertical = event.currentTarget.parentElement.getAttribute("aria-orientation") === "vertical";
  const arrows = vertical ? { ArrowUp: index - 1, ArrowDown: index + 1 } : {};
  const next = { ...arrows, ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: TABS.length - 1 }[event.key];
  if (next == null) return;
  event.preventDefault();
  event.currentTarget.parentElement.children[(next + TABS.length) % TABS.length].focus();
}

export default function App() {
  const vertical = useSyncExternalStore(watchLayout, () => rail.matches);
  const [tab, setTab] = useState(initialTab);
  // 令牌只在响应里出现一次。提交期间不卸载管理表单，也不允许重复提交。
  const [busy, setBusy] = useState(null);
  const views = {
    cluster: <Cluster />, usage: <Usage />, status: <Status />,
    admin: <Admin busy={busy} setBusy={setBusy} />,
  };
  function pick(key) {
    if (key === tab) return;
    if (vertical) window.scrollTo(0, 0);
    setTab(key);
    try { sessionStorage.setItem("peerdesk.tab", key); } catch { /* 仅在当前页面保留选择。 */ }
  }

  return (
    <>
      <a className="skip" href="#content">跳到主要内容</a>
      <header className={vertical ? "rail" : undefined}>
        <div className="wrap mast">
          <h1><img src={logo} alt="" width="36" height="36" />PeerDesk <span>管理中心</span></h1>
          <div className="tabs" role="tablist" aria-orientation={vertical ? "vertical" : "horizontal"} aria-label="管理页面">
            {TABS.map(([key, title], index) => (
              <button key={key} role="tab" id={"tab-" + key} aria-controls={"view-" + key}
                disabled={!!busy && tab !== key} aria-selected={tab === key} tabIndex={tab === key ? 0 : -1}
                onClick={() => pick(key)} onKeyDown={e => navigate(e, index)}>
                <Icon name={key} />{title}
              </button>
            ))}
          </div>
        </div>
      </header>
      <main className="wrap" id="content" tabIndex={-1}>
        {MOCK && <p className="notice warning">演示数据 · 未连接服务器，操作不会生效。</p>}
        {TABS.map(([key]) => (
          <div key={key} role="tabpanel" id={"view-" + key} aria-labelledby={"tab-" + key} hidden={tab !== key}>
            {tab === key && views[key]}
          </div>
        ))}
      </main>
    </>
  );
}
