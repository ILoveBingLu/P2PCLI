**简体中文** | [开发与原理](development.md) | [测试最佳实践](testing-best-practices.md)

# P2PCLI Canary 预览版发版与协作规范指南

> 本文档面向 **仓库维护者 / 开发者** 与 **你的 AI Agent**。  
> 在开发测试功能或触发任何 Canary 发版前，请先核对分支归属、版本号基线与发布红线，严防「把未定稿测试功能合进 `main`」「只试编不发包导致无法实测」「旧分支降级」「漏填 `--ref` 跑偏到 `main`」等问题。

---

## 1. 核心分支边界与 4 种构建/发版机制对照

`P2PCLI Canary` 是与正式版 `P2PCLI` **独立并存**的桌面预览应用（含桌面 7 平台安装包与独立 `p2pcli-cli` 命令行压缩包，不含手机端）：独立图标、独立数据目录、独立系统自启与 Windows 服务管道，只追踪 GitHub Pre-release 的 `canary` 更新通道，绝不污染普通用户的 `main` 与正式版 `latest`。

> **🔴 核心分支边界（总原则）**
> 1. **`main` 分支与正式版 `vX.Y.Z` 永远只按明确命令操作**：未经仓库 owner / 用户**明令**合入 `main` 或发布正式版，任何测试功能、开发改动都**严禁**合入 `main` 或向 `main` 发起默认合入 PR。
> 2. **推荐 Canary 分支命名：`canary/<username>`**：个人开发与测试改动统一留在带自己 GitHub 用户名的 Canary 分支（如 `canary/hanshou101`、`canary/ilovebinglu`），始终同步最新 `origin/main` 基线。
> 3. **开发型修改默认实发 Canary Release（`dry_run=false`）**：只要完成了可供测试的开发/修复改动，就需要从 `canary/<username>` 发布真实的 Canary Pre-release，确保测试者能直接下载安装包、独立 CLI 包或通过应用内更新实测。

| 机制 / 场景 | 触发方式 | 目标分支 | 产出的版本与发布位置 | 是否影响正式版 `latest` | 是否刷新 `canary` 通道并产生 Pre-release | 适用场景 |
| --- | --- | --- | --- | --- | --- | --- |
| **正式版发布** | 推 `vX.Y.Z` 附注标签 | `main`（**须明令**） | `vX.Y.Z`（`Latest` Release，全平台桌面 + CLI + 手机） | **是** | 否 | 已通过验证并**明令**正式发版 |
| **正式版九平台试编** | 推 `ci/<slug>` 分支 | 临时 `ci/*` | 仅上传 Actions Artifacts | 否 | 否 | 改了打包脚本 / 跨平台验证正式构建（不发版） |
| **Canary 预览版实发（默认）** | `Actions → Canary 预览版发布`（`dry_run=false`） | **`canary/<username>`**（推荐，如 `canary/hanshou101`） | `canary-v<base>-canary.<N>.<publisher>` Pre-release + 刷新 `canary` 通道 | 否 | **是** | **开发型/测试型改动的默认交付**：供实机下载、CLI 安装与在线更新实测 |
| **Canary 仅试编（可选）** | `dry_run=true` 或推 `canary-ci/<slug>` 分支 | 任意非 `main` 分支 | 仅上传 Actions Artifacts（含 `latest.json` 校验） | 否 | **否** | 仅校验能否编过/生成清单、不需要发测试包供实测时 |

---

## 2. 版本号规范与发版人 / 贡献者归属

### 2.1 版本号格式

Canary 版本号在 CI 构建期动态注入，格式为：

```text
<主次修订>-canary.<run_number>.<发版人>
```

示例：
- `0.1.38-canary.12.ilovebinglu`（第 12 次 Canary 工作流运行，由 `ILoveBingLu` 发布）
- `0.1.38-canary.13.hanshou101`（第 13 次 Canary 工作流运行，由 `hanshou101` 发布）
- 历史兼容格式：`0.1.37-canary.11`（早期无发版人后缀的旧版依然被 `scripts/app-release.mjs` 与自动更新兼容）

### 2.2 为什么 `<run_number>` 必须在 `<发版人>` 前面？

