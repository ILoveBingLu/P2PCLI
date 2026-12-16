//! 终端下面的模型、思考强度、权限：照桌面 AgentSettingsBar 的规矩算好，三个手机端照着画。
//! 文字都是中文原文，手机端用 t() 翻译（桌面的翻译文件里都有）。
//! 切换动作在手机端做（要往终端里粘贴、按键）：有选项的，模型、思考强度粘贴“/model 档位”再回车，
//! 权限按 Shift+Tab 轮换，切完重新读会话列表看 current 变了没有；没选项的打开 AI 自己的选择框（picker）。

use p2pcli_core::agents::AgentSettings;

use crate::types::AgentState;

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AgentChoiceView {
    /// 切换时用的值，比如 opus、high、acceptEdits
    pub id: String,
    pub label: String,
    pub hint: Option<String>,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AgentControlView {
    /// model、effort、mode
    pub what: String,
    /// 菜单标题：模型、思考强度、权限模式……
    pub title: String,
    /// lucide 图标名：box、brain、shield-check
    pub icon: String,
    /// 按钮上显示的当前值；没有就只显示图标和标题
    pub value: Option<String>,
    /// 当前选中的档（choices 里的 id）
    pub current: Option<String>,
    /// 能直接切的档；空的是打开 AI 自己的选择框
    pub choices: Vec<AgentChoiceView>,
    /// 打开 AI 自己的选择框：“/model”这种是粘贴进去再回车；
    /// “palette:permissions”是按 Ctrl+P 打开命令面板再粘贴 permissions（不回车，让用户自己确认）
    pub picker: Option<String>,
    /// 菜单底下的一行说明：切了影响到哪儿
    pub note: Option<String>,
    /// 现在切不了，reason 是原因
    pub disabled: bool,
    pub reason: Option<String>,
}

fn choice(id: &str, label: &str, hint: Option<&str>) -> AgentChoiceView {
    AgentChoiceView { id: id.into(), label: label.into(), hint: hint.map(Into::into) }
}

/// Claude Code 的 /model 认这几个别名，具体是哪个版本由它按账号定
const CLAUDE_MODELS: [(&str, &str); 4] = [("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku"), ("fable", "Fable")];

fn effort_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "auto" => "自动",
        "minimal" => "最低",
        "low" => "低",
        "medium" => "中",
        "high" => "高",
        "xhigh" => "很高",
        "max" => "最高",
        _ => return None,
    })
}

fn effort(id: &str) -> AgentChoiceView {
    let label = effort_label(id).unwrap_or(id);
    let hint = if id == "auto" { "按模型的默认强度" } else { id };
    choice(id, label, Some(hint))
}

fn effort_with_hint(id: &str, hint: &str) -> AgentChoiceView {
    AgentChoiceView { hint: Some(hint.into()), ..effort(id) }
}

fn claude_efforts() -> Vec<AgentChoiceView> {
    vec![effort("auto"), effort("low"), effort("medium"), effort("high"), effort("xhigh"), effort_with_hint("max", "max，有的模型没有")]
}

fn antigravity_efforts() -> Vec<AgentChoiceView> {
    vec![effort("low"), effort("medium"), effort("high"), effort_with_hint("xhigh", "xhigh，有的模型没有"), effort_with_hint("max", "max，有的模型没有")]
}

/// 权限模式，顺序照 Shift+Tab 轮换的顺序
fn claude_modes() -> Vec<AgentChoiceView> {
    vec![
        choice("default", "手动确认", Some("改文件、跑命令都先问你")),
        choice("acceptEdits", "自动改文件", Some("改文件不问，跑命令还问")),
        choice("plan", "只做计划", Some("只看不改，先拿方案给你")),
        choice("auto", "自动模式", Some("它自己判断哪些要问你")),
        choice("bypassPermissions", "全部放行", Some("什么都不问；启动时开了才有")),
    ]
}

fn zcode_modes() -> Vec<AgentChoiceView> {
    vec![
        choice("build", "正常确认", Some("只读的直接做，改东西、跑命令先问你")),
        choice("edit", "自动改文件", Some("改项目里的文件不问，别的还问")),
        choice("yolo", "全部放行", Some("什么都不问")),
        choice("plan", "只做计划", Some("只看不改，先拿方案给你")),
    ]
}

