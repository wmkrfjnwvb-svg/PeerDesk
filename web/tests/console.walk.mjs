// 在 web/ 已构建后运行 UI_CAPTURE=/空目录 node --test tests/console.walk.mjs。
// 沿用隔离夹具。相邻操作共用一张截图，只有观察到结果才登记该步。
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { launch, open, fixture, tab, button, token, issued } from "./browser.mjs";

test("从键盘入口逐项操作管理中心，保留前后图", async t => {
  const dir = process.env.UI_CAPTURE;
  assert.ok(dir, "需要 UI_CAPTURE 目录");
  await mkdir(dir, { recursive: true });
  const browser = await launch();
  t.after(() => browser.close());
  const posts = [];
  let failure;
  const page = await open(browser, t, {
    viewport: { width: 375, height: 812 }, deviceScaleFactor: 2, colorScheme: "dark",
    reducedMotion: "reduce",
    api(url, request) {
      if (request.method() === "POST") posts.push(request.postDataJSON());
      if (url.pathname === failure) return { status: 503 };
      return fixture(url, request);
    },
  });
  const rows = ["点击或输入\t断言通过的结果\t前图\t后图"];
  let last = "";
  async function record(action, result) {
    const file = String(rows.length - 1).padStart(2, "0") + ".png";
    await page.screenshot({ path: join(dir, file), fullPage: true, animations: "disabled",
      mask: [page.locator(".token, .issued .mono, td .mono")] });
    rows.push([action, result, last, file].join("\t"));
    last = file;
    await writeFile(join(dir, "steps.tsv"), rows.join("\n") + "\n");
  }
  async function fill(label, value, name) {
    const field = page.getByLabel(label);
    await field.click();
    await field.fill(value);
    assert.equal(await field.inputValue(), value);
    await record(name, "输入框值正确");
  }
  async function click(control, action, text) {
    await control.click();
    await page.getByText(text).first().waitFor();
    await record(action, String(text));
  }
  await page.getByText("cn-east").waitFor();
  await record("打开管理台", "cn-east");
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "跳到主要内容" });
  assert.ok(await skip.evaluate(el => el === document.activeElement));
  await record("Tab", "跳转链接获得焦点");
  await page.keyboard.press("Enter");
  assert.ok(await page.getByRole("main").evaluate(el => el === document.activeElement));
  await record("Enter", "主内容获得焦点");

  const refresh = button(page, "刷新");
  failure = "/api/cluster";
  await click(refresh, "刷新集群", /503/);
  assert.ok(await page.getByText("cn-east").isVisible());
  failure = null;
  await refresh.click();
  await page.getByText(/503/).waitFor({ state: "hidden" });
  await record("重试集群", "错误已消失");
  await click(tab(page, 1), "用量与计费", "合计");
  const month = page.getByLabel("月份");
  const target = await month.inputValue() === "2026-04" ? "2026-05" : "2026-04";
  failure = "/api/usage";
  await month.fill(target);
  await page.getByText(/503/).waitFor();
  assert.equal(await page.getByText("合计").isVisible(), false);
  await record("月份改为 " + target, "503，旧合计隐藏");
  failure = null;
  await click(refresh, "重试账单", "¥1.60");
  assert.equal(await month.inputValue(), target);

  await click(tab(page, 2), "管理操作", "签发会员令牌");
  assert.ok(await button(page, "清除令牌").isDisabled());
  await fill("节点地址", "[2001:db8::2]:7946", "输入 IPv6 节点");
  const add = button(page, "加入");
  await click(add, "加入", /请先填写管理令牌/);
  await fill("管理令牌", token, "填写夹具令牌");
  await click(add, "再次加入", /已加入节点.*2001:db8/);
  assert.equal(await page.getByLabel("节点地址").inputValue(), "");
  const quota = /流量额度/;
  await fill(quota, "2.5", "输入小数额度");
  await click(button(page, "签发"), "签发", /请输入非负整数/);
  assert.deepEqual(posts, [{ addr: "[2001:db8::2]:7946" }]);
  await fill(quota, "12", "改为 12 GB");
  await click(button(page, "签发"), "重试签发", "已签发会员令牌");
  assert.deepEqual(posts.slice(1), [{ quota_gb: 12 }]);
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { value: {
    writeText: async value => {
      if (!window.allowCopy) throw new Error("disabled");
      window.copied = value;
    },
  } }));
  await click(button(page, "复制"), "复制被拒", /手动选中令牌/);
  await page.evaluate(() => { window.allowCopy = true; });
  await click(button(page, "复制"), "重试复制", "已复制");
  assert.equal(await page.evaluate(() => window.copied), issued);
  await button(page, "我已保存").click();
  assert.equal(await page.getByLabel(quota).inputValue(), "");
  assert.equal(await page.getByText(issued).count(), 0);
  await record("我已保存", "令牌隐藏且额度清空");
  await button(page, "清除令牌").click();
  assert.equal(await page.getByLabel("管理令牌").inputValue(), "");
  assert.equal(await page.evaluate(() => sessionStorage.getItem("peerdesk.adminToken")), null);
  await record("清除令牌", "输入与标签页存储均已清空");

  failure = "/api/status";
  await click(tab(page, 3), "本节点状态", /503/);
  failure = null;
  await click(refresh, "重试本节点状态", "aes-256-gcm");
  const query = button(page, "查询");
  assert.ok(await query.isDisabled());
  await fill(/客户端所在区域/, "unavailable", "输入无可用节点的区域");
  await click(query, "查询", /没有可用节点/);
  await fill(/客户端所在区域/, "cn-east", "改为 cn-east");
  await click(query, "重新查询", "节点 7（cn-east）");
  await click(tab(page, 0), "集群总览", "eu-west");
});
