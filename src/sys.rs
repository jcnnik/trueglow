//! Windows status queries (services, processes) and the scheduled tasks.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_SESSIONSTATE_UNLOCK,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_STATUS,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetExitCodeProcess, OpenEventW, WaitForSingleObject, INFINITE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// The scheduled tasks Trueglow can install.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Task {
    /// Applies the colors at boot, at logon and after wake (`--apply`).
    Autostart,
    /// Turns the LEDs off when a shutdown or restart begins (`--off`).
    LightsOff,
    /// Turns the LEDs off while the PC is locked (`--locked`).
    Locked,
}

impl Task {
    fn name(self) -> &'static str {
        match self {
            Task::Autostart => "Trueglow",
            Task::LightsOff => "TrueglowOff",
            Task::Locked => "TrueglowLocked",
        }
    }
}

/// Why the LEDs have to stay off. Each reason is a named event that exists while its run is active.
/// All tasks run as SYSTEM in session 0, so they share the names.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dark {
    Shutdown,
    Locked,
}

impl Dark {
    fn event(self) -> Vec<u16> {
        wide(match self {
            Dark::Shutdown => "Global\\TrueglowLightsOff",
            Dark::Locked => "Global\\TrueglowLocked",
        })
    }

    /// Tells other Trueglow runs that the LEDs have to stay off, for as long as the returned guard lives.
    pub fn announce(self) -> OffGuard {
        unsafe { OffGuard(CreateEventW(std::ptr::null(), 1, 1, self.event().as_ptr())) }
    }

    /// Whether a run is keeping the LEDs off for this reason right now.
    pub fn active(self) -> bool {
        unsafe {
            let h = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, self.event().as_ptr());
            if !h.is_null() {
                CloseHandle(h);
            }
            !h.is_null()
        }
    }
}

/// True once someone is using the PC: the session on the screen has a user and is not locked.
/// Anything unclear (sign-in screen, switching users) counts as not unlocked yet.
pub fn unlocked() -> bool {
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        let (mut buf, mut len) = (std::ptr::null_mut(), 0);
        if session == u32::MAX || WTSQuerySessionInformationW(std::ptr::null_mut(), session, WTSSessionInfoEx, &mut buf, &mut len) == 0 {
            return false;
        }
        let info = &*(buf as *const WTSINFOEXW);
        let flags = if info.Level == 1 { info.Data.WTSInfoExLevel1.SessionFlags } else { -1 };
        WTSFreeMemory(buf as _);
        flags == WTS_SESSIONSTATE_UNLOCK as i32
    }
}

pub struct OffGuard(HANDLE);

impl Drop for OffGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Running,
    Stopped,
    Missing,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn service(name: &str) -> State {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return State::Missing;
        }
        let svc = OpenServiceW(scm, wide(name).as_ptr(), SERVICE_QUERY_STATUS);
        let state = if svc.is_null() {
            State::Missing
        } else {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            let ok = QueryServiceStatus(svc, &mut st) != 0;
            CloseServiceHandle(svc);
            if ok && st.dwCurrentState == SERVICE_RUNNING { State::Running } else { State::Stopped }
        };
        CloseServiceHandle(scm);
        state
    }
}

/// Lowercased exe names of all running processes.
pub fn processes() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

