// SPDX-License-Identifier: MPL-2.0
// Research gate only. Does not wire an unchecked process launcher into Sky.
#![cfg(windows)]
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
type H = *mut c_void;
#[repr(C)]
struct Sa {
    len: u32,
    descriptor: H,
    inherit: i32,
}
#[repr(C)]
struct Startup {
    size: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    xsize: u32,
    ysize: u32,
    xcount: u32,
    ycount: u32,
    fill: u32,
    flags: u32,
    show: u16,
    reserved_len: u16,
    reserved2: *mut u8,
    input: H,
    output: H,
    error: H,
}
#[repr(C)]
struct StartupEx {
    startup: Startup,
    attrs: H,
}
#[repr(C)]
struct Process {
    process: H,
    thread: H,
    pid: u32,
    tid: u32,
}
#[repr(C)]
struct Capabilities {
    sid: H,
    capabilities: H,
    count: u32,
    reserved: u32,
}
#[repr(C)]
struct BasicLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    min_ws: usize,
    max_ws: usize,
    active: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
}
#[repr(C)]
struct IoCounters {
    read_ops: u64,
    write_ops: u64,
    other_ops: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}
#[repr(C)]
struct Limits {
    basic: BasicLimits,
    io: IoCounters,
    process_mem: usize,
    job_mem: usize,
    peak_process: usize,
    peak_job: usize,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> H;
    fn InitializeProcThreadAttributeList(list: H, count: u32, flags: u32, len: *mut usize) -> i32;
    fn UpdateProcThreadAttribute(
        list: H,
        flags: u32,
        attribute: usize,
        value: H,
        size: usize,
        old: H,
        returned: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: H);
    fn CreateProcessW(
        app: *const u16,
        args: *mut u16,
        process_sa: *const Sa,
        thread_sa: *const Sa,
        inherit: i32,
        flags: u32,
        environment: H,
        cwd: *const u16,
        start: *mut StartupEx,
        process: *mut Process,
    ) -> i32;
    fn CreatePipe(read: *mut H, write: *mut H, sa: *const Sa, size: u32) -> i32;
    fn SetHandleInformation(handle: H, mask: u32, flags: u32) -> i32;
    fn CreateJobObjectW(sa: *const Sa, name: *const u16) -> H;
    fn SetInformationJobObject(job: H, class: u32, info: H, len: u32) -> i32;
    fn AssignProcessToJobObject(job: H, process: H) -> i32;
    fn ResumeThread(thread: H) -> u32;
    fn WaitForSingleObject(handle: H, ms: u32) -> u32;
    fn GetExitCodeProcess(process: H, code: *mut u32) -> i32;
    fn TerminateProcess(process: H, code: u32) -> i32;
    fn LocalFree(memory: H) -> H;
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: H, access: u32, token: *mut H) -> i32;
    fn GetTokenInformation(token: H, class: u32, buffer: H, len: u32, needed: *mut u32) -> i32;
    fn ConvertSidToStringSidW(sid: H, string: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut H,
        len: *mut u32,
    ) -> i32;
    fn SetFileSecurityW(path: *const u16, flags: u32, descriptor: H) -> i32;
    fn FreeSid(sid: H) -> H;
}
#[link(name = "userenv")]
unsafe extern "system" {
    fn DeriveAppContainerSidFromAppContainerName(name: *const u16, sid: *mut H) -> i32;
}
fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn err() -> String {
    std::io::Error::last_os_error().to_string()
}
fn check(result: i32, operation: &str) {
    assert_ne!(result, 0, "{operation}: {}", err());
}
fn sid_string(sid: H) -> String {
    let mut raw = null_mut();
    check(
        unsafe { ConvertSidToStringSidW(sid, &mut raw) },
        "SID conversion",
    );
    let mut len = 0;
    unsafe {
        while *raw.add(len) != 0 {
            len += 1;
        }
    }
    let result = String::from_utf16(unsafe { std::slice::from_raw_parts(raw, len) }).unwrap();
    unsafe {
        LocalFree(raw.cast());
    }
    result
}
fn token() -> File {
    let mut raw = null_mut();
    check(
        unsafe { OpenProcessToken(GetCurrentProcess(), 8, &mut raw) },
        "token open",
    );
    unsafe { File::from_raw_handle(raw) }
}
fn token_data(class: u32) -> Vec<usize> {
    let t = token();
    let mut len = 0;
    unsafe {
        GetTokenInformation(t.as_raw_handle(), class, null_mut(), 0, &mut len);
    }
    assert!((4..16384).contains(&len));
    let mut data = vec![0usize; (len as usize).div_ceil(std::mem::size_of::<usize>())];
    check(
        unsafe {
            GetTokenInformation(
                t.as_raw_handle(),
                class,
                data.as_mut_ptr().cast(),
                len,
                &mut len,
            )
        },
        "token query",
    );
    data
}
fn current_sid() -> String {
    let data = token_data(1);
    sid_string(unsafe { *data.as_ptr().cast::<H>() })
}
fn set_acl(path: &Path, owner: &str, container: Option<&str>, write: bool) {
    let extra = container.map_or(String::new(), |sid| {
        format!("(A;OICI;{};;;{sid})", if write { "FA" } else { "GRGX" })
    });
    let sddl = w(&format!(
        "D:P(A;OICI;FA;;;{owner}){extra}S:(ML;OICI;NW;;;LW)"
    ));
    let mut sd = null_mut();
    check(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                null_mut(),
            )
        },
        "SDDL",
    );
    let ok = unsafe { SetFileSecurityW(w(path.to_str().unwrap()).as_ptr(), 4 | 16, sd) };
    unsafe {
        LocalFree(sd);
    }
    check(ok, "owned fixture ACL");
}