Tauri 更新器（`tauri-plugin-updater`）严格按 **SemVer 2.0.0** 比较版本号，点号分隔的预发布段从左到右逐段比对：

1. **防止字母序倒挂**：若写成 `canary.hanshou101.13`，由于字母 `'i' > 'h'`，`"0.1.38-canary.ilovebinglu.12"` 会被 SemVer 判定为**大于** `"0.1.38-canary.hanshou101.13"`，导致后发的版本反而推不到客户端！把数值型的 `<run_number>` 放在前面，可以保证无论谁发版，只要基础版本号相同且运行编号更大，`13 > 12` 永远成立。
2. **数值递增 vs 字典序**：`100 > 99` 按数字比较，不会出现字符串 `'99' > '100'` 的问题。
3. **跨平台打包与官网全链路兼容**：
   - `tauri-bundler` Linux RPM（`to_rpm_version`）会自动把 `-canary.<N>.<publisher>` 转为 `~canary.<N>.<publisher>`；
   - Linux DEB、Windows NSIS、macOS `.app` / `.dmg`、`useAppVersion.ts`（判断 `version.includes("-canary")`）及官网下载解析正则（`/^P2PCLI(?:-Canary)?_[^_]+_(.+)$/`）均严格依赖版本号内**不含下划线 `_`、不含多余连字符 `-`、且纯数字段不含前导零**。

### 2.3 `publisher`（发版人标识）清洗规则

- **留空（推荐）**：自动读取本次触发 GitHub Actions 的账号登录名 `github.actor`。
- **手动填写**：适合代他人触发、或区分测试代号时填写，由 `scripts/app-release.mjs` 中的 `sanitizeCanaryPublisher()` 自动清洗：
  - 统一转为小写；
  - 仅保留英文和数字 `[a-z0-9]`（自动剥离 `_`、`-`、空格、中文等非 ASCII 字符），上限 **20 个字符**；
  - 若清洗后全是数字（如 `007`），自动加上前缀 `u`（变成 `u007`），避免违反 SemVer「纯数字段不能带前导零」规则；
  - 若手动填了纯中文导致清洗结果为空，CI 会输出 `::warning::` 并自动回退使用 `github.actor`。

### 2.4 如何一眼看清「是谁发的版」与「包含谁的提交」

1. **版本号本身**：看最后一小段（如 `.ilovebinglu` / `.hanshou101`）即可知道**发版人**。
2. **软件内查看**：
   - 鼠标悬停在主窗口左上角 **P2PCLI Canary** 标题上，可看到完整版本号 `P2PCLI v0.1.38-canary.13.hanshou101`；
   - 打开 **设置 → 关于**，可看到带 `Canary` 与版本号徽标的完整信息；有新版本可更新时，更新卡片下方还会展示该版的发版人、源分支、提交作者列表与变更记录。
