# 部署 PeerDesk 服务端（Linux）

目标：在一台 Linux 机器上跑 `peerdesk-server`，让家里和办公室的两台电脑通过它互相找到对方并连接。

## 1. 服务端做什么

| 功能 | 说明 | 端口 |
|---|---|---|
| 信令 | 被控端在这里登记在线；控制端用设备指纹找到它，交换双方的公网地址 | UDP 4433 |
| 打洞 | 服务器告诉两边对方的公网地址，两边同时发包，在各自的 NAT 上打通一条直连通道 | 同上 |
| 中继 | 直连打不通（对称 NAT、严格防火墙）时，数据经服务器转发 | UDP 3478 |
| 管理页面 | 在线设备数、中继转发总量（`/api/status`） | TCP 8080，只绑定本机 |

**成本。** 信令和打洞只有几个很小的包，流量可以忽略。**中继**不一样：画面和输入全部经过服务器，
占用服务器的上行和下行带宽各一份。一路 1080p 远程桌面的中继流量，静止时很小，操作和滚动画面时可到几 Mbps
（具体数字以你的实际画面为准，管理页面的 `/api/status` 里有转发总量可以自己量）。
按流量计费的云服务器（常见的是出方向流量收费）要留意这一项；包月带宽的机器就是看峰值够不够。
能直连的连接不走中继，所以直连成功率越高，服务器越省钱，体验也越好。

## 1.1 多节点集群

一个节点够用时不需要集群。要做付费/免费分流、故障切换或分摊中继流量，可以跑多个节点：
付费节点（`role = "paid"`）优先服务会员，免费节点（`role = "free"`）服务其他人并限额
（默认每台设备每 10 分钟 200 MB，可配置），满了自动溢出。节点之间用 `cluster_secret` 认证，会员令牌和中继票据用 `billing_secret` 签名。
Docker 三节点示例、加节点、签发会员令牌、防火墙端口和单二进制多节点部署步骤见
[deploy/docker/README.md](../deploy/docker/README.md)。服务端并发压力测试在提交信息里写 `[load]` 触发（同一份说明里有介绍）。

账号与设备目录属于当前自建节点。账号 HTTPS 反代和 UDP 信令必须指向同一节点。多个节点可以分摊中继流量，账号、通讯录和登录会话不会经集群心跳复制。

## 2. 前提

- 一台有**公网 IP** 的 Linux 机器（x86-64，有 systemd）。家里的机器放在 NAT 后面也行，但要在路由器上把
  UDP 4433 和 UDP 3478 转发到它，并用 `--public-ip` 指定路由器的公网 IP。
- 在信令节点放行 UDP 4433 和中继所需的 UDP 3478。在账号域名的反向代理上放行 TCP 443 并配置有效证书。
- root 权限。

## 3. 安装

1. 在 CI 的构建产物里下载 `peerdesk-server-<提交>-linux-x64.tar.gz`（提交信息带 `[pkg]` 时生成，
   产物名 `peerdesk-<提交>-linux-server`，解压后得到这个 tar.gz），传到服务器。
2. 安装：

   ```bash
   tar xzf peerdesk-server-*-linux-x64.tar.gz
   cd peerdesk-server-*-linux-x64
   sudo ./install.sh                      # 自动探测公网 IP
   sudo ./install.sh --public-ip 1.2.3.4  # 探测不到、或机器在 NAT 后面时手工指定
   ```

   脚本做的事：创建系统用户 `peerdesk`；二进制装到 `/usr/local/bin/peerdesk-server`；
   配置写到 `/etc/peerdesk/server.toml`（已存在就保留）；systemd 单元装到
   `/etc/systemd/system/peerdesk-server.service`；启动并设为开机自启；最后打印服务器指纹。
   首次安装会提示创建客户端账号，已有账号的升级保留原数据。请在开放客户端访问前完成下方的 HTTPS 反代。
3. 检查状态：

   ```bash
   systemctl status peerdesk-server
   curl -s http://127.0.0.1:8080/api/status
   ```