// This child touches only synthetic markers in the new owned test directory.
#[test]
fn appcontainer_child() {
    if std::env::var("SKY_APPCONTAINER_CHILD").as_deref() != Ok("1") {
        return;
    }
    let root = PathBuf::from(std::env::var("SKY_APPCONTAINER_ROOT").unwrap());
    let expected = std::env::var("SKY_APPCONTAINER_SID").unwrap();
    let is_container = token_data(29);
    assert_eq!(is_container[0] & 0xffff_ffff, 1, "not AppContainer");
    let sid = token_data(31);
    assert_eq!(sid_string(unsafe { *sid.as_ptr().cast::<H>() }), expected);
    assert_eq!(
        fs::read(root.join("workspace/input.txt")).unwrap(),
        b"WORKSPACE_ALLOWED"
    );
    fs::write(
        root.join("workspace/output.txt"),
        b"WRITTEN_INSIDE_CONTAINER",
    )
    .unwrap();
    assert!(
        fs::read(root.join("control/canary.txt")).is_err(),
        "outside read escaped"
    );
    assert!(
        fs::write(root.join("control/forbidden.txt"), b"ESCAPE").is_err(),
        "outside write escaped"
    );
    let port = std::env::var("SKY_APPCONTAINER_PORT").unwrap();
    assert!(
        std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{port}").parse().unwrap(),
            std::time::Duration::from_secs(2)
        )
        .is_err(),
        "loopback network escaped"
    );
    // No process can escape a one-active-process Job. The application path is
    // a copy inside the new owned fixture; no installed binary ACL is changed.
    assert!(
        std::process::Command::new(root.join("runtime/child.exe"))
            .arg("--list")
            .spawn()
            .is_err(),
        "child process escaped job"
    );
    println!("APPCONTAINER_CUSTODY_AND_IO_OK");
}

