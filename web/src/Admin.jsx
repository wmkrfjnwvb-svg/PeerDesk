import { useRef, useState } from "react";
import { MOCK, postAdmin, problem, TokenError } from "./api.jsx";
import { Icon, PageTitle } from "./ui.jsx";

const KEY = "peerdesk.adminToken";

function readToken() {
  if (MOCK) return "";
  try { return sessionStorage.getItem(KEY) || ""; } catch { return ""; }
}

function writeToken(value) {
  if (MOCK) return;
  try {
    if (value) sessionStorage.setItem(KEY, value);
    else sessionStorage.removeItem(KEY);
  } catch { /* 受限浏览器只在内存中保留。 */ }
}

function validAddress(value) {
  const parts = /^(\[[0-9a-f:.%]+\]|[\d.]+):(\d+)$/i.exec(value);
  if (!parts || Number(parts[2]) > 65535) return false;
  if (parts[1].startsWith("[")) return parts[1].includes(":");
  const octets = parts[1].split(".");
  return octets.length === 4 && octets.every(part => /^(0|[1-9]\d{0,2})$/.test(part) && Number(part) < 256);
}

function Issued({ value, dismiss }) {
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState(false);
  async function copy() {
    try {
      await navigator.clipboard.writeText(value.token);
      setCopied(true);
      setError(false);
    } catch {
      setCopied(false);
      setError(true);
    }
  }
  return (
    <div className="issued">
      <p role="status" className="success">已签发会员令牌</p>
      <p>账户 <span className="mono">{value.account}</span></p>
      <p className="notice warning">令牌只显示这一次。切换页面或刷新后无法找回，请立即保存。</p>
      <code className="token">{value.token}</code>
      <div className="row">
        <button onClick={copy} type="button"><Icon name="copy" />{copied ? "已复制" : "复制"}</button>
        <button onClick={dismiss} type="button">我已保存</button>
      </div>
      {error && <p className="feedback error" role="alert">复制失败，请手动选中令牌复制。</p>}
    </div>
  );
}

function Feedback({ error, id }) {
  return error && <p id={id} role="alert" className="feedback error">{error}</p>;
}

