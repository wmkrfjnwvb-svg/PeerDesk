# 美国中继服务器托管：谁的带宽最便宜

读取日期：2026-12-06（下文"读取"均指这一天，用 WebFetch/WebSearch 读的页面）。
结论先说：**起步用 Hetzner 美国（Ashburn/Hillsboro）加 Vultr 做备份；量上来以后，主力放 Hetzner 加 Oracle 免费 10 TB，不用 AWS 和 Cloudflare TURN 扛主流量。** 详见第 5 节。

规则：每个数字后面带来源；没能在官方页面核实的标【未核实】。官方页面打不开（403/404）的，我用搜索结果里的二手文章，一律标明是二手。


> **12-06 产品负责人在 Hetzner 控制台核对**：美国 2 核 2 GB 的机型，超额流量 1.2 美元/TB（≈ $0.0012/GB），和上面二手来源的量级一致。
> 2 核够不够：中继只转发加密数据报，不解密。每路平均 2.3 Mbps 约 240 包/秒/方向，100 路约 4.8 万包/秒（收发合计），
> 一个核每秒能收发几十万个小包【推算，未实测】，所以瓶颈先是 300–500 Mbit/s 的不保证带宽，不是 CPU。上线前在这台机型上跑
> `crates/server/tests/load.rs`（`PEERDESK_LOAD_SESSIONS` 调到 100 以上）实测。

## 1. 需求估算

- 单会话中继：均值 2.3 Mbps，中位 1.3 Mbps，突发 6–15 Mbps（我们自己 12-05 实测，见任务说明）。
- 中继收一份发一份，出向 ≈ 入向 ≈ 会话速率。多数厂商只收出向费。
- **例外**：AWS Lightsail 的额度入向和出向都算（见 3.7），中继要按 2 倍算。
- 1 个会话一直开满一个月，出向约 2.3 Mbps × 2.592e6 s ÷ 8 ≈ 745 GB。免费用户每天 1 GB、每月 30 GB，所以"1000 用户 × 30 GB"= 30 TB 是免费用户用满的上限，实际会低很多。
- 持续 50 Mbps 一个月出向：50 × 2.592e6 ÷ 8 ≈ 16.2 TB（和任务给的数一致）。
- 对比基准：阿里云固定 50 Mbps 约 3,700 元/月（产品负责人给的报价，无链接）；阿里云 CDT 0.80 元/GB（`docs/research/F-nat.md` §7.3，原始来源 https://help.aliyun.com/zh/cdt/internet-data-transfers/）。16.2 TB × 0.80 元 ≈ 12,960 元/月。汇率按 7.2 元/美元估算【未核实，仅为换算假设】：3,700 元 ≈ $514；12,960 元 ≈ $1,800。

## 2. 总表（单价与规则）

价格都是出向。"上限"指不扣除套餐内含额度的算法，实际会更低一点。