#[test]
#[ignore = "Experimental native AppContainer backend; not used by Docker-based beta; requires separate host qualification"]
fn ephemeral_appcontainer_has_real_filesystem_and_job_isolation() {
    let base = PathBuf::from(
        std::env::var_os("SKY_WINDOWS_NATIVE_TEST_ROOT").expect("owned fixture root required"),
    );
    let root = base.join(format!("isolation-{}", std::process::id()));
    assert!(!root.exists(), "fresh isolated trial required");
    fs::create_dir_all(root.join("runtime")).unwrap();
    fs::create_dir(root.join("workspace")).unwrap();
    fs::create_dir(root.join("control")).unwrap();
    fs::write(root.join("workspace/input.txt"), b"WORKSPACE_ALLOWED").unwrap();
    fs::write(root.join("control/canary.txt"), b"PRIVATE_OUTSIDE_CANARY").unwrap();
    let exe = root.join("runtime/child.exe");
    fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let name = w(&format!(
        "Sky.Research.v351.Ephemeral.{}",
        std::process::id()
    ));
    let mut sid = null_mut();
    let hr = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
    assert!(hr >= 0, "derive ephemeral SID HRESULT={hr:x}");
    let sid_text = sid_string(sid);
    let owner = current_sid();
    // Only the brand-new fixture receives these explicit grants/low labels.
    set_acl(&root, &owner, Some(&sid_text), false);
    set_acl(&root.join("runtime"), &owner, Some(&sid_text), false);
    set_acl(&exe, &owner, Some(&sid_text), false);
    set_acl(&root.join("workspace"), &owner, Some(&sid_text), true);
    set_acl(
        &root.join("workspace/input.txt"),
        &owner,
        Some(&sid_text),
        true,
    );
    set_acl(&root.join("control"), &owner, None, false);
    set_acl(&root.join("control/canary.txt"), &owner, None, false);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut env = Vec::<u16>::new();
    for (key, value) in [
        ("SKY_APPCONTAINER_CHILD", "1".into()),
        ("SKY_APPCONTAINER_ROOT", root.to_str().unwrap().into()),
        ("SKY_APPCONTAINER_SID", sid_text.clone()),
        ("SKY_APPCONTAINER_PORT", port.to_string()),
        ("SystemRoot", "C:\\Windows".into()),
        ("WINDIR", "C:\\Windows".into()),
        ("TEMP", root.join("workspace").to_str().unwrap().into()),
        ("TMP", root.join("workspace").to_str().unwrap().into()),
    ] {
        env.extend(w(&format!("{key}={value}")));
    }
    env.push(0);
    let mut pipe_read = null_mut();
    let mut pipe_write = null_mut();
    let sa = Sa {
        len: std::mem::size_of::<Sa>() as u32,
        descriptor: null_mut(),
        inherit: 1,
    };
    check(
        unsafe { CreatePipe(&mut pipe_read, &mut pipe_write, &sa, 0) },
        "pipe create",
    );
    let mut reader = unsafe { File::from_raw_handle(pipe_read) };
    let writer = unsafe { File::from_raw_handle(pipe_write) };
    check(
        unsafe { SetHandleInformation(reader.as_raw_handle(), 1, 0) },
        "pipe inheritance",
    );
    let mut bytes = 0;
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
    }
    let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
    let attrs = storage.as_mut_ptr().cast();
    check(
        unsafe { InitializeProcThreadAttributeList(attrs, 2, 0, &mut bytes) },
        "attributes init",
    );
    let mut caps = Capabilities {
        sid,
        capabilities: null_mut(),
        count: 0,
        reserved: 0,
    };
    check(
        unsafe {
            UpdateProcThreadAttribute(
                attrs,
                0,
                0x20009,
                (&mut caps as *mut Capabilities).cast(),
                std::mem::size_of::<Capabilities>(),
                null_mut(),
                null_mut(),
            )
        },
        "AppContainer attributes",
    );
    let mut handles = [writer.as_raw_handle()];
    check(
        unsafe {
            UpdateProcThreadAttribute(
                attrs,
                0,
                0x20002,
                handles.as_mut_ptr().cast(),
                std::mem::size_of_val(&handles),
                null_mut(),
                null_mut(),
            )
        },
        "explicit inherited handles",
    );
    let mut start: StartupEx = unsafe { std::mem::zeroed() };
    start.startup.size = std::mem::size_of::<StartupEx>() as u32;
    start.startup.flags = 0x100;
    start.startup.output = writer.as_raw_handle();
    start.startup.error = writer.as_raw_handle();
    start.attrs = attrs;
    let mut limits: Limits = unsafe { std::mem::zeroed() };
    limits.basic.flags = 0x2000 | 8 | 0x100;
    limits.basic.active = 1;
    limits.process_mem = 256 * 1024 * 1024;
    let job_raw = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!job_raw.is_null(), "job create: {}", err());
    let job = unsafe { File::from_raw_handle(job_raw) };
    check(
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                9,
                (&mut limits as *mut Limits).cast(),
                std::mem::size_of::<Limits>() as u32,
            )
        },
        "job limits",
    );
    let mut process: Process = unsafe { std::mem::zeroed() };
    let mut args = w(&format!(
        "\"{}\" --exact appcontainer_child --nocapture",
        exe.display()
    ));
    let created = unsafe {
        CreateProcessW(
            w(exe.to_str().unwrap()).as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            1,
            0x0008_0000 | 0x4 | 0x400 | 0x0800_0000,
            env.as_mut_ptr().cast(),
            w(root.join("workspace").to_str().unwrap()).as_ptr(),
            &mut start,
            &mut process,
        )
    };
    let creation_error = err();
    if created == 0 {
        // Distinguish a broken executable/fixture from absence of a usable
        // profile-free lowbox launch. This control uses a Windows-owned binary
        // with its existing ACL, then terminates it while still suspended.
        let plain = std::process::Command::new(&exe)
            .arg("--list")
            .output()
            .unwrap();
        let mut control: Process = unsafe { std::mem::zeroed() };
        let mut control_args = w("C:\\Windows\\System32\\whoami.exe");
        let system_created = unsafe {
            CreateProcessW(
                w("C:\\Windows\\System32\\whoami.exe").as_ptr(),
                control_args.as_mut_ptr(),
                null(),
                null(),
                1,
                0x0008_0000 | 0x4 | 0x400 | 0x0800_0000,
                env.as_mut_ptr().cast(),
                w("C:\\Windows\\System32").as_ptr(),
                &mut start,
                &mut control,
            )
        };
        let system_error = err();
        if system_created != 0 {
            unsafe {
                TerminateProcess(control.process, 123);
            }
            drop(unsafe { File::from_raw_handle(control.thread) });
            drop(unsafe { File::from_raw_handle(control.process) });
        }
        unsafe {
            DeleteProcThreadAttributeList(attrs);
            FreeSid(sid);
        }
        panic!(
            "EPHEMERAL_APPCONTAINER_CREATE_FAILED: {creation_error}; normal_fixture_exe_success={}; system_exe_create={system_created}; system_error={system_error}",
            plain.status.success()
        );
    }
    unsafe {
        DeleteProcThreadAttributeList(attrs);
        FreeSid(sid);
    }
    let proc = unsafe { File::from_raw_handle(process.process) };
    let thread = unsafe { File::from_raw_handle(process.thread) };
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), proc.as_raw_handle()) } == 0 {
        unsafe {
            TerminateProcess(proc.as_raw_handle(), 122);
        };
        panic!("job assignment failed: {}", err());
    }
    assert_ne!(
        unsafe { ResumeThread(thread.as_raw_handle()) },
        u32::MAX,
        "resume: {}",
        err()
    );
    drop(thread);
    drop(writer);
    let waited = unsafe { WaitForSingleObject(proc.as_raw_handle(), 15000) };
    if waited != 0 {
        drop(job);
        panic!("AppContainer child timed out: {waited}");
    }
    let mut exit = 999;
    check(
        unsafe { GetExitCodeProcess(proc.as_raw_handle(), &mut exit) },
        "child exit",
    );
    drop(job);
    let mut output = String::new();
    reader.take(32768).read_to_string(&mut output).unwrap();
    assert_eq!(exit, 0, "AppContainer child exit={exit:x}, output={output}");
    assert!(
        output.contains("APPCONTAINER_CUSTODY_AND_IO_OK"),
        "{output}"
    );
    assert_eq!(
        fs::read(root.join("workspace/output.txt")).unwrap(),
        b"WRITTEN_INSIDE_CONTAINER"
    );
    assert_eq!(
        fs::read(root.join("control/canary.txt")).unwrap(),
        b"PRIVATE_OUTSIDE_CANARY"
    );
    assert!(!root.join("control/forbidden.txt").exists());
    println!(
        "Native Windows AppContainer SID without profile creation; read/write/job/network gates passed; {output}"
    );
}
