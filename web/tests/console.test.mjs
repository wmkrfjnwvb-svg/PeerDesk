import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { launch, open, fixture, tab, tabs, button, token, issued, audit } from "./browser.mjs";

let browser;
before(async () => { browser = await launch(); });
after(async () => { await browser?.close(); });

test("切换月份失败不展示上个月的旧账单，重试后给出所选月份的合计", async t => {
  let fail = true;
  const page = await open(browser, t, {
    api(url, request) {
      if (url.searchParams.get("month") === "202604") return fail ? { status: 503 } : { ...fixture(url, request), accounts: [] };
      return fixture(url, request);
    },
  });
  await tab(page, 1).click();
  const total = page.getByText("合计", { exact: true });
  await total.waitFor();
  await page.getByLabel("月份").fill("2026-04");
  await page.getByText(/503/).waitFor();
  assert.equal(await total.isVisible(), false, "月份改变后不得保留上一笔合计");
  fail = false;
  await button(page, "刷新").click();
  await page.getByText(/暂无中继用量/).waitFor();
  await page.getByLabel("月份").fill("2026-05");
  await total.waitFor();
  const row = page.getByRole("row").filter({ hasText: "合计" });
  for (const value of ["2.10 GB", "4.30 GB", "¥1.60"]) await row.getByText(value).waitFor();
});

test("同一集群刷新失败仍显示上次数据，恢复后解除提示", async t => {
  let fail = false;
  const page = await open(browser, t, {
    api: (url, request) => fail ? { status: 503 } : fixture(url, request),
  });
  await page.getByText("cn-east").waitFor();
  fail = true;
  await button(page, "刷新").click();
  await page.getByText(/503/).waitFor();
  await page.getByText("cn-east").waitFor();
  fail = false;
  await button(page, "刷新").click();
  await page.getByText(/503/).waitFor({ state: "hidden" });
});

test("键盘方向键与首尾键可选页，Enter 切换，刷新保留选中页", async t => {
  const page = await open(browser, t);
  // load 只说明脚本已下载，等 React 完成首屏挂载再从第一个键盘焦点开始。
  await tab(page, 0).waitFor();
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "跳到主要内容" });
  assert.ok(await skip.evaluate(el => el === document.activeElement));
  await page.keyboard.press("Tab");
  const outline = await tab(page, 0).evaluate(el => el === document.activeElement && getComputedStyle(el).outlineWidth);
  assert.equal(outline, "2px");
  const move = async (key, i) => {
    await page.keyboard.press(key);
    assert.ok(await tab(page, i).evaluate(el => el === document.activeElement), key);
  };
  await move("ArrowRight", 1);
  await move("Home", 0);
  await move("ArrowLeft", 3);
  await move("End", 3);
  await page.keyboard.press("Enter");
  await page.getByRole("tabpanel", { name: tabs[3] }).waitFor();
  await page.reload();
  await page.getByText("aes-256-gcm").waitFor();
  assert.equal(await tab(page, 3).getAttribute("aria-selected"), "true");
});

test("空额度、小数、越界值不能签发，成功令牌可复制且不会误覆盖", async t => {
  const posts = [];
  const page = await open(browser, t, {
    api(url, request) {
      if (request.method() === "POST") posts.push(request.postDataJSON());
      return fixture(url, request);
    },
  });
  await tab(page, 2).click();
  await page.getByLabel("管理令牌").fill(token);
  const quota = page.getByLabel(/流量额度/);
  for (const value of ["", "2.5", "-1", "999999999999999999"]) {
    await quota.fill(value);
    await button(page, "签发").click();
    await page.getByText(/整数|只显示/).first().waitFor();
    assert.deepEqual(posts, [], "无效额度 " + value + " 不应产生 POST");
    assert.ok(await quota.evaluate(el => el === document.activeElement));
  }
  await quota.fill("12");
  await button(page, "签发").click();
  await page.getByText(issued).waitFor();
  assert.deepEqual(posts, [{ quota_gb: 12 }]);
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { value: {
    writeText: async value => { window.copied = value; },
  } }));
  await button(page, "复制").click();
  await page.getByText("已复制").waitFor();
  assert.equal(await page.evaluate(() => window.copied), issued);
  await button(page, "我已保存").click();
  await page.getByText(issued).waitFor({ state: "hidden" });
  await quota.fill("0");
  await button(page, "签发").click();
  await page.getByText(issued).waitFor();
  assert.deepEqual(posts.at(-1), { quota_gb: 0 });
});

test("加入节点校验权限、保留失败输入，允许 IPv6，只有明确成功才清空地址", async t => {
  let incomplete = true;
  const page = await open(browser, t, {
    api(url, request) {
      const reply = fixture(url, request);
      return reply.ok && incomplete ? {} : reply;
    },
  });
  await tab(page, 2).click();
  const addr = page.getByLabel("节点地址");
  const admin = page.getByLabel("管理令牌");
  await addr.fill("[2001:db8::2]:7946");
  await button(page, "加入").click();
  await page.getByText(/请先填写管理令牌/).waitFor();
  await admin.fill("invalid");
  await button(page, "加入").click();
  await page.getByText(/令牌不对/).waitFor();
  assert.ok(await admin.evaluate(el => el === document.activeElement));
  await admin.fill(token);
  await button(page, "加入").click();
  await page.getByText(/返回的数据不完整/).waitFor();
  assert.equal(await addr.inputValue(), "[2001:db8::2]:7946");
  incomplete = false;
  await button(page, "加入").click();
  await page.getByText(/已加入节点.*2001:db8/).waitFor();
  assert.equal(await addr.inputValue(), "");
  await button(page, "清除令牌").click();
  assert.equal(await admin.inputValue(), "");
});