| 厂商 | 出向超额单价 | 内含额度 | 额度是否合池 | 美国区域 | 来源 |
|---|---|---|---|---|---|
| Hetzner Cloud | €1.00/TB（≈ €0.001/GB）【二手】 | 美国每台 1–5 TB（欧洲 20 TB）【二手】 | 【未核实】 | Ashburn(东)、Hillsboro(西) | 区域：https://www.hetzner.com/cloud/ ；价格和额度：https://betterstack.com/community/guides/web-servers/hetzner-cloud-review/ |
| OVHcloud US VPS | 无（所有套餐"unlimited traffic"） | 不限量，端口 500 Mbps–3 Gbps | 不适用 | VPS 具体美国机房页面未列出【未核实】；裸金属有 Vint Hill(东)、Hillsboro(西) | https://us.ovhcloud.com/vps/ ；https://us.ovhcloud.com/bare-metal/prices/ |
| Vultr | $0.01/GB | 账户每月 2 TB 免费池，加每台按小时累计的套餐额度 | 是，全账户合池 | 美国多地（NJ、亚特兰大、芝加哥、达拉斯、LA 等）【未核实具体名单，官网 403】 | https://docs.vultr.com/support/platform/billing/what-is-the-bandwidth-overage-rate ；https://docs.vultr.com/support/platform/billing/how-are-bandwidth-caps-calculated |
| DigitalOcean | $0.01/GiB | Basic $4–96 含 500–6,000 GiB；通用型含 4,000–9,000 GiB | 是，按团队合池，不结转 | 【未核实】（价格页没列区域） | https://docs.digitalocean.com/products/droplets/details/pricing/ ；https://www.digitalocean.com/pricing/droplets |
| Akamai/Linode | $0.005/GB（美国核心机房）；圣保罗 0.007，雅加达 0.015 | 老套餐含 0–20 TB，G8 和 GPU 套餐不含 | 是，全局池；分布式区域不入池 | 东/西/中部多地【未核实具体名单】 | 费率：https://techdocs.akamai.com/cloud-computing/docs/network-transfer-usage-and-costs （官方页只说"按区域计费"，具体数字来自搜索结果摘要，标【二手摘要】）；池规则同页 |
| Oracle Cloud | 10 TB/月免费；超出 $0.0085/GB【未核实，仅见于 Oracle 培训 PDF 示例】 | 每月 10 TB 出向免费 | 按租户【未核实】 | Ashburn、Phoenix、San Jose、Chicago【未核实】 | https://www.oracle.com/cloud/networking/virtual-cloud-network/pricing/ （只通过搜索摘要看到 10 TB 免费）；https://www.oracle.com/a/ocom/docs/cloud-training-pricing-billing.pdf |
| AWS EC2 | $0.09/GB（前 10 TB），0.085（下一档 40 TB）【二手】 | 全账户每月 100 GB 免费 | 是 | 多地 | 免费 100 GB：https://aws.amazon.com/ec2/pricing/on-demand/ ；单价：搜索摘要引用第三方文章【二手】 |
| AWS Lightsail | $0.09/GB | 套餐含 1 TB 起（$5/月 1 TB，到 $1,764/月 10 TB）；**入向和出向都算额度** | 是，可跨套餐合并 | 美国多地【未核实】 | https://aws.amazon.com/lightsail/pricing/ |
| Cloudflare Realtime TURN | $0.05/GB（出向） | 每个计费周期前 1,000 GB 免费 | 不适用 | Anycast 全球边缘，不能选区域 | https://developers.cloudflare.com/realtime/turn/faq/ |
| Fly.io | $0.02/GB（北美、欧洲） | 页面未列免费流量；个人组织有每月 $5 用量额度 | 按组织 | 美国多地【未核实】 | https://docs.fly.io/about/pricing |
| BuyVM（Frantech） | 无（宣称 Unmetered） | 不限量；Slice 的端口速率页面未写；High Volume 套餐写 1000 Mbps | 不适用 | Las Vegas(西)、New York(东) | https://buyvm.net/kvm-dedicated-server-slices/ |

补充说明：
- Hetzner 2025-02-01 起把美国 CPX/CCX 的内含流量从 20 TB 砍到 1–8 TB，超额价不变（搜索结果引述的客户通知，论坛转载，非官方页面【二手】）。Betterstack 评测还提到 2026-06-15 有一次调价，我没能核实。
- Hetzner 官网（https://www.hetzner.com/cloud/）只写"generous traffic，额外流量价格很低"，没给数字，所以上面 €1.00/TB 是**二手**。下单前必须在 Hetzner 控制台核对。
- OVH VPS 页面写"unlimited bandwidth up to 1.5 Gbps"，脚注说月流量配额和 10 Mbps 限速只适用亚太（孟买、新加坡、悉尼），美国不适用（https://us.ovhcloud.com/vps/）。

## 3. 各家逐项（条款、UDP、DDoS）

