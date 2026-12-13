//! Windows status queries (services, processes) and the autostart task.

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_STATUS,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

pub const TASK_NAME: &str = "Trueglow";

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
pub fn task_installed() -> bool {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    match std::fs::metadata(format!(r"{windir}\System32\Tasks\{TASK_NAME}")) {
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

/// Task as SYSTEM with high priority: at boot, at every logon and after wake from sleep.
fn task_xml(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Trueglow sets memory, motherboard and graphics card colors via the OpenRGB service.</Description></RegistrationInfo>
  <Triggers>
    <BootTrigger><Enabled>true</Enabled></BootTrigger>
    <LogonTrigger><Enabled>true</Enabled></LogonTrigger>
    <EventTrigger>
      <Enabled>true</Enabled>
      <Subscription>&lt;QueryList&gt;&lt;Query Id="0" Path="System"&gt;&lt;Select Path="System"&gt;*[System[Provider[@Name='Microsoft-Windows-Power-Troubleshooter'] and EventID=1]]&lt;/Select&gt;&lt;/Query&gt;&lt;/QueryList&gt;</Subscription>
    </EventTrigger>
  </Triggers>
  <Principals><Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>StopExisting</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT10M</ExecutionTimeLimit>
    <Priority>1</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{}"</Command><Arguments>--apply</Arguments></Exec></Actions>
</Task>
"#,
        xml_escape(exe)
    )
}

pub fn install_task() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let xml_path = std::env::temp_dir().join("trueglow-task.xml");
    // schtasks wants the XML as UTF-16 LE with BOM.
    let bytes: Vec<u8> = std::iter::once(0xFEFFu16)
        .chain(task_xml(&exe.to_string_lossy()).encode_utf16())
        .flat_map(|c| c.to_le_bytes())
        .collect();
    std::fs::write(&xml_path, bytes).map_err(|e| e.to_string())?;
    // Also removes the task of the app's old name (FixRGB), in the same UAC prompt.
    let ok = run_elevated(
        "cmd.exe",
        &format!(
            "/c \"schtasks /Delete /F /TN FixRGB >nul 2>&1 & schtasks /Create /F /TN {TASK_NAME} /XML \"{}\"\"",
            xml_path.display()
        ),
    );
    let _ = std::fs::remove_file(&xml_path);
    ok.then_some(()).ok_or_else(|| "Task not created (UAC declined?)".into())
}

pub fn remove_task() -> Result<(), String> {
    run_elevated("schtasks.exe", &format!("/Delete /F /TN {TASK_NAME}"))
        .then_some(())
        .ok_or_else(|| "Task not removed (UAC declined?)".into())
}