3. **GitHub Releases 查看**：
   - 固定通道页面 [`releases/tag/canary`](https://github.com/ILoveBingLu/P2PCLI/releases/tag/canary) 会明确列出：当前最新 Canary 版本号、**发版人 `@xxx`**、**源分支**、**构建矩阵** 与 **包含提交作者**；
   - 每次发布对应的历史 Pre-release（如 `canary-v0.1.38-canary.13.hanshou101`）正文与更新清单 `latest.json` 的 `notes` 字段均会自动汇总 `包含提交作者` 与相对 `main`（或最近正式版标签）的近 20 条带作者提交记录（格式：`<sha> (<Author>) <message>`）。

---

## 3. 人类操作指南（GitHub 网页端手把手）

### 3.1 准备 Canary 分支与发版前检查（30 秒检查）

1. **新建或切换到个人 Canary 分支**：推荐按 GitHub 用户名命名为 **`canary/<username>`**（例如 `canary/hanshou101`），不要把还在测试的功能合进 `main`。
2. **同步最新 `origin/main` 基线**：如果你的分支较旧、`app/src-tauri/tauri.conf.json` 里的版本号低于 `main`（例如你的分支还是 `0.1.37`，而 `main` 已经发了 `0.1.38`），请先执行 `git rebase origin/main` 或 `git merge origin/main`！否则即使构建成功，CI 的防降级保护也会阻止它覆盖线上更高的 `0.1.38-canary.*`。
3. **看有没有正在跑的 Canary 构建**：进入仓库 **Actions → Canary 预览版发布**，确认没有同提交的 `in_progress` / `queued` 任务刚被点起，避免重复打包。

### 3.2 GitHub 网页端精确操作步骤

1. 打开仓库首页 → 点击顶部 **`Actions`**。
2. 在左侧工作流列表点击 **`Canary 预览版发布`**。
3. 点击右侧 **`Run workflow`** 下拉按钮，按下面核对每一项：

> **⚠️ 最容易点错的地方：`Use workflow from`（第一栏下拉框）**
>
> GitHub 默认永远选中 **`Branch: main`**！
>
> **必须把第一栏切到你的 `canary/<username>`（如 `canary/hanshou101`）或对应测试分支！**
> 日常功能测试与预览发布一律在 `canary/*` 分支完成，**不要**为了发 Canary 而把尚未批准正式发布的测试功能先合进 `main`。

| 参数名 | 可选值 / 默认值 | 含义与填写建议 |
| --- | --- | --- |
| **`Use workflow from`** | 默认 `main`（**务必改**） | **选你的测试分支**，推荐切到 **`canary/<username>`**。 |
| **`matrix`**（构建矩阵） | `fast`（默认）/ `desktop` | `fast` = **Mac Apple 芯片 + Windows x64**（约 15～25 分钟，双端快速验证首选）；<br>`desktop` = **全桌面 7 平台 + 全部独立 CLI 压缩包**（Mac Apple/Intel + Win x64/ARM64/32位 + Linux x64/ARM64，约 30～45 分钟，涉及 CLI 跨平台、Linux/ARM64 测试或全端回归时选它）。 |
| **`publisher`**（发版人名称） | 留空（默认） | 留空自动取当前操作人的 GitHub 用户名写入版本号。仅支持英文/数字；若需区分代号可手填（如 `hanshou101`）。 |
| **`notes`**（可选更新说明） | 留空（默认） | 留空时 CI 会自动附加当前分支相对 `main` 的提交作者清单与最近 20 条提交；建议简要写明本次需要实测的功能点，CI 仍会自动保留提交作者与变更列表。 |
| **`dry_run`**（仅试编） | `false`（默认，**发布 Canary**） | 保持 **`false`** 才会创建 `canary-v*` Pre-release 并刷新 `canary` 通道供实测；仅当你只想检查编译打包而不发任何测试包时，才勾选 `true`（只上传 Artifacts）。 |
| **`keep_releases`** | `5`（默认） | 保留最近几个 `canary-v*` 历史 Pre-release。填 `0` 则不自动清理旧版。 |

4. 点绿色 **`Run workflow`** 按钮。

> **⚠️ 严禁连点两次！**  
> 点击 `Run workflow` 后 GitHub 页面通常需要 **5～10 秒**才刷新出新任务；**点一次后请等待并刷新页面（F5 / Cmd+R），绝对不要因为没立刻看到任务而连点第二次**。连点会在同一提交上同时跑出两套完全相同的构建（既浪费翻倍 runner 资源，又污染版本历史）。

### 3.3 发布后核验 3 步

1. **看 Actions**：等 **`Canary 预览版发布`** 本次 Run 全部变绿（含 `解析 Canary 版本与构建矩阵`、`Canary · ...`、`生成 Canary 更新清单并发布`）。
2. **看 Releases**：
   - 保持 `dry_run=false` 时：去 **Releases** 确认出现了新的 **`P2PCLI Canary <version>`**（`Pre-release`），其中包含桌面安装包、独立 CLI 包 `p2pcli-cli_<version>_<target>.tar.gz`/`.zip` 与 `SHA256SUMS`，且 **`canary`** 滚动指针已指向该新版本；同时确认正式版 **`vX.Y.Z`** 依然稳稳戴着绿色 **`Latest`** 标，没有被顶掉。
   - 若显式选了 `dry_run=true`：去本次 Run 页面最底部的 **`Artifacts`** 下载试编安装包。
3. **实测**：打开本机 `P2PCLI Canary` → **设置 → 关于 → 检查更新**，或运行纯命令行一键安装脚本（加 `--canary`）确认版本、功能与变更说明无误。

---

## 4. 给 AI Agent 的标准执行协议（Agent SOP）

### 4.0 分支约定与开发发版默认动作

1. **专属 Canary 分支规范：`canary/<username>`**
   - 开发/测试任务**严禁**推到 `main` 或向 `main` 发起默认合入 PR；正式版与 `main` 合入只能由用户**明令**下达。
   - 推荐从当前任务所属操作人（如 `hanshou101`）建立并维护 **`canary/<username>`**（例：`canary/hanshou101`），并以最新 `origin/main` 作为基线（始终 `rebase` / `merge` 保持不落后于 `origin/main`）。
2. **开发型修改必发 Canary Release（`dry_run=false`）**
   - 只要用户在开发型/测试型任务中要求做出修改（不是仅问问题或明令正式发版），Agent 在本地门禁通过后，**必须**推送至 `canary/<username>` 并以 **`dry_run=false`** 触发 `canary-release.yml`，真实发布到 GitHub Canary Pre-release，让用户拿到实包可实测。
   - **不要**未经用户要求擅自降级成 `dry_run=true`（Artifacts 里普通用户/脚本不方便直接一键安装更新）。
   - 现阶段优先保证自己测试畅通，**不因担心覆盖他人 Canary 通道而阻塞发布**；不同开发者间的 Canary 协调问题等将来协作摩擦加剧后再统一收敛（参考第 5 节预案）。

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

# 3. 检查是否已有同提交在跑的 Canary 构建，避免撞车或重复触发
gh run list -R ILoveBingLu/P2PCLI --workflow=canary-release.yml -L 5

# 4. 查看当前线上 canary 通道版本与归属（记录参考）
gh release view canary -R ILoveBingLu/P2PCLI --json name,body,publishedAt
```

**判定准则**：
- 若 `origin/main...HEAD` 左边数字 `> 0`（落后于 `origin/main`），先 `git rebase origin/main`（或 `git merge origin/main`）对齐最新正式版基线并重跑本地检查，再发 Canary。
- 若已有同分支同 SHA 的 `in_progress` / `queued` Run，**直接汇报该 Run 链接，严禁再次触发**。
- 核对线上 `canary` 通道仅用于确认基线版本号与当前通道信息、方便在回复中交代；**按开发测试需求继续从 `canary/<username>` 执行 `dry_run=false` 实发**（除非用户明确交代等他人验完再发）。

### 4.2 发版前本地门禁（必跑）

每次改完代码准备推 `canary/<username>` 并触发 Canary 发版前，至少在本机通过：

```sh
git diff --check
pnpm run check
pnpm run check:i18n
pnpm run check:session-tools
node --test scripts/check-app-release.test.mjs scripts/check-compat-contracts.test.mjs scripts/check-session-tools.test.mjs
```

> 若本次改动了 Rust 代码（`crates/` 或 `app/src-tauri/`），务必按 `docs/testing-best-practices.md` 跑双配置检查：
> `RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-core --all-targets`、`--no-default-features`，以及对应变动的 CLI / App crate 编译与测试（并检查 `#[cfg(desktop)]` / `#[cfg(mobile)]` 导入边界，防止 Android `-D warnings` 报 unused import）。

### 4.3 精准触发命令模板（禁止漏 `--ref`）

触发前确保工作分支 `canary/<username>` 已经 `git push` 到远端，然后**显式指定 `--ref canary/<username>`**：

- **场景 A：开发/测试修改后的默认实发（全桌面 7 平台 + 独立 CLI 包，`dry_run=false`）**
  涉及 CLI 压缩包、跨平台脚本、Linux/Windows 多架构或较完整回归时优先选 `desktop`；若只针对 Mac Apple + Win64 双端快速验证可选 `matrix=fast`。

```sh
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref canary/<username> \
  -f matrix=desktop \
  -f publisher=<username> \
  -f notes="<本次改动与重点测试点>" \
  -f dry_run=false
```

- **场景 B：快速双端 Canary 实发（Mac Apple 芯片 + Windows x64，`dry_run=false`）**

```sh
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref canary/<username> \
  -f matrix=fast \
  -f dry_run=false
```

- **场景 C：仅编译校验、不发 Pre-release（仅当用户明确要求“只试编不发版”时使用）**

```sh
# 方式 1：workflow_dispatch + dry_run=true
gh workflow run canary-release.yml -R ILoveBingLu/P2PCLI \
  --ref canary/<username> \
  -f matrix=fast \
  -f dry_run=true

# 方式 2：推送 canary-ci/* 临时分支（自动触发全桌面 7 平台 dry-run，用完清理远端分支）
git push origin HEAD:refs/heads/canary-ci/<slug>
```

触发后**只执行一次**查询拿回 Run 链接，不连环重发、不轮询等待 CI 完成：

```sh
sleep 6 && gh run list -R ILoveBingLu/P2PCLI --workflow=canary-release.yml --branch canary/<username> -L 3 --json databaseId,headBranch,headSha,status,url
```

### 4.4 给 AI Agent 的 8 条硬红线

1. **严禁未经明令合入 `main` 或发正式版**：凡未收到用户或仓库 owner 明确的「合入 `main` / 发布正式版」指令，所有测试功能与开发型改动**严禁** push 到 `main`、**严禁**向 `main` 开默认合入 PR 或执行合并、**严禁**打 `vX.Y.Z` 正式版标签；一律落在 `canary/<username>` 分支并通过 Canary 工作流（`dry_run=false`）发布测试版。
2. **严禁**把 `-canary.*` 写进仓库 `app/src-tauri/tauri.conf.json` 或 `package.json`——分支文件必须始终保持干净的正式版基线版本号，Canary 身份只在 CI 构建期通过 `P2PCLI_CHANNEL=canary` 与 `version-override` 注入。
3. **严禁**手动执行 `git tag canary-v...` 或 `git tag v...` 来发 Canary——`canary-v*` 标签由 `canary-release.yml` 自动创建，而 `v*` 标签会直接触发**正式版**全平台发布！
4. **严禁**在未经过 `canary-release.yml` 的情况下手动 `gh release edit canary` 或把任何 Canary Release 标为 `--latest`（只能使用 `--prerelease --latest=false`）。
5. **严禁**在运行 `gh workflow run canary-release.yml` 时漏写 `--ref canary/<username>`（漏写会默认跑 `main` 分支代码）。
6. **严禁**在当前分支落后于 `origin/main`（尤其是 `tauri.conf.json` 版本号更低）时强行发布 Canary。
7. **严禁**在收到可实测开发型修改任务时擅自只跑 `dry_run=true` 而跳过真实 Canary Release 发布（除非用户明确指示“只试编不发包”）。
8. **严禁**连点或短时间重复触发同一提交的 `canary-release.yml`。

---

## 5. 多人协作与将来摩擦升级后的演进预案

> **当前阶段执行口径**：现阶段仓库以个人 / 少数开发者高效实测为首要目标。各人在自己的 **`canary/<username>`** 分支开发并直接 `dry_run=false` 发布 Canary Release（版本号内已带 `<run_number>.<publisher>`）即可；**暂时不需要为了假设性的多人踩踏而自缚手脚**。下面记录的是当将来多名开发者同时高频使用同一 `canary` 通道、协作摩擦加剧时可启用的协调机制。

### 5.1 为什么多人同时从独立分支写同一个 `canary` 标签会「互相顶掉功能」？

全仓库的滚动更新入口是同一条指针：

```text
https://github.com/ILoveBingLu/P2PCLI/releases/download/canary/latest.json
```

若开发者 A 在 `canary/alice` 发了 `0.1.38-canary.20.alice`（含功能 A，不含功能 B），随后开发者 B 在未合入 A 改动的 `canary/bob` 发了 `0.1.38-canary.21.bob`：由于 `21 > 20`，`canary/latest.json` 会指到 `canary.21.bob`，客户端点检查更新时就会切到 B 的特性集。

### 5.2 将来多人并行频率升高后的可选演进策略

1. **共建集成线 `canary/integration`**：多人同时联调各自功能时，将各自已过门禁的 `canary/<username>` 改动汇入一条共享 `canary/integration`（同样基于最新 `origin/main`，**依然不合入 `main`**），统一从集成线发 `canary-v*` 供联调。
2. **分通道或按发版人独立标签（将来需要时扩展）**：必要时可将工作流扩展为每个 `canary/<username>` 对应独立滚动指针（如 `canary-<username>/latest.json`），当前保持单 `canary` 通道即可，避免过度设计。
3. **工作流内置的双重安全保护（现已生效）**：
   - **`publish` 阶段串行锁**（`concurrency: group: canary-publish-rolling, cancel-in-progress: false`）：并行编译互不取消，最终写滚动指针时自动排队，不会把文件写乱；
   - **SemVer 防降级保护**：若旧基线分支（如 `0.1.37-canary.X`）在 `main` 升到 `0.1.38` 之后才跑完，CI 仅保留历史 `canary-v*` Pre-release 供手动下载，**绝不把更高版本的滚动 `canary` 通道回退覆盖**。

### 5.3 四种常见协作场景对照

| 场景 | 推荐做法 | 说明 |
| --- | --- | --- |
| **1. 个人日常开发测试 / AI Agent 改完代码待实测** | 直接推 `canary/<username>` 并触发 `dry_run=false` | 产出 `canary-v<base>-canary.<N>.<username>` 与刷新 `canary` 通道，立刻可供实机下载、CLI 一键安装与自动更新测试。 |
| **2. 将来多人需要联调各自功能（协作摩擦升高时）** | 汇总到共享集成分支 `canary/integration` 后触发 `dry_run=false` | 仍不碰 `main`；`notes` 与 `包含提交作者` 自动汇总全部参与者提交，各方都能升级到完整超集。 |
| **3. 发正式版前做全平台总灰度验包** | 将拟发正式版的各分支汇到集成分支（如 `canary/integration`）并以 `--ref canary/integration` 触发 `matrix=desktop` 的 Canary | 在合入 `main` 前先覆盖 7 大桌面平台完整验包；**只有收到正式发版指令时**才进第 7 节合入 `main`。 |
| **4. 只想确认编译/签名能不能过、不需要发包给人测** | 触发 `dry_run=true` 或推 `canary-ci/<slug>` | 仅传 Actions Artifacts，不刷任何 Release；用完清理临时 `canary-ci/*` 分支。 |

---

## 6. 安装、同机并存与自动更新须知

### 6.1 首次安装入口

- **桌面端 GitHub Releases**：去 `canary-v*` 历史 Pre-release 下载对应系统安装包（不要去 `canary` 这个只有 `latest.json` 的标签里找安装包）。
- **官网 Canary 标签页**：在下载区切换到「测试版 / Canary」，自动读取最新 `canary-v*` Pre-release。
- **纯命令行版 `p2pcli`（无需先装桌面端）**：
  - 每次 Canary 构建都会同步上传各桌面目标的独立 CLI 压缩包 `p2pcli-cli_<version>_<target>.tar.gz` / `.zip` 及 `SHA256SUMS`。
  - 实测分支尚未合入 `main` 时，安装脚本可直接从你的 `canary/<username>` raw 地址拉取并传入 `--canary`：
    - macOS / Linux：`curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/canary/<username>/scripts/install-cli.sh | bash -s -- --canary`
    - Windows PowerShell：`& ([scriptblock]::Create((irm https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/canary/<username>/scripts/install-cli.ps1))) -Canary`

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

- **`fast` 矩阵的影响**：选 `fast` 时只构建 `darwin-aarch64`（Mac Apple 芯片）与 `windows-x86_64`（Windows x64），`latest.json` 的 `platforms` 字段也只包含这两个平台。此时 Mac Intel、Windows ARM64/32位、Linux x64/ARM64 上的旧版 `P2PCLI Canary` 检查更新时会安全提示「已是最新版本」（**不会**误下载错误架构的安装包），等用 `desktop` 全量矩阵发版时会自动补齐追上。因此若包含独立 CLI 全平台或 Linux 改动，优先用 `matrix=desktop`。
- **Windows 便携版（`*-portable.zip`）**：便携版同目录带有 `portable` 标记文件，数据存放在旁边的 `data` 目录中，**不走应用内一键覆盖安装**（避免把绿色版装成系统安装版）。软件检测到新 Canary 版本时会提示前往发布页手动下载新版 `portable.zip` 解压覆盖（**保留 `data` 目录和 `portable` 文件不动**）。

---

## 7. Canary 晋级正式版（仅在明令正式发版时合入 `main` 发 `vX.Y.Z`）

> **⚠️ 重要前置条件**：仅在收到用户 / 仓库 owner **明确命令合并入 `main` 并发布正式版** 时执行本节步骤；未经明令，测试功能**只停留在 `canary/<username>` 与 Canary Pre-release，严禁自行合入 `main`**。

当某组 Canary 功能经过充分实测、正式获批合并回 `main` 发布正式版 `vX.Y.Z` 时：

1. 将已实测通过的 `canary/<username>`（或集成分支）代码合并至 `main`；
2. 提升 `app/src-tauri/tauri.conf.json` 与 `package.json` 的正式版本号（如 `0.1.38` → `0.1.39`，确保两处严格一致且**不带 `-canary`**）；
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

2. **忘了把 `Use workflow from` 切到 `canary/<username>`，误在 `main` 上发出了 Canary（或误对 `main` 开了测试 PR）怎么办？**

   若误开了指向 `main` 的测试 PR，立刻关闭该 PR；若直接在 `main` 跑了 Canary，重新用 `--ref canary/<username>` 触发一次 `Canary 预览版发布`，新的更大 `<run_number>` 会自然覆盖滚动 `canary` 通道并生效，再删掉刚才在 `main` 上误发的无改动 `canary-v...` Pre-release 即可。

3. **我的 `canary/<username>` 落后于 `main`（例如 `0.1.37` vs `main` 的 `0.1.38`），发 Canary 后为什么软件里刷不到更新？**

   CI 的 SemVer 防降级保护检测到 `0.1.37-canary.X < 线上 0.1.38-canary.Y`，自动跳过了刷新滚动 `canary/latest.json`（只创建了历史 `canary-v*` Release，并在 Actions 日志里打出 `::warning::`）。解决办法：在本地执行 `git rebase origin/main`（或 `git merge origin/main`）同步 `0.1.38` 基线后重发一次 Canary。

4. **用 `fast` 矩阵发版后，Linux 或 Mac Intel 同学说「检查更新提示已是最新」或下载不到独立 CLI？**

   正常现象。`fast` 仅构建了 `darwin-aarch64` 与 `windows-x86_64`，`latest.json` 与 `SHA256SUMS` 里没有其它平台条目。若需要 Linux、Mac Intel、Windows ARM64 等平台升级或拉取对应独立 CLI，请以 `matrix=desktop` 触发一次全桌面 7 平台 Canary 发布。

5. **某次 Canary 构建中途某一个平台失败了，线上原来的 Canary 会坏掉吗？**

   不会。`publish` 任务严格依赖 `needs.build.result == 'success'`；只要任意构建矩阵任务失败或被取消，就不会更新 `canary/latest.json`，线上已有的 Canary 用户完全不受影响。

6. **我在 `publisher` 里填了中文（如 `森佬`）或带横杠/下划线（如 `sen_lao-01`），会发生什么？**

   `sanitizeCanaryPublisher()` 会自动清洗：`sen_lao-01` 会变成 `senlao01`；如果输入全是中文（清洗后为空），CI 会发警告并回退使用你的 GitHub 用户名（如 `hanshou101`），保证不会因为非法版本号字符导致安装包打包失败。

7. **历史 `canary-v*` Release 会越积越多吗？**

   不会。每次 `dry_run=false` 发布完成后，工作流默认按发布时间保留最近 **5** 个 `canary-v*` 历史 Pre-release（可通过 `keep_releases` 调整，`0` 表示不清理），其余更早的历史 Canary 会自动删除对应 Release 与 tag；固定滚动通道标签 `canary` 与所有正式版 `v*` 绝不会被清理。
