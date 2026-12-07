# Android 签名（预览版 APK 覆盖安装）

CI 编出的预览版 APK 是 release 构建，用一把固定的密钥签名。Android 只允许同一把密钥签的新包覆盖旧包；
以前的 debug 构建每次都在新的机器上生成调试密钥，所以装不上。

## GitHub Actions secrets

在仓库 Settings → Secrets and variables → Actions 里添加：

| 名字 | 内容 |
|---|---|
| `ANDROID_KEYSTORE_B64` | `.jks` 文件的 base64 |
| `ANDROID_KEYSTORE_PASSWORD` | 库密码（也是密钥密码，两者相同） |

密钥别名固定为 `peerdesk`。没配置时（复刻仓库、拉取请求、还没配好）CI 打出警告，退回调试签名，APK 不能覆盖安装更早的版本。

## 生成密钥（只做一次）

```bash
keytool -genkeypair -v -keystore peerdesk-release.jks -alias peerdesk \
  -keyalg RSA -keysize 4096 -validity 36500 \
  -storepass '<密码>' -keypass '<同一个密码>' -dname "CN=PeerDesk"
```

## 转成 base64

- macOS：`base64 -i peerdesk-release.jks | pbcopy`
- Windows（PowerShell）：`[Convert]::ToBase64String([IO.File]::ReadAllBytes("peerdesk-release.jks")) | Set-Clipboard`
- Linux：`base64 -w0 peerdesk-release.jks`

粘贴到 `ANDROID_KEYSTORE_B64`。`.jks` 文件不要提交进仓库。

## 必须备份

`.jks` 和密码要备份到安全的地方（密码管理器、加密网盘）。丢了就没法再签出能覆盖安装的包，所有用户只能先卸载再装。

## 第一次切换

之前装的是 debug 签名的包，换成这把密钥后的第一次安装要先卸载一次；之后就能直接覆盖。
`versionCode` 取 CI 的运行序号（每次递增），本地构建是 1。

## 本地构建

```bash
PEERDESK_KEYSTORE=/path/to/peerdesk-release.jks PEERDESK_KEYSTORE_PASSWORD='…' scripts/android-build.sh
```

不设 `PEERDESK_KEYSTORE` 时编 debug 包。