fn antigravity_modes() -> Vec<AgentChoiceView> {
    vec![
        choice("default", "手动确认", Some("改文件、跑命令都先问你")),
        choice("accept-edits", "自动改文件", Some("改文件不问，跑命令还问")),
        choice("auto", "自动模式", Some("改文件和安全的命令不问；有的账号、系统没有")),
        choice("plan", "只做计划", Some("只看不改，先拿方案给你")),
    ]
}

fn mode_choices(kind: &str) -> Vec<AgentChoiceView> {
    match kind {
        "zcode" => zcode_modes(),
        "antigravity" => antigravity_modes(),
        _ => claude_modes(),
    }
}

fn label_of(choices: &[AgentChoiceView], id: Option<&str>) -> Option<String> {
    let id = id?;
    Some(choices.iter().find(|c| c.id == id).map(|c| c.label.clone()).unwrap_or_else(|| {
        if id == "dontAsk" { "不问就拒".into() } else { id.into() }
    }))
}

/// 切了以后影响到哪儿，各家规矩不一样
fn note(kind: &str, what: &str) -> Option<String> {
    let text = match (kind, what) {
        ("claude", "model" | "effort") => "也会成为那台电脑上新开 Claude Code 的默认值",
        ("claude" | "antigravity", "mode") => "只改这个会话，按 Shift+Tab 轮换过去",
        ("antigravity", "effort") => "按当前模型支持的档位切",
        ("zcode", "model") => "只改这个会话，默认模型不变",
        ("zcode", "effort") => "也会成为那台电脑上新开 ZCode 的默认强度",
        ("zcode", "mode") => "也会成为这个目录下新开 ZCode 的默认模式",
        _ => return None,
    };
    Some(text.into())
}

fn picker(what: &str, title: &str, icon: &str, command: &str, value: Option<String>, reason: Option<&str>) -> AgentControlView {
    AgentControlView {
        what: what.into(),
        title: title.into(),
        icon: icon.into(),
        value,
        current: None,
        choices: Vec::new(),
        picker: Some(command.into()),
        note: None,
        disabled: reason.is_some(),
        reason: reason.map(Into::into),
    }
}

struct Menu<'a> {
    kind: &'a str,
    what: &'a str,
    title: &'a str,
    icon: &'a str,
    value: Option<String>,
    current: Option<String>,
    choices: Vec<AgentChoiceView>,
    disabled: bool,
    reason: Option<&'a str>,
}

impl Menu<'_> {
    fn build(self) -> AgentControlView {
        AgentControlView {
            what: self.what.into(),
            title: self.title.into(),
            icon: self.icon.into(),
            value: self.value,
            current: self.current,
            choices: self.choices,
            picker: None,
            note: note(self.kind, self.what),
            disabled: self.disabled || self.reason.is_some(),
            reason: self.reason.map(Into::into),
        }
    }
}