单独运行二进制时，先将 `data_dir` 指向可写目录，按[自建登录与记住密码](#自建登录与记住密码)初始化账号，再运行 `./peerdesk-server server.toml`。

## 4. 防火墙

```bash
# ufw（Ubuntu / Debian）
sudo ufw allow 4433/udp
sudo ufw allow 3478/udp

# firewalld（CentOS / Rocky / Fedora）
sudo firewall-cmd --permanent --add-port=4433/udp --add-port=3478/udp
sudo firewall-cmd --reload
```

云服务器还有一层**安全组**（阿里云、腾讯云、AWS、Azure 等）：在控制台给这台实例的入方向规则添加
UDP 4433 和 UDP 3478，来源 `0.0.0.0/0`。只改系统防火墙不改安全组，外面仍然连不上。
管理端口 8080 不要放行。

## 5. 服务器指纹

客户端靠指纹确认连到的是你的服务器，而不是别人冒充的。指纹是服务器证书的 SHA-256（64 个十六进制字符）。

- `install.sh` 结束时会打印。
- 随时可以从日志里再查：`journalctl -u peerdesk-server | grep 指纹`，启动时有一行
  `信令 0.0.0.0:4433，服务器指纹 <64 位十六进制>`。

指纹保存在 `/var/lib/peerdesk` 里的证书和私钥上，重启、升级不会变。

## 6. 两台电脑怎么用

两台电脑的 PeerDesk 窗口最下面都有“服务器（用设备码连接）”，填一次就记住：

- **服务器地址**：`<公网IP>:4433`
- **服务器指纹**：上一步的 64 位十六进制（防止连到冒充的服务器）

然后：

1. 家里的电脑（被控端）：勾选“允许远程控制”。macOS 上先按窗口里的权限向导授权。
   登记成功后“本机”里会显示 9 位**设备码**（例如 `123 456 789`）和**密码**。设备码固定不变，
   服务器重启也不变（存在服务器的 `/var/lib/peerdesk/device-codes.txt`）。
2. 办公室的电脑（控制端）：在“对方设备码或地址”里输入设备码，填密码，点连接。

连接建立后会显示走的是直连还是中继。命令行：被控端 `peerdesk host --server <IP>:4433 --server-pin <指纹>`
会打印设备码；控制端 `peerdesk connect --server <IP>:4433 --server-pin <指纹> --device <设备码> --password <密码>`，
会打印连接路径和各阶段耗时。

## 6.1 出问题时发日志

- 客户端：窗口里“服务器”一栏点“打开日志文件夹”，把 `peerdesk.log` 发出来。里面有连接各阶段的耗时
  （连服务器、查询对方、直连尝试、中继）、直连失败的原因，以及会话中每秒一行的统计：
  发送端（帧数、画面码率、线上码率、目标码率、帧率上限、编码耗时、在途数据、丢失、重传、RTT），
  接收端（帧数、码率、两帧最长间隔即卡顿、作废、纠错恢复、坏帧、RTT）。不记录画面、键盘内容和密码。
  日志超过 8 MB 自动轮换，最多占 16 MB。
- 服务端：`journalctl -u peerdesk-server --since "1 hour ago"`，有设备登记、牵线（对方是否在线、中继是否分配）。

## 6.2 应用内更新

服务器的**更新目录**里放着新版安装包，客户端发现比自己新的就提示用户下载安装；没有放东西，客户端什么都不会提示。

**配置。** `server.toml` 里的 `update_dir`，不写时是 `<data_dir>/updates`（systemd 部署即 `/var/lib/peerdesk/updates`）。
目录不存在时，服务器启动会自动创建，并在日志里写一行 `更新目录：<路径>（把安装包和清单拷进来即可）`。

**怎么放。** 只要把文件拷进去，不用重启，不用改配置：
- 推荐按日期建文件夹：`updates/2026-12-07/`。服务器会往下找两层（`updates/`、`updates/<日期>/`、`updates/<日期>/<子目录>/`），再深的不看。
- 每个平台拷**两个文件**（都在 CI 的打包产物里，提交信息带 `[pkg]` 时生成，两个文件在同一个产物里）：

  | 平台 | 安装包 | 清单 |
  |---|---|---|
  | Windows | `peerdesk-<提交>-windows-x64-setup.exe` | `peerdesk-<提交>-windows-x64-setup.exe.manifest.toml` |
  | macOS（通用，Apple 芯片和 Intel 都能用） | `peerdesk-<提交>-macos-universal.dmg` | `peerdesk-<提交>-macos-universal.dmg.manifest.toml` |

  清单是打包脚本自动写的（平台、版本、提交号、提交时间、文件名、大小、sha256），不用手改。
  先拷安装包、最后拷清单最好；先拷清单也不要紧，没拷完的包（大小对不上）不会被提供，拷完后下一分钟自动生效。
- 同一个平台里有多个包时，**提交时间最晚的**为最新，旧包留着不影响。想撤回某个版本，把它的清单删掉。
- 用 root 拷贝即可（`sudo cp`），服务进程只需要能读。

**服务器每分钟重新扫描一次**目录。下面这些包不会提供，原因写进日志（同一个问题只记一次，不会每分钟刷屏）：
清单读不懂或字段不合理、清单里的安装包找不到、大小和清单不符（没拷完）、sha256 和清单不符（拷坏了或被换过）。

**怎么确认生效。**
1. 服务端日志（`journalctl -u peerdesk-server`）出现 `可提供的更新：windows-x64 0.1.0 … （提交 abc1234）`，说明这个包通过了校验；
   没有的话，找 `更新清单 … 不提供：<原因>`。
2. 客户端（版本比这个包旧，并且提交时间更早）登记上服务器后，首页顶上出现一条不挡操作的提示
   “有新版本 v0.1.0 · abc1234”，旁边的按钮是“下载并安装”（英文界面：“New version v0.1.0 · abc1234 is available”和“Download and install”）；
   也可以点右上角“更多”菜单里的“检查更新”立刻查。服务端日志会有一行 `更新查询：… 告诉它有新版 …`，点下载后有 `更新包下载开始` 和 `更新包下载发完`。
   下载好的文件在用户的“下载”文件夹（没有就在临时目录），Windows 会运行安装程序，macOS 会打开 .dmg。
3. 客户端只在“提交不同且提交时间更新”时提示，所以装着同一个包的机器不会提示。

**旧版服务器**不认识更新请求，客户端会在日志里记一行并当作没有更新，不会弹错误。
同时最多 8 个下载在发送，再多的客户端会看到“下载的人太多了，请再试一次”，稍后点“重试下载”。

## 7. 升级、卸载、日志

**升级**：下载新包，解压，再运行一次 `sudo ./install.sh`。二进制和 systemd 单元会更新，
`/etc/peerdesk/server.toml` 和 `/var/lib/peerdesk` 保留，指纹不变。重启期间已有的会话会断开。
新版配置里有新增选项时，对照包里的 `server.toml` 手工加。

**卸载**：

```bash
sudo systemctl disable --now peerdesk-server
sudo rm /etc/systemd/system/peerdesk-server.service /usr/local/bin/peerdesk-server
sudo systemctl daemon-reload
# 下面两项会删除服务器身份，指纹随之作废；以后重装要让所有客户端重新填指纹
sudo rm -r /etc/peerdesk /var/lib/peerdesk
sudo userdel peerdesk
```

**日志**：

```bash
journalctl -u peerdesk-server -f          # 实时
journalctl -u peerdesk-server --since today
```

## 8. 排错

**连不上服务器（超时）**——端口被挡。依次确认：
1. 服务在跑：`systemctl status peerdesk-server`；监听了：`sudo ss -ulnp | grep -E '4433|3478'`。
2. 系统防火墙放行了 UDP（第 4 节），云安全组也放行了。
3. 在服务器上抓包：`sudo tcpdump -ni any udp port 4433`，同时让客户端连；一个包都没有，就是路径上被挡
   （安全组、运营商、公司网络禁止 UDP 出站）。公司网络常常只放行 TCP，换个网络试一下可以快速判断。

**只能走中继，直连始终不成功**——不一定是故障：任意一端在对称 NAT（部分公司网络、运营商级 NAT）后面时，
打洞本来就失败。检查 `/etc/peerdesk/server.toml` 中的 `relay_advertise`。可填写公网 IP 和端口或中继域名。
例如 `relay.example.org` 默认沿用 `relay_listen` 的端口，外部端口不同可填 `relay.example.org:5349`。
节点启动时解析域名，随后每分钟重新查询。查询失败时保留上次可用地址。变更配置文件后执行 `sudo systemctl restart peerdesk-server`。
直连率低会增加服务器流量成本，
但连接仍然可用。

**中继也不通，信令正常**——几乎都是 UDP 3478 没放行，或 `relay_advertise` 写错。

**指纹不匹配**——客户端报指纹对不上。常见原因：`/var/lib/peerdesk` 被删除或机器重装，服务器重新生成了身份，
指纹变了。先用 `journalctl -u peerdesk-server | grep 指纹` 看当前指纹，确认这确实是你的服务器
（不是被人冒充，也不是填错地址），再把新指纹填到所有客户端。以后重装前先备份 `/var/lib/peerdesk`。

**服务启动失败**——`journalctl -u peerdesk-server -n 50` 里有原因，常见的是配置文件语法错误
（未知字段会报错）、端口被占用，或配置里还留着 `__PUBLIC_IP__`（用 `install.sh --public-ip` 重装或手工改）。

## 自建登录与记住密码

### 管理员访问码

Linux 安装程序首次创建随机 admin_token，写到 /etc/peerdesk/server.toml，权限 0640。管理员从安装终端或配置文件读取，重启和升级沿用。不用安装程序时，首次启动会将访问码写到可写的 node 配置。只读容器镜像没有预设访问码时，改存持久卷的 data_dir/admin.toml。Compose 沿用 .env 中的 PEERDESK_ADMIN_TOKEN。不要把实际访问码贴进工单、命令历史或客户端。

首次执行 `install.sh` 时按提示输入客户端账号（1 至 40 个字符）和密码（至少 10 个字符，最多 256 字节）。密码输入不回显，需确认两遍。自动部署可用受限的标准输入流依次提供账号、密码两行。已有账号文件时不会重置账号。禁止匿名连接，即使尚未创建账号或删除了最后一个账号也一样。

直接运行二进制时，在首次启动服务前向 `peerdesk-server --init-account server.toml` 的标准输入提供同样的两行数据。用 SSH 端口转发到服务器的 127.0.0.1:8080，在本机打开 http://127.0.0.1:8080/admin，输入管理访问码，可在「自建客户端账号」添加其他用户、重置密码或删除账号。重置密码撤销该用户所有登录会话，保留通讯录和远控密码。删除账号会同时删除该用户的通讯录和远控密码，请提前确认。

### 客户端和 HTTPS

**升级时请将信令、控制端和被控端一起更新**。它们只接受 TLS 1.3 的 X25519MLKEM768 混合密钥交换。任一端仍在使用旧版时，直连和中继均会握手失败。自建账号的 HTTPS 入口也必须支持该组和 WebPKI 公共根信任的域名证书。Android、iOS 和桌面客户端不读取设备私装的根证书。当前的身份验证方式和运维要求见[传输说明](post-quantum.md)。

账号服务与信令可以是同一台机器。使用自己的 HTTPS 域名反代自建服务器，公网只放行以下客户端接口。管理页面和其他 /api/ 路由仅允许通过可信内网或 SSH 访问。示例放在配置了证书的独立 Nginx server 块。

带 OpenSSL 3.5+ 的 Nginx 可使用下列设置。还要在同一监听地址的默认站点使用相同 TLS 策略，如有冲突需为该域名单独分配监听地址。替换现有同名指令，保留证书路径和 HTTPS 监听。先检查 nginx -t，再重载。手工验证时用 openssl s_client 分别带 -tls1_3 -groups X25519MLKEM768 和 -tls1_3 -groups X25519，前者应成功并通过证书、主机名验证，后者应收到 TLS 拒绝。

~~~nginx
ssl_protocols TLSv1.3;
ssl_ecdh_curve X25519MLKEM768;
ssl_session_cache off;
ssl_session_tickets off;
ssl_conf_command NumTickets 0;
ssl_early_data off;

location ~ "^/api/(login|logout|passwords/[0-9]{9}|device/(host-access|peers(/access)?|book(/[0-9]{9})?))$" {
    access_log off;
    proxy_pass http://127.0.0.1:8080;
    proxy_set_header Authorization $http_authorization;
    proxy_set_header Cookie "";
    proxy_cache off;
    proxy_next_upstream off;
    add_header Cache-Control "no-store" always;
}
location / { return 404; }
~~~

在客户端切到自建服务器，填入信令地址和安装时显示的证书指纹，再用独立 HTTPS 地址与普通账号登录。自建会话保留在内存里，最长一天，可同时登录多台设备，服务进程重启后需重新登录。自建服务器之间不会同步账号。不会向 PeerDeskWeb 发送自建密码。

升级自建服务后，在更新桌面客户端前确认 HTTPS 代理允许 `POST /api/device/host-access`。该接口使用当前账号和安装身份保存这台电脑的被控方式与长期密码，独立于记住的远端密码。两类记录共用服务端密码库。仅临时模式不上传临时密码。请勿记录请求正文、响应正文或凭据。接口未开放或密钥丢失时，客户端会提示读取失败，修复后可在设置中重试。

先更新自建服务器，再更新客户端。登录或开启共享时立即上报本机，之后每 60 秒上报本机状态并续期共享授权。桌面端和前台手机每 2 秒通过同一个请求查询设备状态和通讯录变化。本机编辑成功后立即刷新，其他设备在下次成功查询时看到修改。手机回到前台会重新查询。

`GET` 和 `PUT /api/device/peers` 都返回设备状态及 `book_version`。首次查询会附带完整的 `book`。后续请求在查询参数中带上该版本，只有通讯录内容变化时才重新传输列表。删除最后一项会返回空数组。最近上报时间、主机指纹和共享授权的变化不会触发通讯录下载。反向代理应保留查询参数并关闭账号接口缓存。

单次查询按账号和九位设备码合并上报，排除本机和没有设备码的会话，最多返回最近上报的 128 台设备。设备同名时按设备码分别显示。已保存设备的名称、收藏与最多四层分组路径随账号同步。空分组、仅本机列表和连接历史留在当前设备。每个账号最多可添加 5000 台设备。满额后仍可改名、收藏和删除，先移除一台即可再添加。服务端对超额新增返回 HTTP 409。通讯录有变动时，同一响应携带完整列表，客户端校验后整体替换当前账号的通讯录。设备状态和通讯录查询的响应正文上限是 5 MiB，其他账号接口为 256 KiB。超限时拒绝整份响应，以免部分列表覆盖本机数据。这个限制与文件传输大小无关。

iOS 暂只支持控制其他设备。连接同账号主机时校验当前会话、设备码与主机指纹，控制授权只对短期有效的共享会话生效。退出登录或切换服务器会清空本机显示的账号列表与授权，保留服务端通讯录和其他设备会话。手动添加的本机设备、分组与最近连接按服务器和账号分别保存，重新登录原账号即可恢复。旧版没有账号归属的本机设备簿保留在原位置，不会自动关联到首先登录的账号。网络中断或强制结束进程时，自建节点在最后一次上报 100 秒后停止签发授权，150 秒后从在线列表移除。

登录密码经过带随机盐的 PBKDF2-HMAC-SHA256 单向处理。选择记住的远控长期密码会在自建服务端按条目使用 ML-KEM-768 和 AES-256-GCM 进行加密，和用户、设备码、被控机证书指纹关联。需要信任运行服务的机器及 HTTPS 终止点。将 data_dir/local-users.json、data_dir/vault.seed、服务器证书及安装配置纳入受限备份，密钥与密文分开保管。丢失密码库密钥不能恢复已有密文。
