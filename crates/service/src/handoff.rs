//! Session 0 service <-> GUI <-> standby-host handoff state machine.
//! Guarantees strict single-Node mutual exclusion (either GUI hosts the Node
//! or the standby host runs on the lock/pre-logon screen, never both at once),
//! while keeping the Session-0 spawned elevated helper worker alive for UIPI/UAC.
//!
//! “桌面版在跑”有两个来源，任何一个成立都不开待命节点：
//! - 桌面版通过命名管道报到（GuiAttached，带进程号，能查它死没死）；
//! - 服务自己看到桌面版的本机控制口（GuiPipeAppeared）。报到消息丢了、服务后启动，靠它兜底，
//!   否则会两份同身份的节点同时在线，别人连进来可能落到没有桌面的待命节点上。

#![cfg_attr(not(windows), allow(dead_code))]

pub const DEFAULT_STANDBY_DEBOUNCE_MS: u64 = 1_200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopKind {
    Default,
    Winlogon,
}

impl DesktopKind {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Winlogon => "Winlogon",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum HandoffEvent {
    ServiceStarted {
        active_session_id: Option<u32>,
        desktop: DesktopKind,
        /// 服务启动时桌面版的控制口已经在了
        gui_present: bool,
    },
    ConsoleSessionChanged {
        active_session_id: Option<u32>,
    },
    #[cfg_attr(not(test), allow(dead_code))]
    DesktopSwitched {
        desktop: DesktopKind,
    },
    SessionLocked,
    SessionUnlocked,
    GuiAttached {
        pid: u32,
    },
    GuiDetached {
        pid: u32,
    },
    GuiProcessDied,
    /// 桌面版的控制口出现了（服务每隔一会儿看一眼）
    GuiPipeAppeared,
    /// 桌面版的控制口没了
    GuiPipeGone,
    StandbyDebounceElapsed,
    WorkerExited {
        exit_code: Option<i32>,
    },
    WorkerRestartDue,
    ServiceStopping,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffAction {
    SpawnWorker { session_id: u32 },
    StopWorker,
    StartStandbyNode,
    StopStandbyNode,
    ScheduleStandbyStart { delay_ms: u64 },
    ScheduleWorkerRestart { delay_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHandoffMachine {
    active_session_id: Option<u32>,
    desktop: DesktopKind,
    locked: bool,
    gui_pid: Option<u32>,
    /// 看得到桌面版的控制口
    gui_seen: bool,
    standby_active: bool,
    standby_pending: bool,
    worker_running: bool,
    worker_restart_attempts: u32,
    stopping: bool,
    debounce_ms: u64,
}

impl Default for SessionHandoffMachine {
    fn default() -> Self {
        Self::new(DEFAULT_STANDBY_DEBOUNCE_MS)
    }
}

impl SessionHandoffMachine {
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            active_session_id: None,
            desktop: DesktopKind::Default,
            locked: false,
            gui_pid: None,
            gui_seen: false,
            standby_active: false,
            standby_pending: false,
            worker_running: false,
            worker_restart_attempts: 0,
            stopping: false,
            debounce_ms,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn active_session_id(&self) -> Option<u32> {
        self.active_session_id
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn desktop(&self) -> DesktopKind {
        self.desktop
    }

    pub fn gui_pid(&self) -> Option<u32> {
        self.gui_pid
    }

    /// 桌面版在跑：报到过，或者看得到它的控制口
    pub fn gui_running(&self) -> bool {
        self.gui_pid.is_some() || self.gui_seen
    }

    /// 桌面版不在了，安排过一会儿开待命节点（防抖：桌面版重启时不来回切）
    fn schedule_standby_if_idle(&mut self, actions: &mut Vec<HandoffAction>) {
        if !self.stopping && !self.gui_running() && !self.standby_active && !self.standby_pending {
            self.standby_pending = true;
            actions.push(HandoffAction::ScheduleStandbyStart { delay_ms: self.debounce_ms });
        }
    }

    /// 桌面版来了：取消还没开的待命，已经开着的关掉
    fn yield_to_gui(&mut self, actions: &mut Vec<HandoffAction>) {
        self.standby_pending = false;
        if self.standby_active {
            self.standby_active = false;
            actions.push(HandoffAction::StopStandbyNode);
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn standby_active(&self) -> bool {
        self.standby_active
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn worker_running(&self) -> bool {
        self.worker_running
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn worker_backoff_ms(attempt: u32) -> u64 {
        let shift = attempt.min(5);
        (500u64.saturating_mul(1u64 << shift)).min(15_000)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn reset_worker_backoff(&mut self) {
        self.worker_restart_attempts = 0;
    }

    pub fn handle(&mut self, ev: HandoffEvent) -> Vec<HandoffAction> {
        let mut actions = Vec::new();
        match ev {
            HandoffEvent::ServiceStarted {
                active_session_id,
                desktop,
                gui_present,
            } => {
                self.stopping = false;
                self.active_session_id = active_session_id;
                self.desktop = desktop;
                self.gui_seen = gui_present;
                self.locked = desktop == DesktopKind::Winlogon;
                if let Some(sid) = active_session_id {
                    self.worker_running = true;
                    self.worker_restart_attempts = 0;
                    actions.push(HandoffAction::SpawnWorker { session_id: sid });
                }
                if !self.gui_running() {
                    self.standby_active = true;
                    self.standby_pending = false;
                    actions.push(HandoffAction::StartStandbyNode);
                }
            }
            HandoffEvent::ConsoleSessionChanged { active_session_id } => {
                if self.stopping {
                    return actions;
                }
                let changed = self.active_session_id != active_session_id;
                self.active_session_id = active_session_id;
                if changed {
                    if self.worker_running {
                        self.worker_running = false;
                        actions.push(HandoffAction::StopWorker);
                    }
                    self.worker_restart_attempts = 0;
                    if let Some(sid) = active_session_id {
                        self.worker_running = true;
                        actions.push(HandoffAction::SpawnWorker { session_id: sid });
                    }
                }
            }
            HandoffEvent::DesktopSwitched { desktop } => {
                self.desktop = desktop;
                if desktop == DesktopKind::Winlogon {
                    self.locked = true;
                }
            }
            HandoffEvent::SessionLocked => {
                self.locked = true;
            }
            HandoffEvent::SessionUnlocked => {
                self.locked = false;
                self.desktop = DesktopKind::Default;
            }
            HandoffEvent::GuiAttached { pid } => {
                self.gui_pid = Some(pid);
                self.yield_to_gui(&mut actions);
                // Keep the Session-0 elevated helper worker alive so GUI gets
                // UAC / Admin-window UIPI input penetration and SendSAS.
                if !self.stopping && !self.worker_running
                    && let Some(sid) = self.active_session_id
                {
                    self.worker_running = true;
                    actions.push(HandoffAction::SpawnWorker { session_id: sid });
                }
            }
            HandoffEvent::GuiDetached { pid } => {
                if self.gui_pid == Some(pid) {
                    self.gui_pid = None;
                    // 正常退出时控制口也马上就没了；这里不等下一次看控制口
                    self.gui_seen = false;
                    self.schedule_standby_if_idle(&mut actions);
                }
            }
            HandoffEvent::GuiProcessDied => {
                if self.gui_pid.take().is_some() {
                    self.gui_seen = false;
                    self.schedule_standby_if_idle(&mut actions);
                }
            }
            HandoffEvent::GuiPipeAppeared => {
                if !self.gui_seen {
                    self.gui_seen = true;
                    self.yield_to_gui(&mut actions);
                }
            }
            HandoffEvent::GuiPipeGone => {
                if self.gui_seen {
                    self.gui_seen = false;
                    self.schedule_standby_if_idle(&mut actions);
                }
            }
            HandoffEvent::StandbyDebounceElapsed => {
                if !self.stopping
                    && self.standby_pending
                    && !self.gui_running()
                    && !self.standby_active
                {
                    self.standby_pending = false;
                    self.standby_active = true;
                    actions.push(HandoffAction::StartStandbyNode);
                }
            }
            HandoffEvent::WorkerExited { exit_code: _ } => {
                self.worker_running = false;
                if !self.stopping && let Some(_sid) = self.active_session_id {
                    let delay_ms = Self::worker_backoff_ms(self.worker_restart_attempts);
                    self.worker_restart_attempts = self.worker_restart_attempts.saturating_add(1);
                    actions.push(HandoffAction::ScheduleWorkerRestart { delay_ms });
                }
            }
            HandoffEvent::WorkerRestartDue => {
                if !self.stopping
                    && !self.worker_running
                    && let Some(sid) = self.active_session_id
                {
                    self.worker_running = true;
                    actions.push(HandoffAction::SpawnWorker { session_id: sid });
                }
            }
            HandoffEvent::ServiceStopping => {
                self.stopping = true;
                self.standby_pending = false;
                if self.standby_active {
                    self.standby_active = false;
                    actions.push(HandoffAction::StopStandbyNode);
                }
                if self.worker_running {
                    self.worker_running = false;
                    actions.push(HandoffAction::StopWorker);
                }
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_boot_at_login_screen_starts_standby_and_worker() {
        let mut m = SessionHandoffMachine::default();
        let acts = m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Winlogon,
            gui_present: false,
        });
        assert_eq!(
            acts,
            vec![
                HandoffAction::SpawnWorker { session_id: 1 },
                HandoffAction::StartStandbyNode,
            ]
        );
        assert!(m.standby_active());
        assert!(m.worker_running());
    }

    #[test]
    fn gui_attached_stops_standby_but_keeps_worker() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        let acts = m.handle(HandoffEvent::GuiAttached { pid: 9001 });
        assert_eq!(acts, vec![HandoffAction::StopStandbyNode]);
        assert!(!m.standby_active());
        assert!(m.worker_running());
        assert_eq!(m.gui_pid(), Some(9001));
    }

    #[test]
    fn gui_detached_debounces_before_starting_standby() {
        let mut m = SessionHandoffMachine::new(1_500);
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        m.handle(HandoffEvent::GuiAttached { pid: 100 });
        assert_eq!(
            m.handle(HandoffEvent::GuiDetached { pid: 100 }),
            vec![HandoffAction::ScheduleStandbyStart { delay_ms: 1_500 }]
        );
        assert!(!m.standby_active());
        assert_eq!(
            m.handle(HandoffEvent::StandbyDebounceElapsed),
            vec![HandoffAction::StartStandbyNode]
        );
        assert!(m.standby_active());
    }

    #[test]
    fn gui_reattach_cancels_pending_standby_debounce() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        m.handle(HandoffEvent::GuiAttached { pid: 100 });
        m.handle(HandoffEvent::GuiDetached { pid: 100 });
        // GUI restarts before debounce timer expires: zero duplicate standby allowed.
        assert!(m.handle(HandoffEvent::GuiAttached { pid: 200 }).is_empty());
        assert!(m.handle(HandoffEvent::StandbyDebounceElapsed).is_empty());
        assert!(!m.standby_active());
    }

    #[test]
    fn mismatch_gui_detach_is_ignored() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        m.handle(HandoffEvent::GuiAttached { pid: 200 });
        assert!(m.handle(HandoffEvent::GuiDetached { pid: 199 }).is_empty());
        assert_eq!(m.gui_pid(), Some(200));
    }

    #[test]
    fn console_session_change_respawns_worker_in_new_session() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        let acts = m.handle(HandoffEvent::ConsoleSessionChanged {
            active_session_id: Some(2),
        });
        assert_eq!(
            acts,
            vec![
                HandoffAction::StopWorker,
                HandoffAction::SpawnWorker { session_id: 2 },
            ]
        );
        assert_eq!(m.active_session_id(), Some(2));
        assert!(m.worker_running());
    }

    #[test]
    fn gui_crash_triggers_standby_recovery() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        m.handle(HandoffEvent::GuiAttached { pid: 777 });
        let acts = m.handle(HandoffEvent::GuiProcessDied);
        assert_eq!(
            acts,
            vec![HandoffAction::ScheduleStandbyStart {
                delay_ms: DEFAULT_STANDBY_DEBOUNCE_MS
            }]
        );
        assert_eq!(
            m.handle(HandoffEvent::StandbyDebounceElapsed),
            vec![HandoffAction::StartStandbyNode]
        );
        assert!(m.standby_active());
    }

    #[test]
    fn worker_crash_schedules_exponential_backoff() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        assert_eq!(
            m.handle(HandoffEvent::WorkerExited { exit_code: Some(1) }),
            vec![HandoffAction::ScheduleWorkerRestart { delay_ms: 500 }]
        );
        assert_eq!(
            m.handle(HandoffEvent::WorkerRestartDue),
            vec![HandoffAction::SpawnWorker { session_id: 1 }]
        );
        assert_eq!(
            m.handle(HandoffEvent::WorkerExited { exit_code: Some(1) }),
            vec![HandoffAction::ScheduleWorkerRestart { delay_ms: 1_000 }]
        );
        m.handle(HandoffEvent::WorkerRestartDue);
        assert_eq!(
            m.handle(HandoffEvent::WorkerExited { exit_code: Some(1) }),
            vec![HandoffAction::ScheduleWorkerRestart { delay_ms: 2_000 }]
        );
    }

    /// 这次出的事：桌面版先开着，服务后装上、后启动，报到消息又没处理到 → 两份节点同时在线。
    /// 服务启动时看得到桌面版的控制口，就不开待命
    #[test]
    fn service_started_while_gui_running_does_not_start_standby() {
        let mut m = SessionHandoffMachine::default();
        let acts = m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: true,
        });
        assert_eq!(acts, vec![HandoffAction::SpawnWorker { session_id: 1 }]);
        assert!(!m.standby_active());
        assert!(m.gui_running());
    }

    /// 待命已经开了，之后看到桌面版的控制口（没收到报到）也要让位
    #[test]
    fn gui_pipe_appearing_stops_running_standby() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: false,
        });
        assert!(m.standby_active());
        assert_eq!(m.handle(HandoffEvent::GuiPipeAppeared), vec![HandoffAction::StopStandbyNode]);
        assert!(!m.standby_active());
        // 重复看到不重复动作
        assert!(m.handle(HandoffEvent::GuiPipeAppeared).is_empty());
    }