test("路由查询正确呈现成功、失败和清空，节点状态及安全提示中文可读", async t => {
  const page = await open(browser, t);
  await tab(page, 3).click();
  await page.getByText(/心跳未认证/).waitFor();
  await page.getByText(/允许明文/).waitFor();
  const region = page.getByLabel(/区域/).first();
  await region.fill("cn-east");
  await button(page, "查询").click();
  await page.getByText(/节点 7（cn-east）/).waitFor();
  await region.fill("unavailable");
  assert.equal(await page.getByText(/节点 7（cn-east）/).isVisible(), false);
  await button(page, "查询").click();
  await page.getByText(/没有可用节点/).waitFor();
  await page.getByText("心跳异常", { exact: true }).waitFor();
});

test("演示模式不发请求，不读取或覆盖真实管理令牌", async t => {
  const page = await open(browser, t, { mock: true });
  await page.evaluate(() => sessionStorage.setItem("peerdesk.adminToken", "other-context"));
  await tab(page, 2).click();
  const admin = page.getByLabel("管理令牌");
  assert.equal(await admin.inputValue(), "");
  await admin.fill("demo");
  await page.getByLabel(/流量额度/).fill("10");
  await button(page, "签发").click();
  await page.getByText(/pdk1-MOCK/).waitFor();
  assert.equal(await page.evaluate(() => sessionStorage.getItem("peerdesk.adminToken")), "other-context");
});

const sizes = [[1440, 900, "light"], [1280, 800, "dark"], [768, 1024, "light"],
  [812, 375, "dark"], [375, 812, "light"], [320, 680, "dark"], [375, 812, "dark", 2]];
for (const [width, height, colorScheme, scale = 1] of sizes) {
  const name = [width, height, colorScheme, scale].join("-");
  test("四页布局与可访问性 " + name, async t => {
    const page = await open(browser, t, { viewport: { width, height }, colorScheme, reducedMotion: "reduce" });
    if (scale !== 1) await page.addStyleTag({ content: "html { font-size: " + scale * 100 + "% !important; }" });
    const problems = [];
    for (const [i, label] of tabs.entries()) {
      await tab(page, i).click();
      await page.getByText(["cn-east", "合计", "签发会员令牌", "aes-256-gcm"][i], { exact: true }).first().waitFor();
      if (process.env.UI_CAPTURE) await page.screenshot({ path: process.env.UI_CAPTURE + "/" + name + "-" + i + ".png", fullPage: true });
      const issues = await page.evaluate(() => {
        const issues = [];
        for (const el of document.querySelectorAll("body, table, input, button, td, th")) {
          const { width, height, left, right } = el.getBoundingClientRect();
          const head = el.closest("thead");
          // 紧凑布局的 th 保留给读屏，td 内另有每一项可见的字段名。
          if (!width || (head?.clientWidth === 1 && getComputedStyle(head).clipPath !== "none")) continue;
          if (left < -1 || right > innerWidth + 1 || el.scrollWidth > el.clientWidth + 2) {
            issues.push([el.tagName, left, right, el.scrollWidth, el.clientWidth]);
          }
          if (el.matches("input,button")) {
            if (height < (innerWidth <= 600 ? 44 : 32)) issues.push(["触控高度", height]);
            if (getComputedStyle(el).transitionDuration !== "0s") issues.push(["减少动态效果"]);
          }
        }
        return issues;
      });
      if (issues.length) problems.push([label, issues]);
      if (width === 1440 || width === 1280 || width === 375 && scale === 1) {
        for (const issue of await audit(page)) problems.push([label, issue]);
      }
    }
    assert.deepEqual(problems, []);
  });
}

test("管理请求在途时不能重复签发或误切页，剪贴板失败可恢复", async t => {
  let release;
  const paused = new Promise(resolve => { release = resolve; });
  const page = await open(browser, t, {
    async api(url, request) {
      if (url.pathname === "/api/accounts") await paused;
      return fixture(url, request);
    },
  });
  await tab(page, 2).click();
  await page.getByLabel("管理令牌").fill(token);
  await page.getByLabel(/流量额度/).fill("123");
  await button(page, "签发").click();
  try {
    assert.ok(await button(page, "签发中…").isDisabled());
    assert.ok(await tab(page, 1).isDisabled());
  } finally {
    release();
  }
  await page.getByText(issued).waitFor();
  assert.ok(await tab(page, 1).isEnabled());
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { value: {
    writeText: async () => { throw new Error("disabled"); },
  } }));
  await button(page, "复制").click();
  await page.getByText(/手动选中令牌/).waitFor();
  assert.ok(await page.getByText(issued).isVisible());
  await tab(page, 1).click();
  await tab(page, 2).click();
  assert.equal(await page.getByText(issued).count(), 0);
});

test("不完整状态不能被误报为正常，重试可恢复", async t => {
  let fail = true;
  const page = await open(browser, t, {
    api(url, request) {
      const reply = fixture(url, request);
      return url.pathname === "/api/status" && fail ? { ...reply, node: {} } : reply;
    },
  });
  await tab(page, 3).click();
  await page.getByText(/返回的数据不完整/).waitFor();
  fail = false;
  await button(page, "刷新").click();
  await page.getByText("aes-256-gcm").waitFor();
});
