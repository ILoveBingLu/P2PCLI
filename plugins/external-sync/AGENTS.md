# 外置加密同步插件：给 AI Agent 的说明

改这个插件之前，先把仓库里的 [docs/plugins/AGENTS.md](../../docs/plugins/AGENTS.md) 从头读到尾（插件能做什么、必须怎么做，以它为准）。
这里只写这个插件自己的约定；功能和加密格式见 [README.md](README.md)。

## 结构

```
src/sync/          纯逻辑，不碰 React，都有单元测试（*.test.ts）
  crypto.ts          口令 → PBKDF2 → AES-GCM，meta.json 的校验块，令牌加密
  vault.ts           设备文件的加解密（附加认证数据绑定设备 id）
  layout.ts          远端文件名（GitHub 子目录、同步盘平铺）
  merge.ts           几份快照按 id 去重合并，新的为准
  github.ts          GitHub contents 接口
  store.ts           同步盘文件夹（对本机的 fs.*）
  service.ts         上传、同步、删除的流程
  snapshot.ts        快照的不透明类型
src/controller.ts  界面和 service 之间的状态
src/ui/            侧栏界面
src/devHost.ts     浏览器里开发用的模拟主程序（假同步盘、假导入导出）
```

## 红线

- 口令、密钥只在内存里；GitHub 令牌只能加密后存进 `storage`。
- 导入一律走一次 `backup.import`（主程序会弹确认），不要绕过或拆成多次。
- 只联网 `api.github.com`；加新的存储位置前先确认清单的 `network:` 能声明它。
- 改了加密格式要升 `layout.ts` 里的版本号，旧版本的文件要能认出来并提示。

## 命令

```sh
npx vite plugins/external-sync                     # 浏览器里开发（模拟同步盘里已有一份口令 12345678 的备份）
npx tsc -p plugins/external-sync/tsconfig.json     # 类型检查
npx vite build plugins/external-sync               # 构建到 dist/ui/
cd plugins/external-sync && node scripts/pack.mjs  # 打包
node --test plugins/external-sync/src/sync/*.test.ts   # 单元测试（项目规矩：只在另外两台电脑上跑）
```
