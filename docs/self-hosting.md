**简体中文** | [English](self-hosting.en.md)

# 自建牵线服务器和中继

软件默认用 `wss://p2pcli.aiqji.cn` 牵线，不自建也能用。想用自己的，在软件的 设置 → 网络 里换掉。

## 牵线 + 自建中继一体化（推荐）

`p2pcli-server` 现已内置 [`iroh-relay`](https://github.com/n0-computer/iroh) 中继引擎。只要给 Linux 服务器传一个 `--with-relay` 参数，**单个进程、一条命令**就能同时拉起牵线服务与私人加密中继，开机自动生成：
- 高强度随机 **Bearer Token**（自动持久化到数据目录，拒收未授权设备蹭流量，可配 `--relay-max-conns` 限制最大连接数与 `--relay-rate-limit-mbps` 限速）；
- 一键导入口令 `p2pcli://relay?...` 与终端半块字符二维码（桌面端可任意位置粘贴或图片扫码导入，也可在 设置 → 中继 分享给好友）；
- 使用自有或好友授权的非官方中继并开启「允许画面」时，**远程画面将自动解封**（自动适配清晰度与 H.265 优先编码，官方公共中继仍仅保留作终端保底，不走高带宽视频）。

### 一条命令安装（Linux + systemd，x86_64 / aarch64）

```sh
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh | sudo bash -s -- --with-relay
```

安装脚本内置**无域名双方案自动择优**：
1. **无域名自动化方案 A（`sslip.io` / `nip.io` + Let's Encrypt ACME）**：如果服务器公网 IP 可访问且 443 端口空闲，脚本默认（或指定 `--relay-mode sslip` / `--relay-mode nip`）会自动把公网 IP 映射为 `<ip-dashes>.sslip.io`，通过 ACME 自动签发受系统信任的免费 HTTPS 证书。
2. **无域名纯 IP / 非标准端口方案 B（自签 IP-SAN 证书 + SHA-256 指纹钉选）**：如果服务器没有域名且 80/443 端口已被 Nginx/Caddy 占用或安全组受限，脚本会（或指定 `--relay-mode self-signed`）自动在 TCP 8443 + UDP 7842 启动自签证书中继，生成绑定服务器 IP 的自签证书并把 SHA-256 指纹写入 `p2pcli://relay?...&fp=...`。客户端严格对这台主机的证书做 SHA-256 精确钉选，不关闭全局 TLS 校验。
3. **自有域名方案**：传入 `--relay-mode domain --relay-domain relay.example.com`。

升级时重跑不带安装参数的脚本即可只替换二进制并保留已有 Token、证书和指纹；在桌面端的 设置 → 中继 →「一键部署自建中继」也可直接通过 SSH 一键安装并自动导入节点。

### 常见手动运行示例

```sh
# 1. 纯 IP 自签 + 指纹钉选（不占 80/443，安全组只需放行 UDP 7788、TCP 8443、UDP 7842）
p2pcli-server --data-dir /var/lib/p2pcli --port 7788 --public-ip <公网IP> --with-relay

# 2. 自有域名或 <ip-dashes>.sslip.io + Let's Encrypt ACME（放行 TCP 80/443、UDP 7788/7842）
p2pcli-server --data-dir /var/lib/p2pcli --port 7788 --public-ip <公网IP> \
  --with-relay --relay-domain relay.example.com --relay-acme-email you@example.com
```

### Docker Compose 快速部署

仓库的 `crates/server/` 目录下已附带 [Dockerfile](../../crates/server/Dockerfile) 与 [docker-compose.yml](../../crates/server/docker-compose.yml)：

```sh
PUBLIC_IP=你的公网IP docker compose -f crates/server/docker-compose.yml up -d
docker compose -f crates/server/docker-compose.yml logs -f
```

启动日志里会打印 `RELAY_SHARE_LINK=p2pcli://relay?...` 和终端二维码，复制或扫码即可导入客户端。

---

## 牵线服务器补充说明

牵线服务器只负责发设备码、交换地址、转达 IPv6 发包通知，终端数据不经过它。有两种接法，客户端按地址写法自动区分：

| 写法 | 通道 | 适合 |
| --- | --- | --- |
| `公钥@IP:端口` 或 `公钥@域名:端口` | UDP（iroh，加密并认证服务器身份） | 自己有公网服务器 |
| `wss://域名` | WebSocket（TLS） | 放在 Cloudflare Workers 这类只支持 HTTP 的平台，不用自己维护服务器 |

两种接法连的是不同的服务器时，设备之间互相查不到；同一台自建服务器同时开 `--port` 和 `--ws-port` 两个入口时，走 UDP 和走 WebSocket 的设备能互相查到。

- `--ws-port` 开的是明文 WebSocket，对外用 `wss://` 时在前面加反向代理（例如 Caddy：`rdv.example.com { reverse_proxy 127.0.0.1:7789 }`），或者放在 CDN 后面。
- 仅想把牵线服务器部署在 Cloudflare Workers：见 `cloudflare/` 目录与 [cloudflare/README.md](../cloudflare/README.md)。
- 设备地图（桌面端首页）：牵线服务器按设备的外网 IP 查它在哪个城市，用的是 [ip2region](https://github.com/lionsoul2014/ip2region) 的 IP 库。把 `ip2region_v4.xdb`（和可选的 `ip2region_v6.xdb`）放在程序旁边或数据目录里，或者用 `--geoip-dir` 指定目录；一键安装脚本会自动下载。没放就查不到位置，别的功能不受影响。城市坐标来自 [GeoNames](https://www.geonames.org)（CC-BY 4.0），生成脚本见 `crates/server/geo/gen_coords.py`。
- 桌面端与 CLI 也支持继续用环境变量 `P2PCLI_RELAY`（可用逗号分隔多个 URL 或 `p2pcli://relay?...` 口令），未配置时默认保底使用内置公共节点池。

---

## 临时浏览器救援托管（`/rescue/`）

当需要给未安装客户端的临时电脑或手机浏览器进行扫码 / 口令应急救火时，`p2pcli-server` 可同步作为**零明文盲转接与静态前端托管端**：

- 构建极简独立浏览器救援前端产物：
  ```sh
  pnpm build:rescue   # 输出到 app/dist-rescue/（零 Tauri、零 Monaco、零本地持久化）
  ```
- 服务器启用静态托管：
  - 将 `app/dist-rescue/` 复制为服务器数据目录旁边的 `rescue-web/`，或通过 `--rescue-web-dir /path/to/dist-rescue` 指定目录；
  - 若需单独开启浏览器 HTTPS + WebSocket 救援端口，可传 `--rescue-https-port <端口>`（或直接放在 Nginx/Caddy TLS 反代后面）；
  - 可用 `--rescue-max-rooms <N>`（默认 32）与 `--rescue-max-ttl <秒>`（默认/上限 600 秒）限制并发与有效期；
  - 健康检查：`GET /v1/rescue/health`；静态入口：`GET /rescue/`。
- **独立静态站部署**：也可把 `app/dist-rescue/` 直接部署到 Cloudflare Pages、GitHub Pages 或任意 HTTPS 静态托管服务；访问者打开 `#code=XXXX-XXXX-XXXX` 后展开高级设置填写你的 `p2pcli-server` `https://` / `wss://` 地址即可建立端到端 WebCrypto 加密救援连接，服务器全程只看见密文。

---

## 手机推送转发（`POST /v1/push`）

电脑上的 AI 停下来等确认、干完了，电脑把消息发到牵线服务器的 `/v1/push`，服务器再转给苹果（APNs，含灵动岛实时活动）或华为（鸿蒙 Push Kit）。和 `--ws-port` 是同一个端口，不用另开。协议见 [push.md](push.md)。

密钥只放服务器上，用环境变量指到文件；哪家没配，发给它的请求回 503，启动日志会说开了哪几家。

| 环境变量 | 说明 |
| --- | --- |
| `P2PCLI_APNS_KEY_FILE` | 苹果推送密钥 `AuthKey_XXXXXXXXXX.p8` 的路径 |
| `P2PCLI_APNS_KEY_ID` | 这把密钥的编号（文件名里那 10 位） |
| `P2PCLI_APNS_TEAM_ID` | 开发者团队编号，默认 `M3JSCZ5X23` |
| `P2PCLI_APNS_TOPIC` | App 包名，默认 `io.github.ilovebinglu.p2pcli` |
| `P2PCLI_HMS_SERVICE_ACCOUNT_FILE` | 华为服务账号密钥 JSON（AppGallery Connect → 项目设置 → 服务账号）的路径 |
| `P2PCLI_HMS_PROJECT_ID` | 华为项目编号，不填用密钥文件里的 `project_id` |
| `P2PCLI_HMS_CATEGORY` | 鸿蒙通知分类，默认 `MARKETING`（静音、每天有条数上限）；申请到自分类权益后改成 `WORK` |
| `P2PCLI_HMS_TEST_MESSAGE` | 设成 `1` 发测试消息（调试用，每天 1000 条） |

密钥文件只给 root 读。一键安装的服务用的是 `DynamicUser=yes`（临时用户），用 systemd 的 `LoadCredential` 把文件交给服务：

```sh
sudo install -d -m 700 /etc/p2pcli/push
sudo install -m 600 AuthKey_ABC123DEFG.p8 agc-service-account.json /etc/p2pcli/push/
sudo systemctl edit p2pcli-server
```

```ini
[Service]
LoadCredential=apns.p8:/etc/p2pcli/push/AuthKey_ABC123DEFG.p8
LoadCredential=hms.json:/etc/p2pcli/push/agc-service-account.json
Environment=P2PCLI_APNS_KEY_FILE=/run/credentials/p2pcli-server.service/apns.p8
Environment=P2PCLI_APNS_KEY_ID=ABC123DEFG
Environment=P2PCLI_HMS_SERVICE_ACCOUNT_FILE=/run/credentials/p2pcli-server.service/hms.json
```

改完 `sudo systemctl restart p2pcli-server`，日志里有“推送入口 /v1/push 已开”就好了。

放在 nginx 后面时，在 `/v1/ws` 那个 `server` 里加一段。`Host` 要原样转过去（电脑签名里带主机名），请求体不超过 16 KB：

```nginx
location = /v1/push {
    proxy_pass http://127.0.0.1:7789;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    client_max_body_size 16k;
}
```

服务器要能连出到 `api.push.apple.com:443`、`api.sandbox.push.apple.com:443`（Xcode 直接装的调试包）和 `push-api.cloud.huawei.com:443`。电脑端默认发到 `https://p2pcli.aiqji.cn/v1/push`，自建时在电脑上设 `P2PCLI_PUSH_URL=https://你的域名/v1/push`。
