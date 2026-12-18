import { useEffect, useState } from "react";

export const REFRESH_MS = 5000;

// ?mock=1 时用内置样例数据，不发请求，方便没有服务端时检查界面。
export const MOCK = (() => {
  try {
    return new URLSearchParams(window.location.search).get("mock") === "1";
  } catch {
    return false;
  }
})();

const NOW = 1795249805123;
const MOCK_DATA = {
  "/api/status": {
    version: "0.1.0",
    uptime_ms: 86400000,
    alive: 2,
    cluster_auth: true,
    signal: { enabled: true, online: 22 },
    relay: { enabled: true, sessions: 3, bytes: 120000000, dropped: 0 },
    plaintext_allowed: false,
    crypto: ["aes-256-gcm", "chacha20-poly1305"],
    node: { id: 1, region: "cn-east", addr: "10.0.0.1:7946", load_permille: 120, sessions: 3 },
    members: [
      { id: 2, region: "cn-north", addr: "10.0.0.2:7946", load_permille: 760, sessions: 41, state: "alive", idle_ms: 310 },
      { id: 3, region: "us-west", addr: "10.0.1.3:7946", load_permille: 940, sessions: 88, state: "suspect", idle_ms: 4200 },
      { id: 4, region: "eu-west", addr: "10.0.2.4:7946", load_permille: 0, sessions: 0, state: "dead", idle_ms: 93000 },
    ],
  },
  "/api/cluster": {
    self: 1,
    generated_ms: NOW,
    nodes: [
      { id: 1, region: "cn-east", role: "paid", state: "alive", addr: "10.0.0.1:7946", signal: "203.0.113.1:4433", relay: "203.0.113.1:3478", load_permille: 120, sessions: 3, self: true },
      { id: 2, region: "cn-north", role: "paid", state: "alive", addr: "10.0.0.2:7946", signal: "203.0.113.2:4433", relay: "203.0.113.2:3478", load_permille: 760, sessions: 41 },
      { id: 3, region: "us-west", role: "free", state: "suspect", addr: "10.0.1.3:7946", signal: "198.51.100.3:4433", relay: "198.51.100.3:3478", load_permille: 940, sessions: 88 },
      { id: 4, region: "eu-west", role: "free", state: "dead", addr: "10.0.2.4:7946", signal: "198.51.100.4:4433", relay: "198.51.100.4:3478", load_permille: 0, sessions: 0 },
    ],
  },
  "/api/usage": {
    month: 202611,
    node: 1,
    price_cents_per_gb: 80,
    accounts: [
      { account: "abcdef0123456789", bytes: 123456789, sessions: 2, cents: 10, cluster_bytes: 456789012 },
      { account: "1122334455667788", bytes: 85899345920, sessions: 17, cents: 6400, cluster_bytes: 214748364800 },
      { account: "0000000000000000", bytes: 5368709120, sessions: 52, cents: 0, cluster_bytes: 9663676416 },
    ],
    free: { window_secs: 600, limit_bytes: 200000000, limited_now: 2 },
  },
};

export function formatBytes(n) {
  if (!Number.isFinite(n)) return "–";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i += 1;
  }
  return `${i === 0 ? v : v.toFixed(v >= 100 ? 0 : 2)} ${units[i]}`;
}

export function formatYuan(cents) {
  if (!Number.isFinite(cents)) return "–";
  return `¥${(cents / 100).toFixed(2)}`;
}

export class TokenError extends Error {}

// 只访问同源 API。管理请求不跟随重定向，也不自动重试。
async function request(path, options) {
  const timeout = AbortSignal.timeout?.(15000);
  const signal = options.signal && timeout && AbortSignal.any
    ? AbortSignal.any([options.signal, timeout]) : options.signal ?? timeout;
  const res = await fetch(path, { ...options, signal, redirect: "error", cache: "no-store" });
  if (!res.ok) {
    if (res.status === 401) throw new TokenError("管理令牌不对，请核对后重试。");
    if (res.status === 403) throw new Error("此节点不允许管理操作，请检查 admin_token 配置。");
    if (res.status === 404 && path.startsWith("/api/route?")) throw new Error("该区域没有可用节点，请检查节点状态。");
    const body = await res.json().catch(() => null);
    const detail = typeof body?.error === "string" ? " · " + body.error : "";
    throw new Error("请求失败（HTTP " + res.status + "）" + detail);
  }
  return res.json().catch(() => null);
}

export function problem(err) {
  if (err.name === "TimeoutError") return "请求超时，请检查网络连接。";
  if (err instanceof TypeError) return "无法连接服务器，请检查网络和管理端口。";
  return err.message;
}

export async function getJson(path, signal) {
  const [key, query] = path.split("?");
  if (MOCK && key === "/api/route") return { node: { id: 1, region: "cn-east" } };
  const data = MOCK ? MOCK_DATA[key] : await request(path, { signal });
  const month = Number(new URLSearchParams(query).get("month"));
  const result = MOCK && month ? { ...data, month } : data;
  if (!validReply(key, result, month)) throw new Error("服务器返回的数据不完整或与查询不符，请核对服务端版本。");
  return result;
}

function validNode(node) {
  return Number.isFinite(node?.id) && typeof node.region === "string" && typeof node.addr === "string"
    && Number.isFinite(node.load_permille) && Number.isFinite(node.sessions);
}

function validAccount(row) {
  return typeof row?.account === "string" &&
    [row.bytes, row.cluster_bytes, row.sessions, row.cents].every(Number.isFinite);
}

function validReply(path, data, month) {
  if (path === "/api/cluster") return Array.isArray(data?.nodes) && data.nodes.every(validNode);
  if (path === "/api/usage") {
    return Array.isArray(data?.accounts) && data.accounts.every(validAccount) && (!month || data.month === month);
  }
  if (path === "/api/status") {
    return validNode(data?.node) && Array.isArray(data.members) && data.members.every(validNode)
      && Array.isArray(data.crypto) && Number.isFinite(data.uptime_ms) && Number.isFinite(data.alive);
  }
  return Number.isFinite(data?.node?.id) && typeof data.node.region === "string";
}

export async function postAdmin(path, token, payload) {
  const issue = path === "/api/accounts";
  if (MOCK) return issue ? { account: "abcdef0123456789", token: "pdk1-MOCK-TOKEN-示例" } : { ok: true };
  const body = await request(path, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
    body: JSON.stringify(payload),
  });
  const accepted = issue
    ? typeof body?.token === "string" && body.token && typeof body.account === "string" && body.account
    : body?.ok === true;
  if (!accepted) throw new Error("服务器返回的数据不完整，请先核对操作结果。");
  return body;
}

// 同一查询失败时保留上次成功值。切换月份时旧数据立即失效，卸载或重试时中止旧请求。
export function usePolled(path) {
  const [state, setState] = useState(null);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    let timer;
    const load = async () => {
      try {
        const data = await getJson(path, controller.signal);
        if (!controller.signal.aborted) setState({ path, data, revision, updated: new Date() });
      } catch (err) {
        if (controller.signal.aborted) return;
        setState(prev => ({
          ...(prev?.path === path ? prev : {}), path, revision, error: problem(err),
        }));
      }
      if (!controller.signal.aborted && !MOCK) timer = setTimeout(load, REFRESH_MS);
    };
    load();
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [path, revision]);
  const current = state?.path === path ? state : null;
  return {
    ...current, loading: current?.revision !== revision,
    refresh: () => setRevision(n => n + 1),
  };
}