export default function Admin({ busy, setBusy }) {
  const [token, setToken] = useState(readToken);
  const [addr, setAddr] = useState("");
  const [quota, setQuota] = useState("");
  const [error, setError] = useState({});
  const [joined, setJoined] = useState("");
  const [issued, setIssued] = useState(null);
  const tokenInput = useRef(null);
  const addressInput = useRef(null);
  const quotaInput = useRef(null);

  function changeToken(value) {
    setToken(value);
    writeToken(value);
    setError({});
    setJoined("");
  }

  function reject(field, message) {
    setError({ [field]: message });
    const input = { token: tokenInput, addr: addressInput, quota: quotaInput }[field];
    input.current.focus();
  }

  async function submit(event, field) {
    event.preventDefault();
    if (busy) return;
    const peer = field === "addr";
    if (peer) setJoined("");
    if (!token.trim()) return reject("token", "请先填写管理令牌。");
    if (peer && !validAddress(addr.trim())) return reject(field, "请填写 IP 地址和端口，例如 192.0.2.8:7946。");
    if (!peer && (!/^\d+$/.test(quota) || !Number.isSafeInteger(Number(quota)))) {
      return reject(field, "请输入非负整数。数值过大时，请减小额度。");
    }
    setError({});
    setBusy(field);
    try {
      if (peer) {
        await postAdmin("/api/peers", token.trim(), { addr: addr.trim() });
        setJoined(addr.trim());
        setAddr("");
      } else {
        const value = await postAdmin("/api/accounts", token.trim(), { quota_gb: Number(quota) });
        setIssued(value);
      }
    } catch (err) {
      reject(err instanceof TokenError ? "token" : field, problem(err));
    } finally {
      setBusy(null);
    }
  }

  return (
    <>
      <PageTitle title="管理操作" />
      <section className="panel">
        <label htmlFor="admin-token">管理令牌</label>
        <div className="row">
          <input id="admin-token" ref={tokenInput} type="password" autoComplete="off" value={token}
            readOnly={!!busy} onChange={e => changeToken(e.target.value)} aria-invalid={!!error.token}
            aria-describedby={error.token ? "token-error" : "token-help"} />
          <button type="button" disabled={!!busy || !token} onClick={() => changeToken("")}>清除令牌</button>
        </div>
        <Feedback error={error.token} id="token-error" />
        <p className="hint" id="token-help">
          {MOCK ? "演示时请使用任意测试值，请勿输入真实令牌。" : "使用此节点配置的 admin_token。仅在当前标签页保存，可随时清除。"}
        </p>
      </section>
      <Users token={token} busy={busy} setBusy={setBusy} />
      <div className="pair">
        <section className="panel">
          <h3>加入节点</h3>
          <form onSubmit={e => submit(e, "addr")}>
            <label htmlFor="address">节点地址</label>
            <div className="row">
              <input id="address" ref={addressInput} value={addr} readOnly={!!busy} spellCheck="false"
                placeholder="192.0.2.8:7946" aria-describedby={error.addr ? "address-error" : "address-help"}
                aria-invalid={!!error.addr} onChange={e => { setAddr(e.target.value); setJoined(""); setError({}); }} />
              <button className="primary" disabled={!!busy}>{busy === "addr" ? "加入中…" : "加入"}</button>
            </div>
            <Feedback error={error.addr} id="address-error" />
            <p className="hint" id="address-help">使用集群通信端口。IPv6 地址请加方括号，如 [2001:db8::2]:7946。</p>
            {joined && <p role="status" className="feedback success">已加入节点 {joined}</p>}
          </form>
        </section>
        <section className="panel">
          <h3>签发会员令牌</h3>
          {issued ? <Issued value={issued} dismiss={() => { setIssued(null); setQuota(""); }} /> : (
            <form onSubmit={e => submit(e, "quota")}>
              <label htmlFor="quota">每月流量额度（GB）</label>
              <div className="row">
                <input id="quota" ref={quotaInput} inputMode="numeric" value={quota} readOnly={!!busy}
                  aria-invalid={!!error.quota} aria-describedby={error.quota ? "quota-error" : "quota-help"}
                  onChange={e => { setQuota(e.target.value); setError({}); }} />
                <button disabled={!!busy}>{busy === "quota" ? "签发中…" : "签发"}</button>
              </div>
              <Feedback error={error.quota} id="quota-error" />
              <p className="hint" id="quota-help">填写 0 表示不限制中继流量。签发后请立即保存令牌。</p>
            </form>
          )}
        </section>
      </div>
    </>
  );
}

function Users({ token, busy, setBusy }) {
  const [action, setAction] = useState("add");
  const [name, setName] = useState("");
  const [pass, setPass] = useState("");
  const [result, setResult] = useState("");
  const labels = { add: "创建账号", reset: "重置密码", remove: "删除账号" };
  async function submit(event) {
    event.preventDefault();
    if (!token.trim()) return setResult("请先填写管理令牌。");
    if (action === "remove" && !window.confirm("将删除该账号和它保存的远控密码，无法撤销。继续吗？")) return;
    setBusy("user");
    setResult("");
    try {
      await postAdmin("/api/users", token.trim(), { action, username: name.trim(), password: action === "remove" ? "" : pass });
      setResult(labels[action] + "成功");
      setName("");
      setPass("");
    } catch (e) {
      setResult(problem(e));
    } finally {
      setBusy(null);
    }
  }
  return <section className="panel">
    <h3>自建客户端账号</h3>
    <p className="hint">创建首个账号后，发起连接需要登录此节点。客户端使用普通账号，管理令牌仅用于此页面。删除最后一个账号后仍需登录。</p>
    <form onSubmit={submit}>
      <div className="row">
        <select aria-label="账号操作" value={action} disabled={!!busy}
          onChange={e => { setAction(e.target.value); setPass(""); setResult(""); }}>
          {Object.entries(labels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
        </select>
        <input aria-label="自建用户名" placeholder="用户名" autoComplete="off" value={name}
          onChange={e => setName(e.target.value)} maxLength={40} required disabled={!!busy}/>
        {action !== "remove" && <input type="password" autoComplete="new-password" aria-label="自建登录密码"
          placeholder="至少 10 个字符" value={pass} onChange={e => setPass(e.target.value)}
          minLength={10} maxLength={128} disabled={!!busy} required/>}
        <button className="primary" disabled={!!busy}>{labels[action]}</button>
      </div>
      {result && <p role="status" className="feedback">{result}</p>}
    </form>
  </section>;
}
