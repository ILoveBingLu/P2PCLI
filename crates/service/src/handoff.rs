//! Session 0 service <-> GUI <-> standby-host handoff state machine.
//! Guarantees strict single-Node mutual exclusion (either GUI hosts the Node
//! or the standby host runs on the lock/pre-logon screen, never both at once),
//! while keeping the Session-0 spawned elevated helper worker alive for UIPI/UAC.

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
            } => {
                self.stopping = false;
                self.active_session_id = active_session_id;
                self.desktop = desktop;
                self.locked = desktop == DesktopKind::Winlogon;
                if let Some(sid) = active_session_id {
                    self.worker_running = true;
                    self.worker_restart_attempts = 0;
                    actions.push(HandoffAction::SpawnWorker { session_id: sid });
                }
                if self.gui_pid.is_none() {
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
                self.standby_pending = false;
                if self.standby_active {
                    self.standby_active = false;
                    actions.push(HandoffAction::StopStandbyNode);
                }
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
                    if !self.stopping && !self.standby_active {
                        self.standby_pending = true;
                        actions.push(HandoffAction::ScheduleStandbyStart {
                            delay_ms: self.debounce_ms,
                        });
                    }
                }
            }
            HandoffEvent::GuiProcessDied => {
                if self.gui_pid.take().is_some()
                    && !self.stopping
                    && !self.standby_active
                {
                    self.standby_pending = true;
                    actions.push(HandoffAction::ScheduleStandbyStart {
                        delay_ms: self.debounce_ms,
                    });
                }
            }
            HandoffEvent::StandbyDebounceElapsed => {
                if !self.stopping
                    && self.standby_pending
                    && self.gui_pid.is_none()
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

    #[test]
    fn service_stop_stops_both_standby_and_worker() {
        let mut m = SessionHandoffMachine::default();
        m.handle(HandoffEvent::ServiceStarted {
            active_session_id: Some(1),
            desktop: DesktopKind::Winlogon,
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
