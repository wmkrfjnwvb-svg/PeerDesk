// 浏览器只读取构建产物及本文件的测试数据。没有本地监听服务，不使用 Vite 的 /api 代理。
import { chromium } from "playwright-core";
import { existsSync } from "node:fs";
import { readdir } from "node:fs/promises";
import { resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const origin = "http://127.0.0.1:4173";
const assets = new Map([["/", resolve("dist/index.html")]]);
for (const file of await readdir("dist/assets")) assets.set("/assets/" + file, resolve("dist/assets", file));
const axe = createRequire(import.meta.url).resolve("axe-core/axe.min.js");

export function launch() {
  const executablePath = [
    process.env.CHROME_PATH, "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", chromium.executablePath(),
  ].find(path => path && existsSync(path));
  assert.ok(executablePath, "请通过 CHROME_PATH 指定本机 Chromium 或 Chrome 的路径");
  return chromium.launch({ executablePath, headless: true });
}

export const token = "local-test-only";
export const issued = "pdk1-" + "example-only-".repeat(8);
const node = {
  id: 7, region: "cn-east", role: "paid", state: "alive", addr: "192.0.2.7:7946", self: true,
  signal: "192.0.2.7:4433", relay: "192.0.2.7:3478", load_permille: 120, sessions: 4,
};
const peer = {
  ...node, id: 8, region: "eu-west", role: "free", state: "suspect", self: false,
  addr: "[2001:db8:1234:1234:abcd:ef00:1234:5678]:7946", load_permille: 940, idle_ms: 4021,
};

export function fixture(url, request) {
  switch (url.pathname) {
    case "/api/cluster": return { self: 7, nodes: [node, peer] };
    case "/api/status": return {
      node, members: [peer], version: "0.1.0", uptime_ms: 3630000, alive: 1,
      crypto: ["aes-256-gcm"], cluster_auth: false, plaintext_allowed: true,
      signal: { enabled: true, online: 17 }, relay: { enabled: true, sessions: 4, bytes: 2450000, dropped: 2 },
    };
    case "/api/usage": return {
      month: Number(url.searchParams.get("month")), node: 7, price_cents_per_gb: 80,
      accounts: [
        { account: "0123456789abcdef", bytes: 2000000000, cluster_bytes: 4000000000, sessions: 1, cents: 160 },
        { account: "0000000000000000", bytes: 100000000, cluster_bytes: 300000000, sessions: 2, cents: 0 },
      ],
      free: { window_secs: 600, limit_bytes: 200000000, limited_now: 2 },
    };
    case "/api/route": return url.searchParams.get("region") === "cn-east"
      ? { node } : { status: 404, error: "no healthy node" };
    case "/api/peers":
    case "/api/accounts":
      if (request.method() !== "POST") return { status: 405 };
      if (request.headers().authorization !== "Bearer " + token) return { status: 401 };
      return url.pathname === "/api/peers" ? { ok: true } : { account: "0123456789abcdef", token: issued };
    default: throw new Error("未定义的接口 " + url.pathname);
  }
}

export async function open(browser, t, { mock, api = fixture, ...options } = {}) {
  const context = await browser.newContext({ locale: "zh-CN", serviceWorkers: "block", ...options });
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  const errors = [];
  t.after(async () => {
    await context.close();
    assert.deepEqual(errors, []);
  });
  page.on("pageerror", e => errors.push(e.message));
  await context.route("**/*", async route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== origin) {
      errors.push("阻止了外部请求");
      return route.abort();
    }
    if (assets.has(url.pathname)) return route.fulfill({ path: assets.get(url.pathname) });
    if (!mock && url.pathname.startsWith("/api/")) {
      const { status = 200, ...json } = await api(url, request);
      return route.fulfill({ status, json });
    }
    errors.push("未预期的请求 " + url.pathname);
    return route.abort();
  });
  await page.goto(origin + (mock ? "/?mock=1" : "/"));
  return page;
}

export const tabs = ["集群总览", "中继用量与计费", "管理操作", "本节点状态"];
export const tab = (page, i) => page.getByRole("tab", { name: tabs[i] });
export const button = (page, name) => page.getByRole("button", { name, exact: true });

export async function audit(page) {
  if (!await page.evaluate(() => Boolean(window.axe))) await page.addScriptTag({ path: axe });
  return page.evaluate(async () => {
    const { violations } = await window.axe.run(document, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] },
    });
    return violations.map(v => [v.id, v.nodes.map(n => n.target)]);
  });
}
