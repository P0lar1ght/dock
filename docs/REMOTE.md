# 远程连接：`dock serve --remote`

把 Dock 放在一台常开的机器上（VPS、家里的服务器），
在别的机器上用桌面 GUI 或浏览器 UI 连它。

## 思路

- Dock **只绑回环**（默认 `127.0.0.1:18990`），自己不对公网开端口。
- TLS 与对外暴露交给前面的反向代理（Caddy / nginx），或者 Tailscale；
  能 SSH 到这台机器的话，桌面 GUI 也可以自己开 SSH 隧道，什么都不用对外开。
- 客户端用**设备令牌**鉴权（`dock device add`），不走本机那套 Origin 配对。
- 远程模式不挂配对与 ticket 的 HTTP 路由：公网上的人连配对申请都发不了。

```
客户端（GUI / 浏览器 UI）──wss──▶ 反向代理（TLS）──ws──▶ 127.0.0.1:18990 dock serve --remote
桌面 GUI ──ssh -L（本机 127.0.0.1:随机端口）──▶ 127.0.0.1:18990 dock serve --remote
```

## 1. 签设备令牌

在跑 Dock 的那台机器上：

```bash
dock device add laptop       # 令牌只显示这一次，抄到客户端
dock device list             # 看有哪些设备、最后一次什么时候用
dock device revoke laptop    # 撤销：立刻失效，连着的连接几秒内断开
```

- 盘上只存令牌的 sha256：`$DOCK_HOME/devices.json`（unix 上 0600）。
- 丢了就撤销重签，没有「找回」。
- 一台设备一枚令牌，方便单独撤销。

## 2. 起常驻网关

```bash
dock serve --remote                      # 默认 127.0.0.1:18990
dock serve --remote --bind 127.0.0.1:9000
```

- 端口被占用就直接报错，不会像本机模式那样顺延（代理只认配好的端口）。
- 不看 stdin，跑到 SIGINT / SIGTERM 为止。
- 工作目录就是默认项目目录；会话按目录落在 `$DOCK_HOME/sessions/`。

systemd 示例（`/etc/systemd/system/dock.service`）：

- 启用并启动：`systemctl enable --now dock`；看日志：`journalctl -u dock -f`。

```ini
[Unit]
Description=Dock remote gateway
After=network-online.target

[Service]
User=dock
WorkingDirectory=/home/dock/work
ExecStart=/usr/local/bin/dock serve --remote
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

## 3. 前面挂 TLS

### Caddy（自动签证书）

```caddyfile
dock.example.com {
    reverse_proxy 127.0.0.1:18990
}
```

Caddy 会自己处理 WebSocket 升级。

### nginx

```nginx
server {
    listen 443 ssl;
    server_name dock.example.com;
    # ssl_certificate / ssl_certificate_key 照你的证书配

    location /api/ws {
        proxy_pass http://127.0.0.1:18990;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_read_timeout 1h;
    }
}
```

- `proxy_read_timeout` 要够长：会话一轮可能跑很久，中途没有消息。
- 建议在代理上再加限速（比如 nginx `limit_req`）。

### Tailscale（不开公网端口）

- 两台机器进同一个 tailnet。
- 用 `tailscale serve` 把 `127.0.0.1:18990` 暴露成 tailnet 内的 https 地址。

## 4. 客户端

### 桌面 GUI

- 设置 → 网关与设备 → 连接 →「+ 添加远程 Dock」：填名字、连接方式、令牌，可以先「测试连接」。
- 连接方式「SSH 隧道」（能 SSH 到这台机器就用它，不用挂代理）：
  - 填用户、主机、端口、远端端口（默认 18990）；登录方式选「密钥」（私钥，空着用 ssh-agent /
    `~/.ssh/config`）或「密码」（只存进钥匙串，经 `SSH_ASKPASS` 交给 ssh，不进命令行）。
  - GUI 自己开 `ssh -N -L`，本机端口随机、只绑 `127.0.0.1`，不会暴露到局域网。
  - ssh 断了（网络抖动、进程被杀），GUI 自动重连时会重开隧道。密钥登录用 `BatchMode`，不弹密码框。
  - 设备令牌可以不填：第一次连接时 GUI 经 SSH 在远端跑 `dock device add dock-gui-<连接 id>`
    （同名的先撤掉），令牌存进钥匙串。`dock device list` 里能看到它。
  - 远端 Dock 没在跑时 GUI 经 SSH 拉起来：
    - 没填启动命令：`nohup dock serve --remote --bind 127.0.0.1:<远端端口>` 放后台，不要求 systemd。
      pid 和日志在远端 `$DOCK_HOME/serve-<端口>.pid`、`serve-<端口>.log`（默认 `~/.dock`）。
      `dock` 按 PATH、登录 shell 的 PATH、`~/.cargo/bin`、`~/.local/bin`、`/usr/local/bin` 的顺序找。
    - 填了启动命令（如 `systemctl start dock`）就跑它；要 SSH 用户有权限执行。
    - 远端开了 systemd-logind 的 `KillUserProcesses=yes` 时，SSH 断开会带走后台进程：
      `loginctl enable-linger <用户>`，或改用 systemd 单元 + 启动命令。
  - 设置「网关与设备」→「当前连接」：看正连着的那台、重启远端 Dock（停掉再拉起来）、
    令牌失效时「重签令牌」。
- 连接方式「地址」：反向代理 / Tailscale 的 `https://` 地址，或自己开的隧道 `http://127.0.0.1:端口`。
- 令牌、SSH 密码只存进 macOS 钥匙串，全部远程连接共用一条（启动后授权一次）。
- 连着远程时本机不拉起 Dock；本机终端、「在访达中显示」不出现（路径在远端）。
- 设置页改的是远端那台 Dock 的配置，本机配置不动。
- 新建对话选目录走应用内的框，经网关 `fs/dirs` 看远端目录；也可以直接填路径。
- 令牌被撤销 / 无效：会话区顶上红条，不再重连，点「连接设置」换一个。

### 浏览器 UI（SDK）

- 地址填 `https://dock.example.com`（浏览器 UI SDK 的 `gatewayUrl`）。
- 令牌填 `dock device add` 打印的那串（SDK 的 `deviceToken`）。
- SDK 在令牌模式下只接受 `https://`；`http://` 只允许回环（SSH 隧道、本机测试）。

## 安全要点

- 令牌等于这台 Dock 的全部能力（读写工作区、跑命令、看浏览器画面），当密码对待。
- 令牌也能改这台 Dock 的设置（模型、密钥、MCP、插件）、签 / 撤别的设备令牌。
- 怀疑令牌泄漏：撤掉它之后再看一遍 `dock device list`，不认识的设备一并撤销（泄漏的令牌可能已经给自己签了新的）。
- 同一条连接鉴权失败 5 次会被断开；全局限速交给代理。
- 令牌不绑 Origin：拿到令牌的任何客户端都能连，所以只在 https 上传。
- 网关日志（stderr）会记「设备 X 已连接」。