### 3.1 Hetzner
- 套餐：Cloud 常规性能起价 €5.49/月，通用型起价 €36.99/月，不含税（https://www.hetzner.com/cloud/price-adjustment/）。美国专属价格表没读到【未核实】。CPX11 美国新价 €4.49/月、内含 1 TB【二手，论坛转载通知】。
- 带宽：每台宿主机 10 Gbit 出口，全机共享，**官方明说没有带宽保证，预期约 300–500 Mbit/s**（https://docs.hetzner.com/cloud/technical-details/faq/ ）。
- UDP：未见限制，也未见专门声明【未核实】。
- 条款：服务条款要求"正当使用"，违反可以不事先通知就锁服务器并终止合同；爱沙尼亚版本明确禁止 DDoS 和开放邮件中继（https://hetzner.com/legal/terms-and-conditions ，来自搜索摘要【二手】）。**没找到专门禁止代理/中继的条款**，但要留意。
- DDoS：官方说 Ashburn 与其他机房同一套系统，是 2016 年新闻稿和旧 wiki 的描述，现状容量【未核实】。

### 3.2 OVHcloud
- VPS：VPS-1 $4.54/月（500 Mbps）、VPS-2 $8.50（1 Gbps）、VPS-3 $12.32（2 Gbps）、VPS-4 $23.37（3 Gbps），所有套餐不限流量，含 Anti-DDoS（https://us.ovhcloud.com/vps/ ）。
- 裸金属：Advance-1 起 $204/月，公网 1–5 Gbps（https://us.ovhcloud.com/bare-metal/prices/ ）。官方页没说是否"不限量"，另有搜索结果说 Advance 默认 1 Gbps、进出不限【二手摘要】。Eco 系列（Kimsufi/So You Start/Rise）在美国东西两边都有，含不限量带宽和 anti-DDoS，端口 500 Mbps–1 Gbps，价格我没读到【未核实】（https://lp.us.ovhcloud.com/eco/all-servers/ ，二手摘要）。
- 条款（通用服务条款 §10.4）：客户"承诺不以密集方式使用公网带宽"，OVH 可限速；需要不受限的带宽要买保证带宽选项。VPS 条款禁止"公共代理（含 VPN、Tor、P2P、IRC）"（https://us.ovhcloud.com/legal/service-specific-terms/ ，只读了前 10 万字符，余下部分没读【未核实】）。**这是风险最大的一条：我们的中继虽然是自己用户的加密流量，但形态接近代理。**
- UDP：条款里没提【未核实】。

### 3.3 Vultr
- 官方：超额 $0.01/GB（https://docs.vultr.com/support/platform/billing/what-is-the-bandwidth-overage-rate ）；总额度 = 每月 2 TB 免费 + 每台运行实例按小时累计的套餐额度；月按 672 小时算；入向不计（https://docs.vultr.com/support/platform/billing/how-are-bandwidth-caps-calculated ）。
- 套餐示例（搜索摘要，官网价格页 403）：Regular $5/月含 1 TB；High Performance $6/月含 2 TB【二手】。
- 美国区域、UDP、DDoS 防护、ToS 对代理的条款：我没能读到官方页面【未核实】。

### 3.4 DigitalOcean
- 官方：超额 $0.01/GiB；额度按团队合池，不结转；VPC 内网流量不计费；被 DO 防火墙丢弃的出向不计费（https://docs.digitalocean.com/products/droplets/details/pricing/ ）。
- 套餐：Basic $4–96 含 500–6,000 GiB；CPU 优化型 $42 起含 4,000 GiB 起（https://www.digitalocean.com/pricing/droplets ）。
- 区域、UDP、DDoS、ToS：【未核实】。

### 3.5 Akamai/Linode
- 官方：全局池，按月底结算超额；分布式区域不入池；G8 专用 CPU 和 GPU 套餐不含流量（全部按量计费）（https://techdocs.akamai.com/cloud-computing/docs/network-transfer-usage-and-costs ）。
- 单价 $0.005/GB：来自搜索结果对官方页的摘要，官方页正文提示"见 akamai.com/cloud/pricing"，那个页面我读到的内容没有价格【二手摘要】。
- UDP、DDoS、ToS：【未核实】。

