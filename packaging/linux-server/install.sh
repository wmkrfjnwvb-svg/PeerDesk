#!/usr/bin/env bash
# PeerDesk 服务端安装脚本：需要 root，可以重复运行（升级时再跑一次即可）。
# 用法：sudo ./install.sh [--public-ip <公网IP>]
#   --public-ip  写进配置里的 relay_advertise。不给时自动探测，探测不到就报错退出。
set -euo pipefail
cd "$(dirname "$0")"

if [ "$(id -u)" -ne 0 ]; then
  echo "错误：需要 root 权限。请用 sudo ./install.sh 运行。" >&2
  exit 1
fi
if ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then
  echo "错误：这台机器没有运行 systemd，脚本无法托管服务。" >&2
  echo "解决办法：手工运行 peerdesk-server <配置文件>，见 部署说明.md。" >&2
  exit 1
fi

public_ip=""
while [ $# -gt 0 ]; do
  case $1 in
    --public-ip) public_ip=${2:-}; shift 2 ;;
    *) echo "用法：sudo ./install.sh [--public-ip <公网IP>]" >&2; exit 2 ;;
  esac
done

# 1. 用户和文件
if ! id peerdesk >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/peerdesk --no-create-home --shell /usr/sbin/nologin peerdesk
  echo "已创建系统用户 peerdesk"
fi
install -m 0755 peerdesk-server /usr/local/bin/peerdesk-server
install -d -m 0755 /etc/peerdesk
install -m 0644 peerdesk-server.service /etc/systemd/system/peerdesk-server.service

# 2. 配置：已有就保留，不覆盖用户的修改
if [ -f /etc/peerdesk/server.toml ]; then
  echo "保留已有配置 /etc/peerdesk/server.toml（新版示例见 $PWD/server.toml）"
else
  install -m 0644 server.toml /etc/peerdesk/server.toml
fi
if grep -q '__PUBLIC_IP__' /etc/peerdesk/server.toml; then
  if [ -z "$public_ip" ] && command -v curl >/dev/null 2>&1; then
    for url in https://api.ipify.org https://ifconfig.me https://icanhazip.com; do
      public_ip=$(curl -4 -fsS --max-time 5 "$url" 2>/dev/null | tr -d '[:space:]' || true)
      case $public_ip in *[!0-9.]*) public_ip="" ;; *) ;; esac
      if [ -n "$public_ip" ]; then break; fi
    done
  fi
  if [ -z "$public_ip" ]; then
    echo "错误：探测不到公网 IP，中继地址没法填。" >&2
    echo "解决办法：sudo ./install.sh --public-ip <服务器公网IP>" >&2
    exit 1
  fi
  sed -i "s/__PUBLIC_IP__/$public_ip/" /etc/peerdesk/server.toml
  echo "中继地址 relay_advertise 已设为 $public_ip:3478（不对请改 /etc/peerdesk/server.toml）"
fi

# systemd 的 ProtectSystem=strict 禁止服务写 /etc，由安装程序首次生成。
conf=/etc/peerdesk/server.toml
admin_code=""
if ! grep -Eq '^[[:space:]]*admin_token[[:space:]]*=' "$conf"; then
  umask 077
  admin_code=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
  [[ $admin_code =~ ^[a-f0-9]{32}$ ]] || exit 1
  temp=$(mktemp /etc/peerdesk/server.toml.XXXXXXXX)
  trap 'rm -f "$temp"' EXIT
  { printf 'admin_token = "%s"\n' "$admin_code"; cat "$conf"; } > "$temp"
  chown root:peerdesk "$temp"
  chmod 0640 "$temp"
  mv "$temp" "$conf"
  trap - EXIT
fi
# 首装直接创建普通登录账号。升级只检查，不重置用户、密码或管理访问码。
install -d -o peerdesk -g peerdesk -m 0700 /var/lib/peerdesk
as_service=(runuser -u peerdesk -- /usr/local/bin/peerdesk-server)
if "${as_service[@]}" --account-status "$conf"; then
  echo "保留已有自建账号。"
else
  rc=$?
  if [[ $rc != 3 ]]; then exit "$rc"; fi
  if [[ -t 0 ]]; then
    echo "创建客户端登录账号。请在自己的电脑和手机上使用同一账号，管理访问码另行保管。"
    IFS= read -r -p '账号（1–40 个字符）：' username
    while true; do
      IFS= read -rs -p '密码（至少 10 个字符）：' password
      printf '\n'
      IFS= read -rs -p '再次输入密码：' confirm
      printf '\n'
      if [[ "$password" == "$confirm" && ${#password} -ge 10 ]]; then break; fi
      echo "两次密码不一致或长度不足，请重新输入。"
    done
    printf '%s\n%s\n' "$username" "$password" | "${as_service[@]}" --init-account "$conf"
    unset username password confirm
  else
    # 非交互安装从标准输入依次读取两行。没有提供时终止，禁止匿名回退。
    "${as_service[@]}" --init-account "$conf"
  fi
fi
# 3. 启动（升级时重启）
systemctl daemon-reload
systemctl enable peerdesk-server >/dev/null 2>&1
systemctl restart peerdesk-server
sleep 2
if ! systemctl is-active --quiet peerdesk-server; then
  echo "错误：服务没有起来。最近的日志：" >&2
  journalctl -u peerdesk-server -n 20 --no-pager >&2 || true
  echo "解决办法：根据上面的错误修改 /etc/peerdesk/server.toml，再 sudo systemctl restart peerdesk-server。" >&2
  exit 1
fi

# 4. 打印指纹（来自本次启动的日志）
fp=""
for _ in 1 2 3 4 5; do
  fp=$(journalctl -u peerdesk-server -n 50 --no-pager -o cat 2>/dev/null | grep -o '服务器指纹 [0-9a-f]*' | tail -1 | cut -d' ' -f2 || true)
  if [ -n "$fp" ]; then break; fi
  sleep 1
done
echo
echo "安装完成，服务已启动并设为开机自启。"
if [ -n "$fp" ]; then
  echo "服务器指纹：$fp"
  echo "客户端填入：服务器地址 <公网IP>:4433 和上面的指纹。"
else
  echo "没能从日志里读到指纹，请手工查看：journalctl -u peerdesk-server | grep 指纹"
fi
echo "别忘了放行防火墙/云安全组的 UDP 4433 和 UDP 3478，见 部署说明.md。"

echo "客户端登录还需要 HTTPS 账号地址，请反代到 127.0.0.1:8080，只开放 /api/login、/api/logout、/api/device/、/api/passwords/。"
echo "本机管理平台 http://127.0.0.1:8080/admin，永久访问码见 $conf 的 admin_token。"
if [[ -t 1 && -n ${admin_code:-} ]]; then
  printf '首次生成管理访问码 %s\n' "$admin_code"
fi
