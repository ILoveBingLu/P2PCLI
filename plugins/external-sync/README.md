# 外置加密同步

P2PCLI 官方插件，标识 `io.p2pcli.external-sync`。把本机的设备列表（连接历史）、备注、受信和配对名单、中继设置加密后放进**你自己的存储**，在你的几台电脑之间同步。
从 canary 分支内置的“外置加密同步”模块改成插件，只用公开的插件接口；新设备入网的二次验证不在插件里，留在主程序。

挂在**侧栏**。流程：选存储位置 → 输同步口令解锁 → “一键同步” / “上传本机” / “从其他设备同步”。

- **上传本机**：`backup.export` 导出本机快照 → 本机加密 → 写成远端自己的那份文件。每台设备只写自己的文件，互相不会写冲突。
- **从其他设备同步**：读远端其他设备的文件、解密、合并成一份，先给你看每台设备带来多少本机没有的东西，再调用**一次** `backup.import`（P2PCLI 弹一次确认）。导入只加不改。
- **一键同步**：先上传，再导入（有新内容才导入）。
- **删除本机在远端的备份**：GitHub 上直接删文件；同步盘文件夹里插件删不了文件，改写成不含数据的占位，并告诉你文件位置。

## 存储位置

| 位置 | 怎么访问 | 远端文件 |
| --- | --- | --- |
| 同步盘文件夹（iCloud 云盘、Dropbox、OneDrive、Syncthing……） | 对本机用 `fs.list` / `fs.read` / `fs.write` | `<文件夹>/p2pcli-sync-v1.meta.json`、`<文件夹>/p2pcli-sync-v1.<设备 id>.json.enc` |
| GitHub 私有仓库 | 界面里直接调 `api.github.com` 的 contents 接口 | `p2pcli-sync/v1/meta.json`、`p2pcli-sync/v1/<设备 id>.json.enc` |

同步盘里是平铺的，因为 `fs.write` 不会建子文件夹。S3、R2、WebDAV 暂不支持：插件的联网权限是清单里写死的域名，用户自己的服务地址没法提前声明。

## 加密

- 口令 → PBKDF2-SHA256（60 万次，16 字节随机盐）→ AES-256-GCM 密钥。全用 WebCrypto；canary 原来用 Argon2id + XChaCha20-Poly1305，WebCrypto 没有，换了。
- `meta.json`：`{ format: "p2pcli-sync", version: 1, kdf: { alg, iterations, salt }, check, created_at }`。没有机密；`check` 是用密钥加密的固定文字，口令输错马上就能发现。迭代次数低于 60 万的一律拒绝（防止被人改低）。
- 设备文件：`{ v: 1, iv, ct }`（base64），每次加密 12 字节随机 iv；附加认证数据是 `p2pcli-sync/v1/device/<设备 id>`，文件被改名换到别的设备名下就解不开；解出来的快照来源还要和文件名对上。
- 口令只在内存里（解锁后只留不可导出的密钥），点“锁定”或插件界面被关掉就没了。
- GitHub 令牌用同一口令、本机自己的盐另外衍生的密钥加密后才存进插件 `storage`；设置、文件夹路径、仓库名明文存。

## 权限

| 权限 | 用来做什么 |
| --- | --- |
| `devices.read` | 找出本机的 id |
| `fs.read`、`fs.write` | 读写你选的同步盘文件夹（只对本机） |
| `storage` | 存位置设置、加密过的 GitHub 令牌、上次同步时间 |
| `backup.export` | 导出本机的设备列表、备注、中继设置 |
| `backup.import` | 把其他设备的数据合并进本机（每次都问你） |
| `network:api.github.com` | 读写 GitHub 私有仓库 |

## 开发

```sh
npx vite plugins/external-sync                     # 浏览器里开发：同步盘文件夹填 “~/Dropbox/P2PCLI 同步”，口令 12345678
npx tsc -p plugins/external-sync/tsconfig.json     # 类型检查
cd plugins/external-sync && node --test src/sync/*.test.ts   # 单元测试（加密、合并、布局、GitHub 请求）
npx vite build plugins/external-sync && cd plugins/external-sync && node scripts/pack.mjs
```

`src/sync/` 是不依赖 React 和开发包的纯逻辑（加密、布局、合并、两种后端、流程）；`src/controller.ts` 接开发包；`src/ui/` 是界面。写插件的规则见 [AGENTS.md](AGENTS.md)。
