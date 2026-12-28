//! Windows status queries (services, processes), the scheduled tasks and the Start menu shortcut.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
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
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Programs, SHGetKnownFolderPath, ShellExecuteExW, ShellLink, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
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
/// All tasks run as LOCAL SERVICE in session 0, so they share the names.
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

/// A task of a service account is not readable by a normal user (schtasks /Query says "Access is denied"),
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

/// Task with high priority that runs as LOCAL SERVICE with a single harmless privilege. Trueglow only talks to a local
/// port, so SYSTEM would be needless power: anyone able to replace the exe in its writable folder would get it too.
/// Autostart: at boot, at every logon and after wake from sleep.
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
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>{description}</Description></RegistrationInfo>
  <Triggers>
    {triggers}
  </Triggers>
  <Principals><Principal id="Author"><UserId>S-1-5-19</UserId><RunLevel>LeastPrivilege</RunLevel>
    <RequiredPrivileges><Privilege>SeChangeNotifyPrivilege</Privilege></RequiredPrivileges></Principal></Principals>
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

/// The task as a file for schtasks, which wants UTF-16 LE with BOM.
fn task_file(task: Task, exe: &str) -> Vec<u8> {
    std::iter::once(0xFEFFu16).chain(task_xml(task, exe).encode_utf16()).flat_map(|c| c.to_le_bytes()).collect()
}

pub fn install_task(task: Task) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml_path = std::env::temp_dir().join("trueglow-task.xml");
    std::fs::write(&xml_path, task_file(task, &exe.to_string_lossy())).map_err(|e| e.to_string())?;
    let ok = run_elevated("schtasks.exe", &format!("/Create /F /TN {} /XML \"{}\"", task.name(), xml_path.display()));
    let _ = std::fs::remove_file(&xml_path);
    ok.then_some(()).ok_or_else(|| "Task not created (UAC declined?)".into())
}

pub fn remove_task(task: Task) -> Result<(), String> {
    run_elevated("schtasks.exe", &format!("/Delete /F /TN {}", task.name()))
        .then_some(())
        .ok_or_else(|| "Task not removed (UAC declined?)".into())
}

/// Trueglow's shortcut in the Start menu of the current user, whether it exists or not.
pub fn start_menu_link() -> Option<PathBuf> {
    unsafe {
        let mut dir = std::ptr::null_mut();
        let ok = SHGetKnownFolderPath(&FOLDERID_Programs, 0, std::ptr::null_mut(), &mut dir) >= 0;
        let path = ok.then(|| {
            let len = (0..).take_while(|&i| *dir.add(i) != 0).count();
            PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(dir, len))).join("Trueglow.lnk")
        });
        CoTaskMemFree(dir as _);
        path
    }
}

/// Adds Trueglow to the Start menu or removes it. Only touches the user's own folder, so no UAC prompt.
pub fn set_start_menu(on: bool) -> Result<(), String> {
    let link = start_menu_link().ok_or("Start menu folder not found")?;
    if on {
        create_shortcut(&link, &std::env::current_exe().map_err(|e| e.to_string())?)
    } else {
        std::fs::remove_file(link).map_err(|e| e.to_string())
    }
}

/// Writes a .lnk file through the shell's own COM object. windows-sys has no COM interfaces, so the methods are
/// called by their vtable index. PowerShell could do it too, but an exe that starts it hidden looks like malware.
fn create_shortcut(link: &Path, exe: &Path) -> Result<(), String> {
    const SHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
    type Obj = *mut c_void;
    type Query = unsafe extern "system" fn(Obj, *const GUID, *mut Obj) -> HRESULT;
    type Release = unsafe extern "system" fn(Obj) -> u32;
    type SetText = unsafe extern "system" fn(Obj, *const u16) -> HRESULT;
    type Save = unsafe extern "system" fn(Obj, *const u16, i32) -> HRESULT;
    /// `F` must be the signature of the method at `index`.
    unsafe fn method<F>(obj: Obj, index: usize) -> F {
        std::mem::transmute_copy(&*(*(obj as *const *const Obj)).add(index))
    }
    let check = |hr: HRESULT| if hr < 0 { Err(format!("Windows error {hr:#010X}")) } else { Ok(()) };

    let (link, folder, exe) = (
        wide(&link.to_string_lossy()),
        wide(&exe.parent().unwrap_or(exe).to_string_lossy()),
        wide(&exe.to_string_lossy()),
    );
    unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let mut shell: Obj = std::ptr::null_mut();
        let mut result = check(CoCreateInstance(&ShellLink, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &SHELL_LINK_W, &mut shell));
        if result.is_ok() {
            let mut file: Obj = std::ptr::null_mut();
            result = check(method::<SetText>(shell, 20)(shell, exe.as_ptr())) // SetPath
                .and_then(|_| check(method::<SetText>(shell, 9)(shell, folder.as_ptr()))) // SetWorkingDirectory
                .and_then(|_| check(method::<Query>(shell, 0)(shell, &PERSIST_FILE, &mut file)));
            if result.is_ok() {
                result = check(method::<Save>(file, 6)(file, link.as_ptr(), 1));
                method::<Release>(file, 2)(file);
            }
            method::<Release>(shell, 2)(shell);
        }
        if com {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_points_to_the_exe() {
        let exe = std::env::current_exe().unwrap();
        let link = exe.with_file_name("shortcut-test.lnk");
        create_shortcut(&link, &exe).unwrap();
        create_shortcut(&link, &exe).unwrap(); // replaces an old one
        let bytes = std::fs::read(&link).unwrap();
        std::fs::remove_file(&link).unwrap();
        let target: Vec<u8> = exe.file_name().unwrap().to_string_lossy().encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert!(bytes.windows(target.len()).any(|w| w == target));
        assert!(create_shortcut(&exe.with_file_name("missing-folder").join("x.lnk"), &exe).is_err());
        assert!(start_menu_link().unwrap().parent().unwrap().is_dir());
    }

    #[test]
    fn task_xml_per_task() {
        let auto = task_xml(Task::Autostart, r"E:\R&D\Trueglow.exe");
        assert!(auto.contains("<BootTrigger>") && auto.contains("<LogonTrigger>") && auto.contains("Power-Troubleshooter"));
        assert!(auto.contains(r#"<Command>"E:\R&amp;D\Trueglow.exe"</Command><Arguments>--apply</Arguments>"#));
        assert!(auto.contains("S-1-5-19") && auto.contains("LeastPrivilege"), "never SYSTEM: the exe folder is writable");
        let off = task_xml(Task::LightsOff, r"E:\Trueglow.exe");
        assert!(off.contains("@Name='User32'] and EventID=1074") && off.contains("<Arguments>--off</Arguments>"));
        let locked = task_xml(Task::Locked, r"E:\Trueglow.exe");
        assert!(locked.contains("<StateChange>SessionLock<") && locked.contains("<Arguments>--locked</Arguments>"));
        assert!(locked.contains("<ExecutionTimeLimit>PT0S<"), "a PC can stay locked for days");
        assert!(!off.contains("<BootTrigger>") && !off.contains("<LogonTrigger>"));
    }

    /// Writes the tasks to `target` for trying them out with schtasks: set TASK_EXE to the exe they should start.
    #[test]
    #[ignore]
    fn write_task_files() {
        let exe = std::env::var("TASK_EXE").unwrap();
        for task in [Task::Autostart, Task::LightsOff, Task::Locked] {
            std::fs::write(format!("target/{}.xml", task.name()), task_file(task, &exe)).unwrap();
        }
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