### 3.6 Oracle Cloud
- "每月前 10 TB 出向免费"：Oracle 价格页和 Always Free 页都这么写（搜索摘要；https://www.oracle.com/cloud/networking/virtual-cloud-network/pricing/ ，WebFetch 该页时 403，只看到摘要）。
- 超出单价 $0.0085/GB：只在 Oracle 培训 PDF 的示例里看到【未核实，可能过期】。
- 注意：Always Free 实例资源很小；账户有被回收闲置实例的风险【未核实】。区域、UDP、ToS、DDoS 均【未核实】。

### 3.7 AWS
- EC2：每月全账户 100 GB 免费；其余走阶梯价，官方页只给了免费额度，具体 $0.09/GB 来自第二手资料【二手】（https://aws.amazon.com/ec2/pricing/on-demand/ ）。
- Lightsail：$5/月 1 TB 起；**入向+出向都计入额度**；超额 $0.09/GB；额度可跨套餐合并（https://aws.amazon.com/lightsail/pricing/ ）。页面示例写"两个 $5 套餐合并共 4 TB"，和"$5 套餐 1 TB"对不上【未核实，下表按 $5=1 TB 保守算】。
- UDP、DDoS（AWS Shield Standard 默认有）、ToS：【未核实】。

### 3.8 Cloudflare Realtime TURN
- 单价 $0.05/GB 出向，入向免费，每周期前 1,000 GB 免费（https://developers.cloudflare.com/realtime/turn/faq/ ）。
- 限制：单客户持续超过约 50–100 Mbps、包速率超过 5–10 kpps，或像端口扫描的行为，可能被丢包；不支持 TCP 中继；中继地址只给 IPv4。
- **它是标准 TURN，不是通用 UDP 转发。** 我们的 QUIC 数据报要装进 TURN 分配里走，还得自己改传输层。作为兜底或"首批 1 TB 免费"可以，作为主力不合适（价格是 Hetzner 的约 40 倍）。

### 3.9 Fly.io
- $0.02/GB，北美/欧洲；入向免费（https://docs.fly.io/about/pricing ）。页面没提 UDP；Fly 的 UDP 支持有特殊写法（需绑定特定地址）【未核实】。

### 3.10 BuyVM（Frantech）
- Slice 1024 $3.50/月，2048 $7，4096 $15（4096 才是独占核心）；带宽写"Unmetered"，端口速率页面未写【未核实】；High Volume VPS 2 核 $30/月，"Unlimited bandwidth，1000 Mbps"（https://buyvm.net/kvm-dedicated-server-slices/ ）。
- DDoS：默认没有；过滤 IPv4 每个 IP $3/月（同页）。
- **页面标注缺货（Out of stock）**，指向姊妹公司 Cloudzy，库存不稳。
- 带宽公平使用条款只在 AUP 里，没读到全文【未核实】。其他评测说"没有软上限"属二手说法，不能当依据。

## 4. 成本计算

假设：
- 只算出向流量费，不含服务器基本月租（月租见下面各行备注；一般每台 $5–30，Hetzner 额外加几欧元）。
- 1 TB = 1000 GB。汇率 €1 ≈ $1.1【假设，未核实】。
- "上限"= 不扣除内含额度。Vultr 只扣 2 TB 全局池；Akamai/DO/Hetzner 内含额度取决于套餐，偏保守没扣。
- 带二手数字的行，整行都带【二手】。

