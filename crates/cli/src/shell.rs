//! 交互式远程 PTY 终端（`p2pcli shell`）：进入本地原始 TTY 模式，双向转发按键、屏幕输出与窗口尺寸变化。

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use p2pcli_core::client::asks_cursor_position;
use p2pcli_core::control::{Reply, ShellClientMsg, decode_output, encode_output};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::runtime;

pub async fn run(
    dir: &Path,
    target: &str,
    session: Option<String>,
    ephemeral: bool,
) -> Result<ExitCode> {
    let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let (cols, rows) = terminal_size().unwrap_or((80, 24));
    let mut hinted = false;
    let (opened, mut writer, mut lines) =
        runtime::open_shell(dir, target, cols, rows, session, ephemeral, |msg| {
            if !hinted {
                eprintln!("p2pcli：{msg}…");
                hinted = true;
            }
        })
        .await?;

    eprintln!(
        "p2pcli：已打开远程终端 {}（会话 {}，按 Ctrl-D 或 exit 退出）",
        opened.shell, opened.session_id
    );

    let _raw_guard = if is_tty {
        RawModeGuard::enter().ok()
    } else {
        None
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<ShellClientMsg>();

    // 标准输入读取放在阻塞线程，避免阻塞 Tokio 异步循环
    let tx_in = tx.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => {
                    let _ = tx_in.send(ShellClientMsg::Close);
                    break;
                }
                Ok(n) => {
                    if tx_in
                        .send(ShellClientMsg::Input {
                            data: encode_output(&buf[..n]),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx_in.send(ShellClientMsg::Close);
                    break;
                }
            }
        }
    });

    // 窗口大小变化监听
    #[cfg(unix)]
    if is_tty {
        let tx_resize = tx.clone();
        tokio::spawn(async move {
            use tokio::signal::unix::{SignalKind, signal};
            let Ok(mut sig) = signal(SignalKind::window_change()) else {
                return;
            };
            while sig.recv().await.is_some() {
                if let Some((c, r)) = terminal_size()
                    && tx_resize
                        .send(ShellClientMsg::Resize { cols: c, rows: r })
                        .is_err()
                {
                    break;
                }
            }
        });
    }
    #[cfg(windows)]
    if is_tty {
        let tx_resize = tx.clone();
        tokio::spawn(async move {
            let mut last = (cols, rows);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                if let Some(now) = terminal_size()
                    && now != last
                {
                    last = now;
                    if tx_resize
                        .send(ShellClientMsg::Resize {
                            cols: now.0,
                            rows: now.1,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
    }

    let mut exit_code: Option<u32> = None;
    let mut err: Option<String> = None;
    let mut stdout = std::io::stdout();

    loop {
        tokio::select! {
            maybe_msg = rx.recv() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                let mut line = serde_json::to_vec(&msg)?;
                line.push(b'\n');
                if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
                if matches!(msg, ShellClientMsg::Close) {
                    break;
                }
            }
            maybe_line = lines.next_line() => match maybe_line {
                Ok(Some(raw)) => {
                    if raw.trim().is_empty() {
                        continue;
                    }
                    let reply: Reply = serde_json::from_str(&raw)?;
                    match reply {
                        Reply::ShellOut { data } => {
                            let bytes = decode_output(&data);
                            if !is_tty && asks_cursor_position(&bytes) {
                                let _ = tx.send(ShellClientMsg::Input {
                                    data: encode_output(b"\x1b[1;1R"),
                                });
                            }
                            stdout.write_all(&bytes)?;
                            stdout.flush()?;
                        }
                        Reply::ShellExit { code } => {
                            exit_code = code;
                            break;
                        }
                        Reply::Error { message } => {
                            err = Some(message);
                            break;
                        }
                        _ => {}
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
    }

    drop(_raw_guard);
    if let Some(msg) = err {
        anyhow::bail!(msg);
    }
    Ok(ExitCode::from((exit_code.unwrap_or(0) & 0xFF) as u8))
}

#[cfg(unix)]
fn terminal_size() -> Option<(u16, u16)> {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            Some((ws.ws_col, ws.ws_row))
        } else {
            None
        }
    }
}

#[cfg(windows)]
fn terminal_size() -> Option<(u16, u16)> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(h, &mut info) != 0 {
            let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as u16;
            let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as u16;
            Some((cols, rows))
        } else {
            None
        }
    }
}

#[cfg(unix)]
struct RawModeGuard {
    saved: libc::termios,
}

#[cfg(unix)]
impl RawModeGuard {
    fn enter() -> std::io::Result<Self> {
        unsafe {
            let mut saved: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut saved) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut raw = saved;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { saved })
        }
    }
}

#[cfg(unix)]
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.saved);
        }
    }
}

#[cfg(windows)]
struct RawModeGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
    saved_mode: u32,
}

#[cfg(windows)]
impl RawModeGuard {
    fn enter() -> std::io::Result<Self> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
            SetConsoleMode,
        };
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            let mut saved_mode = 0u32;
            if GetConsoleMode(handle, &mut saved_mode) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let raw = (saved_mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            if SetConsoleMode(handle, raw) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { handle, saved_mode })
        }
    }
}

#[cfg(windows)]
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleMode;
        unsafe {
            let _ = SetConsoleMode(self.handle, self.saved_mode);
        }
    }
}
