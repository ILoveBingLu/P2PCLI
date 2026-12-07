**简体中文** | [开发与原理](development.md) | [测试最佳实践](testing-best-practices.md)

# P2PCLI Canary 预览版发版与多人协作指南

> 本文档面向 **仓库维护者 / 开发者** 与 **你的 AI Agent**。  
> 在触发任何 Canary 发版前，请先花 1 分钟对照本手册核对分支、版本号归属与协作状态，避免踩到「选错分支」「连点重发」「旧分支降级」「互相顶掉测试包」等坑。

---

## 1. 一句话定位与 4 种构建/发版机制对照

`P2PCLI Canary` 是与正式版 `P2PCLI` **独立并存**的桌面预览应用（仅支持桌面端，不含手机端）：独立图标、独立数据目录、独立系统自启与 Windows 服务管道，只追踪 GitHub Pre-release 的 `canary` 更新通道，绝不污染普通用户的 `main` 与正式版 `latest`。

| 机制 / 场景 | 触发方式 | 目标分支 | 产出的版本与发布位置 | 是否影响正式版 `latest` | 是否影响共享 `canary` 在线更新通道 | 适用场景 |
| --- | --- | --- | --- | --- | --- | --- |
| **正式版发布** | 推 `vX.Y.Z` 附注标签 | `main` | `vX.Y.Z`（`Latest` Release，全平台桌面 + 手机） | **是** | 否 | 正式发版 |
| **正式版九平台试编** | 推 `ci/<slug>` 分支 | 任意分支 | 仅上传 Actions Artifacts | 否 | 否 | 改了打包脚本 / 跨平台验证正式构建 |
| **Canary 预览版发布（共享）** | `Actions → Canary 预览版发布`（`dry_run=false`） | **你想测的分支**（默认 `main`，需手动改） | `canary-v<base>-canary.<N>.<publisher>` + 刷新 `canary` 通道 | 否 | **是** | 开发者共同联调、发版前灰度预览 |
| **Canary 仅试编（不发版）** | `dry_run=true` 或推 `canary-ci/<slug>` 分支 | 任意分支 | 仅上传 Actions Artifacts（全桌面 7 平台，含 `latest.json` 校验） | 否 | **否** | **个人自测 / 验证打包 / 不影响队友通道** |

---

## 2. 版本号规范与发版人 / 贡献者归属

### 2.1 版本号格式

Canary 版本号在 CI 构建期动态注入，格式为：

```text
<主次修订>-canary.<run_number>.<发版人>
```

示例：
- `0.1.37-canary.12.ilovebinglu`（第 12 次 Canary 工作流运行，由 `ILoveBingLu` 发布）
- `0.1.37-canary.13.hanshou101`（第 13 次 Canary 工作流运行，由 `hanshou101` 发布）
- 历史兼容格式：`0.1.37-canary.11`（早期无发版人后缀的旧版依然被 `scripts/app-release.mjs` 与自动更新兼容）

### 2.2 为什么 `<run_number>` 必须在 `<发版人>` 前面？

Tauri 更新器（`tauri-plugin-updater`）严格按 **SemVer 2.0.0** 比较版本号，点号分隔的预发布段从左到右逐段比对：

1. **防止字母序倒挂**：若写成 `canary.hanshou101.13`，由于字母 `'i' > 'h'`，`"0.1.37-canary.ilovebinglu.12"` 会被 SemVer 判定为**大于** `"0.1.37-canary.hanshou101.13"`，导致后发的版本反而推不到客户端！把数值型的 `<run_number>` 放在前面，可以保证无论谁发版，只要基础版本号相同且运行编号更大，`13 > 12` 永远成立。
2. **数值递增 vs 字典序**：`100 > 99` 按数字比较，不会出现字符串 `'99' > '100'` 的问题。
3. **跨平台打包与官网全链路兼容**：
   - `tauri-bundler` Linux RPM（`to_rpm_version`）会自动把 `-canary.<N>.<publisher>` 转为 `~canary.<N>.<publisher>`；
   - Linux DEB、Windows NSIS、macOS `.app` / `.dmg`、`useAppVersion.ts`（判断 `version.includes("-canary")`）及官网下载解析正则（`/^P2PCLI(?:-Canary)?_[^_]+_(.+)$/`）均严格依赖版本号内**不含下划线 `_`、不含多余连字符 `-`、且纯数字段不含前导零**。