| 方案 | 有效单价 $/GB | 5 TB/月 | 30 TB/月 | 100 TB/月 | 持续 50 Mbps（16.2 TB） | 说明 |
|---|---|---|---|---|---|---|
| Hetzner 美国【二手价】 | 0.0011 | ≤ $6 | ≤ $33 | ≤ $110 | ≤ $18 | 内含 1–5 TB/台再减 |
| OVH VPS（unlimited） | 固定月租 | $4.5–8.5 | 约 $8.5–12（VPS-2/3） | 约 $25（2 台 VPS-3）【估】 | $8.5（VPS-2） | 流量费 0，但条款风险高 |
| Vultr | 0.01 | $30 | $280 | $980 | $142 | 扣掉 2 TB 池 |
| DigitalOcean | 0.01（/GiB，GB 算略偏高） | ≤ $50 | ≤ $300 | ≤ $1,000 | ≤ $162 | 内含额度会再减 |
| Akamai/Linode【二手摘要】 | 0.005 | ≤ $25 | ≤ $150 | ≤ $500 | ≤ $81 | 池内含 1–20 TB 再减 |
| Oracle【超额价未核实】 | 前 10 TB 为 0，之后 0.0085 | $0 | $170 | $765 | $53 | 10 TB 免费 |
| AWS EC2【二手价】 | 0.09 起 | $441 | $2,591 | $7,791【最后一档 $0.07 未核实】 | $1,418 | 100 GB 免费，阶梯 0.09/0.085/0.07 |
| AWS Lightsail（入出向都计） | 约 0.01 | $50（10 个 $5 套餐凑 10 TB） | $300 | $1,000 | $165 | 5 TB 出向 ≈ 10 TB 额度 |
| Cloudflare TURN | 0.05 | $200 | $1,450 | $4,950 | $760 | 前 1,000 GB 免费 |
| Fly.io | 0.02 | $100 | $600 | $2,000 | $324 | 免费额度未列 |
| BuyVM unmetered | 固定月租 | $3.5–15 | $30（1 台 High Volume）【估】 | $60（2 台）【估】 | $15–30 | 缺货，公平使用【未核实】 |

对比阿里云（7.2 汇率假设）：
- 阿里云固定 50 Mbps：约 $514/月。
- 阿里云 CDT 16.2 TB：约 $1,800/月。
- 同样 50 Mbps，Hetzner 约 $18（二手价），Oracle 约 $53，Akamai 约 $81，Vultr 约 $142，DO 约 $162；AWS 约 $1,418；Cloudflare TURN 约 $760。
- 所以美国托管的带宽成本只有阿里云的 1/10 到 1/30（Hetzner、Oracle），**但 Hetzner 的价格是二手数据，要在控制台确认后才能当预算依据。**

按免费用户满额（30 TB/月）算，Hetzner 约 $33、Vultr $280：免费层的中继流量成本很低，但出现真实用户后，要看直连成功率，因为 NAT 打洞失败的会话才走中继。

## 5. 建议

### 起步（低量，月流量 < 5 TB）
1. **主力：Hetzner Ashburn 加 Hillsboro 各一台**（东西两边各一台，覆盖美国主要用户）。理由：单价最低（€1/TB，二手）；不限月租档位；条款没找到专门禁止中继。下单前先在控制台核对美国每台内含流量与超额价，并确认额度是否合池【未核实】。
2. **备份：Vultr 一台**（另一家厂商，账号隔离）。出向 $0.01/GB，全账户合池，2 TB 免费池。用来分摊"Hetzner 封号"的风险。
3. **不要**一开始就用 Cloudflare TURN 或 AWS：单价是 Hetzner 的 5–80 倍。
4. 用满 Oracle 每月 10 TB 免费出向，可以作为第三个节点（先确认免费额度是否仅限 Always Free 实例，超出价格【未核实】）。

### 增长（月流量 30–100 TB）
- 主力仍放 Hetzner（美国内含额度小，超额部分才有成本，100 TB ≈ $110 上限）；Oracle 作成本更稳的第二主力（10 TB 免费，之后 $0.0085/GB，需确认）。
- 如果流量稳定且持续吃满带宽（超过 50 Mbps 持续），评估**独立服务器带"不限量"端口**（OVH Eco/Advance、Hetzner 美国暂无裸金属【未核实】）。先拿真实合同条款，再做决定；不要凭宣传页下单。
- Cloudflare TURN 只作"我们自己节点全挂时的兜底"，每月前 1,000 GB 免费可以用来做 NAT 兼容性测试，不作为主力。