    /// 桌面版的控制口没了（没报到过、也没发退出消息）：防抖后开待命
    #[test]
    fn gui_pipe_gone_schedules_standby() {
        let mut m = SessionHandoffMachine::new(1_000);
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: true,
        });
        assert_eq!(
            m.handle(HandoffEvent::GuiPipeGone),
            vec![HandoffAction::ScheduleStandbyStart { delay_ms: 1_000 }]
        );
        assert_eq!(m.handle(HandoffEvent::StandbyDebounceElapsed), vec![HandoffAction::StartStandbyNode]);
        assert!(m.standby_active());
    }

    /// 报到过的桌面版进程没了，但控制口马上又出现（桌面版重启）：不开待命
    #[test]
    fn gui_restart_within_debounce_keeps_standby_off() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Default,
            gui_present: true,
        });
        m.handle(HandoffEvent::GuiAttached { pid: 10 });
        m.handle(HandoffEvent::GuiProcessDied);
        assert!(m.handle(HandoffEvent::GuiPipeAppeared).is_empty());
        assert!(m.handle(HandoffEvent::StandbyDebounceElapsed).is_empty());
        assert!(!m.standby_active());
    }

    #[test]
    fn service_stop_stops_both_standby_and_worker() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Winlogon,
            gui_present: false,
        });
        let acts = m.handle(HandoffEvent::ServiceStopping);
        assert_eq!(
            acts,
            vec![HandoffAction::StopStandbyNode, HandoffAction::StopWorker]
        );
        assert!(!m.standby_active());
        assert!(!m.worker_running());
    }
}
