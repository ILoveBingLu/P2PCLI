# 手机推送和实时活动（设计说明）

手机切到后台以后连接会断（iPhone 大约 30 秒），电脑上的 AI 停下来等确认、干完了，手机就不知道了。
这里说清楚三段怎么配合：手机 ↔ 电脑（P2P 协议）、电脑 → 推送服务（阿里云牵线服务器）、推送服务 → 苹果 / 华为。

安卓不走这套：国内没有谷歌推送，安卓 App 用前台服务常驻连接，自己轮询会话、自己发通知（见最后一节）。

## 一、手机 → 电脑：订阅

能力名 `push_v1`（在 `HOST_CAPABILITIES` 里，电脑支持才发）。手机连上电脑后发：

```json
{"t":"push_subscribe","sub":{"service":"apns","token":"<设备推送标识>","live":{"<会话编号>":"<这个实时活动的推送标识>"},"lang":"zh"}}
```

- `service`：`apns`（正式环境）、`apns_sandbox`（Xcode 直接装的调试包）、`hms`（鸿蒙华为推送）
- `token`：设备的推送标识（APNs device token 的十六进制 / 华为 Push Token）
- `live`：正在显示的实时活动（iOS 灵动岛）或实况窗（鸿蒙）：会话编号 → 这个活动自己的推送标识。没有就是空的。
  鸿蒙的实况窗没有单独的推送标识，写成 `<实况窗 id>:<华为 Push Token>`（华为更新实况窗要这两样）；
  AI 进度这类实况窗只能手机自己创建，服务器只能更新和结束
- `lang`：`zh` 或 `en`，通知文字用哪种语言
- `sub` 为 `null` 是退订

电脑回 `{"t":"push_subscribed"}`。同一台手机再订阅就整个替换。电脑把订阅按手机公钥存在数据目录的 `push.json`，手机断开以后照样推。

手机什么时候订阅：每次连上电脑；开始、结束实时活动以后；系统换了推送标识以后。

## 二、电脑：盯着手机开的会话

电脑（有 host 功能的桌面版）每 3 秒看一次每个订阅者自己开的、以及别的设备分享给它的会话（`Host::sessions_for`，分享来的编号写成“开会话的设备公钥-编号”），比较每个会话里 AI 的状态：

| 变化 | 普通通知 | 实时活动 |
| --- | --- | --- |
| 干活 → 等确认 | “{AI} 在等你确认”，正文是确认框的问题 | 更新成“等你确认” |
| 干活 → 空闲 | “{AI} 干完了” | 更新成“干完了”，并结束（锁屏上留 15 分钟） |
| 空闲 / 等确认 → 干活 | 不发 | 更新成“干活中” |
| AI 退出了 | 不发 | 结束 |

第一次看到一个会话只记下来，不发。推送服务回 410（标识失效）就删掉这个订阅（或这个实时活动）。

## 三、电脑 → 推送服务

`POST https://p2pcli.aiqji.cn/v1/push`（环境变量 `P2PCLI_PUSH_URL` 可以换），请求头：

```
content-type: application/json
x-p2pcli-auth: <设备公钥>.<时间戳>.<签名十六进制>
```

签名用设备私钥（ed25519，和牵线一样）签 `p2pcli-push-v1|<主机名小写>|<设备公钥>|<时间戳>|<请求体的 sha256 十六进制>`，时间戳偏差不超过 300 秒。

请求体：

```json
{
  "service": "apns",
  "token": "<设备或实时活动的推送标识>",
  "kind": "alert",
  "alert": {"title": "Claude Code 在等你确认", "body": "要改 src/main.rs 吗？", "thread": "<会话编号>"}
}
```

```json
{
  "service": "apns",
  "token": "<实时活动的推送标识>",
  "kind": "live",
  "live": {
    "event": "update",
    "state": {"agent": "Claude Code", "kind": "claude", "status": "waiting", "title": "在等你确认", "detail": "要改 src/main.rs 吗？", "device": "我的 MacBook", "since": 1765880000},
    "alert": {"title": "Claude Code 在等你确认", "body": "要改 src/main.rs 吗？"}
  }
}
```

- `kind`：`alert` 普通通知；`live` 实时活动 / 实况窗更新
- `live.event`：`update` 或 `end`；`end` 时锁屏留到 `dismiss_at`（秒，可选）
- `live.state.status`：`working`、`waiting`、`done`
- `live.alert` 可选：要不要同时亮屏提醒

回复：`200` 发出去了；`400` 请求不对；`401` 鉴权不过；`410` 标识失效（电脑删掉订阅）；`429` 太频繁；`502` 苹果 / 华为出错。
每台电脑每分钟最多 60 条，每个标识每分钟最多 20 条。

## 四、推送服务 → 苹果 / 华为

- APNs：HTTP/2，token 认证（ES256 JWT，团队 M3JSCZ5X23，App `io.github.ilovebinglu.p2pcli`）。
  - `alert`：`apns-push-type: alert`，topic 是 App 包名，`{"aps":{"alert":{"title","body"},"sound":"default","thread-id"}}`
  - `live`：`apns-push-type: liveactivity`，topic 是 `<包名>.push-type.liveactivity`，
    `{"aps":{"timestamp","event","content-state":<state>,"dismissal-date"?,"alert"?}}`
  - `apns_sandbox` 发到 `api.sandbox.push.apple.com`，`apns` 发到 `api.push.apple.com`
- 华为 Push Kit（鸿蒙）：`POST https://push-api.cloud.huawei.com/v3/{projectId}/messages:send`，服务账号 PS256 JWT 直接当 Bearer。
  `alert` 发通知消息（`push-type: 0`）；`live` 发实况窗更新（`push-type: 7`，`activityId`、`operation` 1 更新 2 结束、递增的 `version`）。
  通知分类默认 MARKETING（不用审批，但静默、每台设备每天只有几条）；要正常响铃得向华为申请 WORK 等分类。
  实况窗权限按事件类型申请，只在中国大陆，每个窗口 5 分钟最多更新 10 次。

密钥放在服务器上（环境变量指到文件），不进仓库、不给电脑端。

## 五、安卓

安卓 App 在有连接时开一个前台服务（常驻通知“P2PCLI 保持连接中”），App 到后台也不断开。
App 自己每几秒读一次连着的电脑上自己开的会话，按第二节的表发本地通知；有 AI 在干活时，常驻通知显示进度（安卓 16 起用实时进度通知）。