### 风险
1. **公平使用限速。** Hetzner 官方明说共享 10 Gbit、不保证带宽（预期 300–500 Mbit/s）；OVH 条款写明可对"密集使用公网带宽"限速；BuyVM 的 unmetered 公平使用条款没读到全文。我们的流量是长时间持续转发，属于最容易被盯上的类型。
2. **代理/中继被当作违规而封号。** OVH VPS 条款明确禁"公共代理（含 VPN、Tor）"；Hetzner 可不通知就终止。缓解：只转发自己用户的加密 QUIC，不开放公开端口给任意人；在注册时写清用途；多厂商分散；定期导出配置，随时能迁移。**下单前建议先给 Hetzner 和 Vultr 发工单，问"自有中继服务（加密 UDP 转发）是否允许"，把回复存档。**
3. **单区域延迟。** 一台机器只覆盖一部分美国用户。美东 Ashburn 到美西大约 60–70 ms 往返【未核实，经验值，需实测】。至少东西各一个；之后用 `nat-lab` 和真实用户数据按地区选点。
4. **价格变动。** Hetzner 2025 年美国流量额度下调了一次，评测提到 2026-06-15 又有调价，我没核实。成本模型要留 2 倍余量，并每季度重读价格页。
5. **本文档未覆盖的内容：** 各家美国区域的精确名单、UDP 的明文条款、DDoS 防护容量。这些在【未核实】处，要在选型前补齐。

## 6. 其他可能更便宜的厂商

没发现"明显更便宜且信誉好"的新厂商。BuyVM 和 OVH 的不限量价最低，但缺货和条款问题见上。所以没有额外加入。

## 7. 下一步

1. 在 Hetzner 控制台读美国套餐价格表和内含额度，把本文二手数字替换成官方数字。
2. 给 Hetzner、Vultr 工单，问中继用途是否允许。
3. 在 Ashburn 和 Hillsboro 各拉一台，跑 `nat-lab` 的中继路径，实测吞吐、丢包、往返延迟，确认 300–500 Mbit/s 的"无保证"对我们是否够用（单机 100 个并发会话约 230 Mbps 均值，突发更高）。

## 8. 第一期上线的决定（产品负责人 12-06）

- 两台 Hetzner 美国机器：美东 Ashburn、美西 Hillsboro，2 核 2 GB；每台按同时 100 路中继计划容量。
- 上线前要补的（都在 `crates/server`、`crates/net`）：
  1. **按延迟选中继节点**：现在按角色、负载、会员额度选（`Directory::plan_relay`），不看地理位置。两个区域以后，
     西海岸的两台设备可能被安排到东海岸的节点，往返平白多 60–70 ms【按横跨美国的常见往返推算】。
     做法见 `F-nat.md` 第 10 节：两端各量到每个节点的往返，选合计最小的。
  2. **每台节点设上限**（先定 100 路），满了分到另一台；两台都满时如实告诉用户，不硬挤。
  3. **压测**：在这个机型上跑 `crates/server/tests/load.rs`，同时 100 路以上，记下吞吐、丢包、CPU，结果写回本文。
  4. **问条款**：给 Hetzner 发工单，确认可以跑自己的加密 UDP 中继（产品负责人发）。
- 以后（赚了钱再做，12-06 定）：同一地区多台组集群（扩容、单台挂了不影响），跨地区集群（更多区域、节点之间转发）。现有集群代码已支持多节点和故障切换，按延迟选节点做好后可以直接加机器。
- 现有一台 Hetzner 纽伦堡（德国）的机器（12-06）：适合先做测试服务器和信令，以后当欧洲节点；不适合给美国用户当中继。中继往返是两端到节点之和，美东到德国常见往返约 90 ms【常见值，未实测】，两个美东用户经纽伦堡约 180 ms，美西更多。按延迟选节点做好后，它留在集群里只服务近的用户。