/// A SYSTEM task is not readable by a normal user (schtasks /Query says "Access is denied"),
/// so check its file: access denied means it exists, not found means it does not.
pub fn task_installed(task: Task) -> bool {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    match std::fs::metadata(format!(r"{windir}\System32\Tasks\{}", task.name())) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Runs a program elevated (UAC prompt) and waits for it. Returns true on exit code 0.
fn run_elevated(program: &str, args: &str) -> bool {
    unsafe {
        let (verb, file, params) = (wide("runas"), wide(program), wide(args));
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return false; // UAC declined
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        code == 0
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// An event trigger for one event of the System log.
fn event_trigger(provider: &str, id: u32) -> String {
    format!(
        r#"<EventTrigger>
      <Enabled>true</Enabled>
      <Subscription>&lt;QueryList&gt;&lt;Query Id="0" Path="System"&gt;&lt;Select Path="System"&gt;*[System[Provider[@Name='{provider}'] and EventID={id}]]&lt;/Select&gt;&lt;/Query&gt;&lt;/QueryList&gt;</Subscription>
    </EventTrigger>"#
    )
}

/// Task as SYSTEM with high priority. Autostart: at boot, at every logon and after wake from sleep.
/// Lights off: on User32 event 1074, which Windows logs when a shutdown or restart begins, before it ends any program.
fn task_xml(task: Task, exe: &str) -> String {
    let (description, triggers, instances, arg) = match task {
        Task::Autostart => (
            "Trueglow sets memory, motherboard and graphics card colors via the OpenRGB service.",
            format!(
                "<BootTrigger><Enabled>true</Enabled></BootTrigger>\n    <LogonTrigger><Enabled>true</Enabled></LogonTrigger>\n    {}",
                event_trigger("Microsoft-Windows-Power-Troubleshooter", 1)
            ),
            "StopExisting",
            "--apply",
        ),
        Task::LightsOff => (
            "Trueglow turns memory, motherboard and graphics card LEDs off when Windows shuts down.",
            event_trigger("User32", 1074),
            "IgnoreNew",
            "--off",
        ),
        Task::Locked => (
            "Trueglow keeps memory, motherboard and graphics card LEDs off while the PC is locked.",
            "<SessionStateChangeTrigger><Enabled>true</Enabled><StateChange>SessionLock</StateChange></SessionStateChangeTrigger>".into(),
            "IgnoreNew",
            "--locked",
        ),
    };
    let limit = if task == Task::Locked { "PT0S" } else { "PT10M" }; // a PC can stay locked for days
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>{description}</Description></RegistrationInfo>
  <Triggers>
    {triggers}
  </Triggers>
  <Principals><Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>{instances}</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>{limit}</ExecutionTimeLimit>
    <Priority>1</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{}"</Command><Arguments>{arg}</Arguments></Exec></Actions>
</Task>
"#,
        xml_escape(exe)
    )
}

pub fn install_task(task: Task) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml_path = std::env::temp_dir().join("trueglow-task.xml");
    // schtasks wants the XML as UTF-16 LE with BOM.
    let bytes: Vec<u8> = std::iter::once(0xFEFFu16)
        .chain(task_xml(task, &exe.to_string_lossy()).encode_utf16())
        .flat_map(|c| c.to_le_bytes())
        .collect();
    std::fs::write(&xml_path, bytes).map_err(|e| e.to_string())?;
    // Also removes the task of the app's old name (FixRGB), in the same UAC prompt.
    let ok = run_elevated(
        "cmd.exe",
        &format!(
            "/c \"schtasks /Delete /F /TN FixRGB >nul 2>&1 & schtasks /Create /F /TN {} /XML \"{}\"\"",
            task.name(),
            xml_path.display()
        ),
    );
    let _ = std::fs::remove_file(&xml_path);
    ok.then_some(()).ok_or_else(|| "Task not created (UAC declined?)".into())
}

pub fn remove_task(task: Task) -> Result<(), String> {
    run_elevated("schtasks.exe", &format!("/Delete /F /TN {}", task.name()))
        .then_some(())
        .ok_or_else(|| "Task not removed (UAC declined?)".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_xml_per_task() {
        let auto = task_xml(Task::Autostart, r"E:\R&D\Trueglow.exe");
        assert!(auto.contains("<BootTrigger>") && auto.contains("<LogonTrigger>") && auto.contains("Power-Troubleshooter"));
        assert!(auto.contains(r#"<Command>"E:\R&amp;D\Trueglow.exe"</Command><Arguments>--apply</Arguments>"#));
        let off = task_xml(Task::LightsOff, r"E:\Trueglow.exe");
        assert!(off.contains("@Name='User32'] and EventID=1074") && off.contains("<Arguments>--off</Arguments>"));
        let locked = task_xml(Task::Locked, r"E:\Trueglow.exe");
        assert!(locked.contains("<StateChange>SessionLock<") && locked.contains("<Arguments>--locked</Arguments>"));
        assert!(locked.contains("<ExecutionTimeLimit>PT0S<"), "a PC can stay locked for days");
        assert!(!off.contains("<BootTrigger>") && !off.contains("<LogonTrigger>"));
    }

    #[test]
    fn lights_off_is_announced_until_dropped() {
        assert!(!Dark::Shutdown.active());
        let guard = Dark::Shutdown.announce();
        assert!(Dark::Shutdown.active() && !Dark::Locked.active());
        drop(guard);
        assert!(!Dark::Shutdown.active());
    }
}
