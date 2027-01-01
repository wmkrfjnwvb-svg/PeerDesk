PeerDesk 服务端（peerdesk-server）
====================================

信令和中继服务端：两台机器不在同一网络时，用来互相找到对方；打洞不通时转发数据（端到端加密，中继只见密文）。
普通用户用默认服务器即可，不需要它。自己部署时：

  peerdesk-server <配置文件>

客户端必须登录。Linux 安装脚本和 Docker Compose 的 init.sh 会在首次安装时提示创建账号。
单独运行二进制时，可通过本机 /admin 创建普通账号，也可以在首次启动前用 --init-account <配置文件>
从受保护的标准输入依次读取用户名和密码两行。请勿把密码写到命令行。管理员访问码只用于管理平台。
请按 docs/deploy-server.md 配置 HTTPS 反代，仅公开客户端接口，账号服务和信令指向同一节点。

配置示例见项目的 config 目录。生产部署推荐 Linux 服务端包（systemd 单元、安装脚本）或 Docker 镜像。
macOS 第一次运行前执行：xattr -d com.apple.quarantine peerdesk-server

------------------------------------------------------------------------

PeerDesk server (peerdesk-server): signaling and relay. Lets two machines on different networks find each other
and relays traffic when hole punching fails (end-to-end encrypted; the relay only sees ciphertext).
Regular users can use the default server. To self-host:

  peerdesk-server <config>

Client sign-in is required. The Linux installer and Docker Compose init.sh prompt for the first account.
For a standalone binary, use the local /admin page or run --init-account <config> before first startup
with the username and password on separate lines of protected standard input. Keep secrets out of arguments.
Expose only the client routes over HTTPS. Point both HTTPS and signaling to the same node.
See docs/deploy-server.md for the proxy settings.

See the config folder of the project for examples. For production use the Linux server package (systemd unit,
install script) or the Docker image. On macOS run `xattr -d com.apple.quarantine peerdesk-server` first.