/// 输入框上面那一排能切的项。Claude Code、ZCode 点了直接切；Codex、OpenCode 的选项随账号变，打开它们自己的选择框；
/// Antigravity 模型打开它自己的列表，强度、执行模式直接切。等你确认时都不让切（这时按的键会被当成选项），
/// 模型和强度还要等它这一轮干完
pub(crate) fn controls(kind: &str, state: AgentState, settings: Option<&AgentSettings>) -> Vec<AgentControlView> {
    let empty = AgentSettings::default();
    let s = settings.unwrap_or(&empty);
    let waiting = state == AgentState::Waiting;
    let blocked = waiting.then_some("先在终端里完成当前确认");
    let locked = blocked.or((state == AgentState::Working).then_some("等它这一轮干完再切"));
    match kind {
        "opencode" => {
            let reason = blocked.or((state == AgentState::Working).then_some("等当前任务完成后再切换"));
            vec![
                picker("model", "模型", "box", "/models", None, reason),
                picker("effort", "思考强度", "brain", "/variants", None, reason),
                picker("mode", "权限", "shield-check", "palette:permissions", None, reason),
            ]
        }
        "codex" => vec![
            picker("model", "模型和思考强度", "box", "/model", None, blocked),
            picker("mode", "权限", "shield-check", "/permissions", None, blocked),
        ],
        "antigravity" => {
            let mut out = vec![picker("model", "模型", "box", "/model", s.model.clone(), blocked)];
            let efforts = antigravity_efforts();
            out.push(match s.effort.as_deref() {
                Some(e) => Menu {
                    kind,
                    what: "effort",
                    title: "思考强度",
                    icon: "brain",
                    value: label_of(&efforts, Some(e)),
                    current: Some(e.into()),
                    choices: efforts,
                    disabled: false,
                    reason: locked,
                }
                .build(),
                // 状态栏还没读到（刚启动、被确认框盖住）时，打开它自己的选择
                None => picker("effort", "思考强度", "brain", "/effort", None, blocked),
            });
            if let Some(m) = s.mode.as_deref() {
                let modes = antigravity_modes();
                out.push(
                    Menu { kind, what: "mode", title: "执行模式", icon: "shield-check", value: label_of(&modes, Some(m)), current: Some(m.into()), choices: modes, disabled: false, reason: blocked }
                        .build(),
                );
            }
            out
        }
        "claude" | "zcode" if s.model.is_some() || s.mode.is_some() => {
            let zcode = kind == "zcode";
            let models: Vec<AgentChoiceView> = if zcode {
                s.models.iter().map(|m| choice(&m.id, &m.name, Some(&m.id))).collect()
            } else {
                CLAUDE_MODELS.iter().map(|(id, label)| choice(id, label, None)).collect()
            };
            // Claude Code 显示的是“Opus 5.5”，按别名开头对；ZCode 显示的就是 ID
            let shown = s.model.as_deref().map(str::to_lowercase);
            let model = shown.as_deref().and_then(|m| {
                models.iter().find(|c| if zcode { c.id.to_lowercase() == m } else { m.starts_with(&c.id) }).map(|c| c.id.clone())
            });
            let model_text = if zcode {
                label_of(&models, model.as_deref()).or_else(|| s.model.as_deref().map(|m| m.rsplit('/').next().unwrap_or(m).to_string()))
            } else {
                s.model.clone()
            };
            let efforts: Vec<AgentChoiceView> = if zcode { s.efforts.iter().map(|e| effort(e)).collect() } else { claude_efforts() };
            let modes = mode_choices(kind);
            let no_models = models.is_empty();
            let mut out = vec![
                Menu { kind, what: "model", title: "模型", icon: "box", value: model_text, current: model, choices: models, disabled: no_models, reason: locked }
                    .build(),
            ];
            if !efforts.is_empty() || !zcode {
                out.push(
                    Menu {
                        kind,
                        what: "effort",
                        title: "思考强度",
                        icon: "brain",
                        value: Some(label_of(&efforts, s.effort.as_deref()).unwrap_or_else(|| "默认".into())),
                        current: s.effort.clone(),
                        choices: efforts,
                        disabled: false,
                        reason: locked,
                    }
                    .build(),
                );
            }
            out.push(
                Menu {
                    kind,
                    what: "mode",
                    title: "权限模式",
                    icon: "shield-check",
                    value: label_of(&modes, s.mode.as_deref()),
                    current: s.mode.clone(),
                    choices: modes,
                    // 等你确认时读不到当前模式，也切不了
                    disabled: s.mode.is_none(),
                    reason: blocked,
                }
                .build(),
            );
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_resolves_alias_and_locks_while_working() {
        let s = AgentSettings { model: Some("Opus 5.5".into()), effort: Some("high".into()), mode: Some("plan".into()), ..Default::default() };
        let c = controls("claude", AgentState::Idle, Some(&s));
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].current.as_deref(), Some("opus"));
        assert_eq!(c[1].value.as_deref(), Some("高"));
        assert_eq!(c[2].value.as_deref(), Some("只做计划"));
        assert!(c.iter().all(|x| !x.disabled));
        let busy = controls("claude", AgentState::Working, Some(&s));
        assert!(busy[0].disabled && busy[1].disabled && !busy[2].disabled);
        let waiting = controls("claude", AgentState::Waiting, Some(&s));
        assert!(waiting.iter().all(|x| x.disabled));
    }

    #[test]
    fn pickers_for_codex_and_opencode() {
        let c = controls("codex", AgentState::Idle, None);
        assert_eq!(c.iter().map(|x| x.picker.as_deref().unwrap()).collect::<Vec<_>>(), ["/model", "/permissions"]);
        let o = controls("opencode", AgentState::Working, None);
        assert!(o.iter().all(|x| x.disabled));
        assert_eq!(o[2].picker.as_deref(), Some("palette:permissions"));
        assert!(controls("claude", AgentState::Idle, None).is_empty());
        assert!(controls("gemini", AgentState::Idle, None).is_empty());
    }
}