### 2.3 `publisher`（发版人标识）清洗规则

- **留空（推荐）**：自动读取本次触发 GitHub Actions 的账号登录名 `github.actor`。
- **手动填写**：适合代他人触发、或多人联调标记代号时填写，由 `scripts/app-release.mjs` 中的 `sanitizeCanaryPublisher()` 自动清洗：
  - 统一转为小写；
  - 仅保留英文和数字 `[a-z0-9]`（自动剥离 `_`、`-`、空格、中文等非 ASCII 字符），上限 **20 个字符**；
  - 若清洗后全是数字（如 `007`），自动加上前缀 `u`（变成 `u007`），避免违反 SemVer「纯数字段不能带前导零」规则；
  - 若手动填了纯中文导致清洗结果为空，CI 会输出 `::warning::` 并自动回退使用 `github.actor`。

### 2.4 如何一眼看清「是谁发的版」与「合了谁的东西」

1. **版本号本身**：看最后一小段（如 `.ilovebinglu` / `.hanshou101`）即可知道**发版人**。
2. **软件内查看**：
   - 鼠标悬停在主窗口左上角 **P2PCLI Canary** 标题上，可看到完整版本号 `P2PCLI v0.1.37-canary.12.ilovebinglu`；
   - 打开 **设置 → 关于**，可看到带 `Canary` 与版本号徽标的完整信息；有新版本可更新时，更新卡片下方还会展示该版的发版人、源分支、提交作者列表与变更记录。
3. **GitHub Releases 查看**：
   - 固定通道页面 [`releases/tag/canary`](https://github.com/ILoveBingLu/P2PCLI/releases/tag/canary) 会明确列出：当前最新 Canary 版本号、**发版人 `@xxx`**、**源分支**、**构建矩阵** 与 **包含提交作者**；
   - 每次发布对应的历史 Pre-release（如 `canary-v0.1.37-canary.12.ilovebinglu`）正文与更新清单 `latest.json` 的 `notes` 字段均会自动汇总 `包含提交作者` 与相对 `main`（或最近正式版标签）的近 20 条带作者提交记录（格式：`<sha> (<Author>) <message>`）。

---

## 3. 人类操作指南（GitHub 网页端手把手）

### 3.1 发版前必查 3 件事（30 秒检查）

1. **看有没有正在跑的 Canary 构建**：进入仓库 **Actions → Canary 预览版发布**，确认没有别人刚点的 `in_progress` / `queued` 任务正在发版。
2. **看当前 `canary` 通道是谁的版本**：打开仓库右侧 **Releases → `P2PCLI Canary (在线更新通道)`**（标签 `canary`），看当前指向哪个版本、谁发的、包含哪条分支的测试代码；若同事正在该线上验包，先沟通好再发。
3. **确认分支代码已合入最新 `origin/main`**：如果你的功能分支很旧、`app/src-tauri/tauri.conf.json` 里的版本号低于 `main`（例如你的分支还是 `0.1.36`，而 `main` 已经发了 `0.1.37`），请先 `git merge origin/main`！否则即使构建成功，CI 的防降级保护也会阻止它覆盖线上更高的 `0.1.37-canary.*`。

### 3.2 GitHub 网页端精确操作步骤

1. 打开仓库首页 → 点击顶部 **`Actions`**。
2. 在左侧工作流列表点击 **`Canary 预览版发布`**。
3. 点击右侧 **`Run workflow`** 下拉按钮，按下面核对每一项：

> **⚠️ 最容易点错的地方：`Use workflow from`（第一栏下拉框）**  
> GitHub 默认永远选中 **`Branch: main`**！  
> - 如果你要发的是 **还没合并到 `main` 的功能分支 / 联调分支**，**必须把第一栏改成那个分支**；  
> - 只有当你刚把 PR 合并进 `main`、就是要给 `main` 最新代码打 Canary 时，才保持 `main`。

| 参数名 | 可选值 / 默认值 | 含义与填写建议 |
| --- | --- | --- |
| **`Use workflow from`** | 默认 `main` | **选代码来源分支**。想测哪条分支就切到哪条分支。 |
| **`matrix`**（构建矩阵） | `fast`（默认）/ `desktop` | `fast` = **Mac Apple 芯片 + Windows x64**（约 15～25 分钟，日常自测首选）；<br>`desktop` = **全桌面 7 平台**（Mac Apple/Intel + Win x64/ARM64/32位 + Linux x64/ARM64，约 30～45 分钟，发给全端测试者或大改动回归用）。 |
| **`publisher`**（发版人名称） | 留空（默认） | 留空自动取当前操作人的 GitHub 用户名写入版本号。仅支持英文/数字；若需代发或区分团队代号可手填（如 `senlao`）。 |
| **`notes`**（可选更新说明） | 留空（默认） | 留空时 CI 会自动附加当前分支相对 `main`（若就在 `main` 上则相对最近正式版 `v*` 标签）的提交作者清单与最近 20 条提交；建议只在需要重点提醒测试人员测什么时手写一段话，CI 仍会自动保留提交作者与变更列表。 |
| **`dry_run`**（仅试编） | `false`（默认） | 勾选 `true` 时**只编译并校验打包清单（上传到本次 Run 的 Artifacts），绝不创建 Pre-release，也不动线上 `canary` 更新通道**。个人想验证自己分支能不能编过 / 想拿包自己先试，勾选它最安全！ |
| **`keep_releases`** | `5`（默认） | 保留最近几个 `canary-v*` 历史 Pre-release。填 `0` 则不自动清理旧版。 |

4. 点绿色 **`Run workflow`** 按钮。

> **⚠️ 严禁连点两次！**  
> 点击 `Run workflow` 后 GitHub 页面通常需要 **5～10 秒**才刷新出新任务；**点一次后请等待并刷新页面（F5 / Cmd+R），绝对不要因为没立刻看到任务而连点第二次**。连点会在同一提交上同时跑出两套完全相同的构建（例如历史上的 `canary.10` 和 `canary.11` 就是在同一提交上间隔 3 秒连触发产生的重复包），既浪费翻倍 runner 资源，又污染版本历史。

### 3.3 发布后核验 3 步

1. **看 Actions**：等 **`Canary 预览版发布`** 本次 Run 全部变绿（含 `解析 Canary 版本与构建矩阵`、`Canary · ...`、`生成 Canary 更新清单并发布`）。
2. **看 Releases**：
   - 若 `dry_run=false`：去 **Releases** 确认出现了新的 **`P2PCLI Canary <version>`**（`Pre-release`），且 **`canary`** 滚动指针已指向该新版本；同时确认正式版 **`vX.Y.Z`** 依然稳稳戴着绿色 **`Latest`** 标，没有被顶掉。
   - 若 `dry_run=true`：去本次 Run 页面最底部的 **`Artifacts`** 下载试编安装包。
3. **看客户端更新**：打开本机已安装的 `P2PCLI Canary` → **设置 → 关于 → 检查更新**，确认能检测到新版本号并显示正确发版人与变更说明。

---

## 4. 给 AI Agent 的标准执行协议（Agent SOP）

如果你让你的 AI Agent 帮你发 Canary，请让它严格按以下 4 步执行，并遵守 7 条硬红线。

### 4.1 发版前 Pre-flight 检查（必须先跑）

```sh
# 1. 拉取远端最新状态，核实分支与 origin/main 差距
git fetch origin --prune
git status -sb
git log --oneline -n 5 HEAD
git rev-list --left-right --count origin/main...HEAD

# 2. 比对当前分支与 origin/main 的基础版本号（严禁低于 main）
node -e '
  const { execSync } = require("child_process");
  const cur = JSON.parse(require("fs").readFileSync("app/src-tauri/tauri.conf.json", "utf8")).version;
  const main = JSON.parse(execSync("git show origin/main:app/src-tauri/tauri.conf.json", { encoding: "utf8" })).version;
  console.log({ branch_base: cur, main_base: main });
'

# 3. 检查是否已有在跑的 Canary 构建，避免撞车或重复触发
gh run list -R ILoveBingLu/P2PCLI --workflow=canary-release.yml -L 5

# 4. 查看当前线上共享 canary 通道正在跑谁的版本（避免不知情顶掉队友包）
gh release view canary -R ILoveBingLu/P2PCLI --json name,body,publishedAt
```

**判定准则**：
- 若 `origin/main...HEAD` 左边数字 `> 0`（落后于 `origin/main`），先 `git merge origin/main` 并解决冲突、重跑测试，再发 Canary。
- 若已有同分支同 SHA 的 `in_progress` / `queued` Run，**直接等待或汇报该 Run 链接，严禁再次触发**。
- 若线上 `canary` 通道刚被其他开发者用于正在进行的联调，先向用户/协作者确认是否可覆盖，或改用 `dry_run=true` 私有试编。

### 4.2 发版前本地门禁（必跑）

每次改完代码准备发 Canary 前，至少在本机通过：

```sh
git diff --check
pnpm run check
pnpm run check:i18n
pnpm run check:session-tools
node --test scripts/check-app-release.test.mjs scripts/check-compat-contracts.test.mjs scripts/check-session-tools.test.mjs
```

> 若本次改动了 Rust 代码（`crates/` 或 `app/src-tauri/`），务必按 `docs/testing-best-practices.md` 跑双配置检查：
> `RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-core --all-targets` 与 `--no-default-features`。

### 4.3 精准触发命令模板（禁止漏 `--ref`）

触发前确保工作分支已经 `git push` 到远端，然后**显式指定 `--ref <你的分支>`**：

- **场景 A：发起共享 Canary 预览版（`fast` 矩阵，更新线上 `canary` 自动更新通道）**

```sh
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref <你的远端分支名> \
  -f matrix=fast \
  -f dry_run=false
```

- **场景 B：以指定发版人标识 + 手写测试说明发起全平台 7 端 Canary**

```sh
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref <你的远端分支名> \
  -f matrix=desktop \
  -f publisher=<英文数字标识> \
  -f notes="<本次重点验证点>" \
  -f dry_run=false
```

- **场景 C：仅个人自测 / 不污染共享 `canary` 通道（推荐多人并行开发时使用）**

```sh
# 方式 1：workflow_dispatch + dry_run=true（可选 fast 或 desktop）
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref <你的远端分支名> \
  -f matrix=fast \
  -f dry_run=true

# 方式 2：推送 canary-ci/* 临时分支（自动触发全桌面 7 平台 dry-run，测完记得删远端分支）
git push origin HEAD:refs/heads/canary-ci/<slug>
```

触发后**只执行一次**查询拿回 Run 链接，不连环重发：

```sh
sleep 5 && gh run list -R ILoveBingLu/P2PCLI --workflow=canary-release.yml -L 3 --json databaseId,headBranch,headSha,status,url
```

### 4.4 给 AI Agent 的 7 条硬红线

1. **严禁**把 `-canary.*` 写进仓库 `app/src-tauri/tauri.conf.json` 或 `package.json`——分支文件必须始终保持干净的正式版基线版本号，Canary 身份只在 CI 构建期通过 `P2PCLI_CHANNEL=canary` 与 `version-override` 注入。
2. **严禁**手动执行 `git tag canary-v...` 或 `git tag v...` 来发 Canary——`canary-v*` 标签由 `canary-release.yml` 自动创建，而 `v*` 标签会直接触发**正式版**全平台发布！
3. **严禁**在未经过 `canary-release.yml` 的情况下手动 `gh release edit canary` 或把任何 Canary Release 标为 `--latest`（只能使用 `--prerelease --latest=false`）。
4. **严禁**在运行 `gh workflow run canary-release.yml` 时漏写 `--ref <分支>`（否则默认跑 `main` 分支代码）。
5. **严禁**在当前分支落后于 `origin/main`（尤其是 `tauri.conf.json` 版本号更低）时强行发布共享 Canary。
6. **严禁**未经协调直接用自己的独立特性分支覆盖队友正在验证中的共享 `canary` 通道。
7. **严禁**连点或短时间重复触发同一提交的 `canary-release.yml`。

---

## 5. 多人合作 Canary 协作模型与防互相覆盖指南

### 5.1 为什么多人同时发独立分支会「互相顶掉功能」？

全仓库目前只有一条共享的 Canary 在线更新通道指针：

```text
https://github.com/ILoveBingLu/P2PCLI/releases/download/canary/latest.json
```

假设开发者 A 在分支 `feat/a` 发了 `0.1.37-canary.12.alice`（含功能 A，不含功能 B），10 分钟后开发者 B 在自己独立的 `feat/b` 发了 `0.1.37-canary.13.bob`（含功能 B，不含功能 A）：
- 由于 `13 > 12`，共享 `canary/latest.json` 会被更新成 `canary.13.bob`；
- 正在测试功能 A 的同学如果此时点「检查更新」，客户端会升级到 `canary.13.bob`——**功能 A 凭空消失了**！

### 5.2 多人协作的三条黄金法则

1. **发前必看通道归属**：看一眼 `releases/tag/canary` 的「发版人 / 源分支 / 包含提交作者」，确认不会把队友正在验的功能顶掉。
2. **先合 `origin/main` 再发版**：所有人以 `main` 为共同基线，发 Canary 前先把 `origin/main` 合进自己的分支。
3. **「共享通道」vs「私有试编」严格分流**：
   - 想让其他人点一下软件内「更新并重启」就能拿到、或已并入集成线的功能 → 跑 `dry_run=false` 更新共享 `canary` 通道；
   - 自己写到一半想在另一台电脑验证、不想打扰别人的个人分支 → 跑 `dry_run=true` 或推 `canary-ci/<slug>`，从 Actions Artifacts 直接下载安装测试！

### 5.3 四种典型多人协作场景做法

| 场景 | 推荐做法 | 说明 |
| --- | --- | --- |
| **1. 两人/多人需要同时在线联调各自功能** | 建一条共享集成分支（如 `canary/integration`）或先把各 PR 合并后统一发一次 | 只对这条集成超集分支触发 `dry_run=false`，`notes` 与 `包含提交作者` 会自动列出全部参与者的提交，所有人都能在客户端自动更新拿到完整超集。 |
| **2. 你只想测自己的独立 PR 分支，不想顶掉别人线上 Canary** | 触发时选 `dry_run=true`（或推 `canary-ci/<slug>`） | 构建完从 Run 的 **Artifacts** 下载对应平台安装包（含 Windows 便携版 zip）手工安装验证；若不方便，也可等线上空窗期协商后发一次，测完通知下一位。 |
| **3. 仓库 owner（如森佬）合并若干 PR 到 `main`，准备发正式版前先做 Canary 灰度** | 在 `main` 上先合入最新 PR，再以 `--ref main` 触发一次 `desktop` 矩阵的 Canary | 因为基于最新 `main`（包含了此前所有已合并改动），既不会回退他人已合并代码，又能提前覆盖 7 大桌面平台做 Canary 验包。 |
| **4. 两个人不小心几乎同时触发了 Canary** | 工作流内置了两重保护（但仍应尽量错峰） | **① `publish` 阶段串行锁**（`concurrency: group: canary-publish-rolling, cancel-in-progress: false`）：并行编译互不取消，最终发布滚动指针时严格排队，避免文件互相写乱；<br>**② SemVer 防降级保护**：若后完成的分支基础版本低于当前线上 `canary/latest.json`（例如旧分支 `0.1.36-canary.X` 后完成，而线上已是 `0.1.37-canary.Y`），CI 只保留历史 `canary-v*` Pre-release 供手动下载，**绝不把在线更新通道回退到低版本**。 |

---

## 6. 安装、同机并存与自动更新须知

### 6.1 首次安装入口

- **GitHub Releases**：去 `canary-v*` 历史 Pre-release 下载对应系统安装包（不要去 `canary` 这个只有 `latest.json` 的标签里找安装包）。
- **官网 Canary 标签页**：在下载区切换到「测试版 / Canary」，自动读取最新 `canary-v*` Pre-release。

### 6.2 与正式版 `P2PCLI` 的隔离与互通边界

| 项目 | 正式版 `P2PCLI` | `P2PCLI Canary` | 是否相互影响 |
| --- | --- | --- | --- |
| 应用名称与图标 | `P2PCLI`（标准图标） | `P2PCLI Canary`（Canary 专属图标） | 互不覆盖，可同机双开 |
| 应用标识符 | `io.github.ilovebinglu.p2pcli` | `io.github.ilovebinglu.p2pcli.canary` | 独立数据目录、设备码与信任列表 |
| 在线更新源 | `releases/latest/download/latest.json` | `releases/download/canary/latest.json` | 双线彻底隔离 |
| 全局入口（PATH `p2pcli` / `~/.ssh/p2pcli_hosts` / AI `SKILL.md`） | 启动时自动维护 | **默认不自动覆写**（可在设置页手动开启） | 不抢占正式版 CLI |
| 系统自启与 Windows 服务 / 命名管道 | `P2PCLIService` / `\\.\pipe\p2pcli-service-ctl` | `P2PCLICanaryService` / `\\.\pipe\p2pcli-canary-service-ctl` | 互不冲突 |
| 局域网发现（mDNS） | `p2pcli` 服务 | `p2pcli` 服务 | **故意保持互通**，方便测 Canary ↔ 正式版互连 |

### 6.3 关于 `fast` 矩阵与 Windows 便携版

- **`fast` 矩阵的影响**：选 `fast` 时只构建 `darwin-aarch64`（Mac Apple 芯片）与 `windows-x86_64`（Windows x64），`latest.json` 的 `platforms` 字段也只包含这两个平台。此时 Mac Intel、Windows ARM64/32位、Linux x64/ARM64 上的旧版 `P2PCLI Canary` 检查更新时会安全提示「已是最新版本」（**不会**误下载错误架构的安装包），等下次用 `desktop` 全量矩阵发版时会自动补齐追上。
- **Windows 便携版（`*-portable.zip`）**：便携版同目录带有 `portable` 标记文件，数据存放在旁边的 `data` 目录中，**不走应用内一键覆盖安装**（避免把绿色版装成系统安装版）。软件检测到新 Canary 版本时会提示前往发布页手动下载新版 `portable.zip` 解压覆盖（**保留 `data` 目录和 `portable` 文件不动**）。

---

## 7. Canary 晋级正式版（合入 `main` 发 `vX.Y.Z`）

当 Canary 版本经过充分测试、准备合并回 `main` 发布正式版 `vX.Y.Z` 时：

1. 将经过验证的代码合并至 `main`；
2. 提升 `app/src-tauri/tauri.conf.json` 与 `package.json` 的正式版本号（如 `0.1.37` → `0.1.38`，确保两处严格一致且**不带 `-canary`**）；
3. **必须**通过 [兼容性、跨版本与分支合并测试最佳实践](testing-best-practices.md) 中规定的**强制跨版本兼容性矩阵门禁**：
   - 清理正式版 UI/i18n 文案中意外残留的 `"Canary"` 提示；
   - 跑通 L1 静态契约（`node --test scripts/check-compat-contracts.test.mjs scripts/check-app-release.test.mjs scripts/check-session-tools.test.mjs`）；
   - 跑通 L2 双配置 `protocol_compat` 与双配置编译检查；
   - 跑通 L4 实机跨版本 2×2 互通与 `P2PCLI_DATA_DIR` 原位升级验证；
4. 验证全绿后，再在 `main` 上推送带更新说明的附注标签 `git tag -a vX.Y.Z` 并 `git push origin vX.Y.Z`，由 `.github/workflows/app-release.yml` 发布正式版（`Latest`）。

---

## 8. 常见误操作与急救手册（FAQ）

1. **手滑在 3 秒内连点了两次 `Run workflow` 怎么办？**  
   去 **Actions → Canary 预览版发布**，立即点开多出来的那条运行中任务右上角 **`Cancel workflow`** 取消掉；如果两条都跑完了也没关系，两个版本号都会递增保留，删掉多余的那个历史 Pre-release（例如 `gh release delete canary-v... --yes --cleanup-tag`）即可，**切勿删掉固定 `canary` 标签**。
2. **忘了把 `Use workflow from` 切到特性分支，直接在 `main` 上发出了 Canary 怎么办？**  
   因为版本号 `<run_number>` 已经分配，重新选对你的特性分支再触发一次 `Canary 预览版发布` 即可，新的更大 `<run_number>` 会自然覆盖滚动 `canary` 通道并生效；可顺手删掉刚才多发的无改动 `canary-v...` Pre-release。
3. **我的分支落后于 `main`（例如 `0.1.36` vs `main` 的 `0.1.37`），发 Canary 后为什么软件里刷不到更新？**  
   CI 的 SemVer 防降级保护检测到 `0.1.36-canary.X < 线上 0.1.37-canary.Y`，为保护其他 Canary 用户不被降级，自动跳过了刷新滚动 `canary/latest.json`（只创建了历史 `canary-v*` Release，并在 Actions 日志里打出 `::warning::`）。解决办法：在本地 `git merge origin/main` 同步 `0.1.37` 基线后重发一次 Canary。
4. **不小心发了自己的独立特性分支，把同事正在验的共享 `canary` 通道顶掉了怎么办？**  
   立刻在群里/单里知会对方！若需要把 `canary` 通道回滚给对方版本：最干净的做法是让对方在他的分支重新点一次 `Run workflow`（拿一个更高的 `<run_number>` 推上去），或由团队把双方改动合并到同一条集成/主分支后再重发。
5. **用 `fast` 矩阵发版后，Linux 或 Mac Intel 同学说「检查更新提示已是最新」？**  
   正常现象。`fast` 仅构建了 `darwin-aarch64` 与 `windows-x86_64`，`latest.json` 里没有其它平台条目。若需要让非 `fast` 平台升级，请以 `matrix=desktop` 触发一次全桌面 7 平台 Canary 发布。
6. **某次 Canary 构建中途某一个平台失败了，线上原来的 Canary 会坏掉吗？**  
   不会。`publish` 任务严格依赖 `needs.build.result == 'success'`；只要任意构建矩阵任务失败或被取消，就不会更新 `canary/latest.json`，线上已有的 Canary 用户完全不受影响。
7. **我在 `publisher` 里填了中文（如 `森佬`）或带横杠/下划线（如 `sen_lao-01`），会发生什么？**  
   `sanitizeCanaryPublisher()` 会自动清洗：`sen_lao-01` 会变成 `senlao01`；如果输入全是中文（清洗后为空），CI 会发警告并回退使用你的 GitHub 用户名（如 `ilovebinglu`），保证不会因为非法版本号字符导致安装包打包失败。
8. **历史 `canary-v*` Release 会越积越多吗？**  
   不会。每次 `dry_run=false` 发布完成后，工作流默认按发布时间保留最近 **5** 个 `canary-v*` 历史 Pre-release（可通过 `keep_releases` 调整，`0` 表示不清理），其余更早的历史 Canary 会自动删除对应 Release 与 tag；固定滚动通道标签 `canary` 与所有正式版 `v*` 绝不会被清理。
