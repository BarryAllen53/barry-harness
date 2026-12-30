use std::{
    ffi::{OsStr, c_void},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_SUCCESS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree,
            SetHandleInformation,
        },
        Security::{
            ACL,
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW,
                ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
                EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SDDL_REVISION_1,
                SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
                TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
            },
            CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
            GetSecurityDescriptorSacl, GetTokenInformation, LABEL_SECURITY_INFORMATION, LUA_TOKEN,
            NO_INHERITANCE, OBJECT_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            SID_AND_ATTRIBUTES, SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetTokenInformation,
            TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_GROUPS,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenGroups, TokenIntegrityLevel, WRITE_RESTRICTED,
        },
        Storage::FileSystem::{
            DELETE, FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        },
        System::{
            Console::{
                AttachConsole, GetConsoleCP, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
                STD_OUTPUT_HANDLE,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            SystemServices::{SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID},
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
                CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, INFINITE,
                OpenProcessToken, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
                STARTUPINFOW, TerminateProcess, WaitForSingleObject,
            },
        },
    },
    core::{BOOL, PCWSTR, PWSTR},
};

use crate::Plan;

const CONSOLE_TRIES: usize = 300;
const EVERYONE: &str = "S-1-1-0";
const LOW_INTEGRITY: &str = "S-1-16-4096";
const SHARED: &str = "barry-harness shared folders";

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn failed(what: &str, error: impl std::fmt::Display) -> String {
    format!("{what}: {error}")
}

fn sid_text(name: &str) -> String {
    let digest = Sha256::digest(name.to_lowercase().as_bytes());
    let part = |index: usize| {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&digest[index * 4..index * 4 + 4]);
        u32::from_be_bytes(bytes)
    };
    format!("S-1-5-21-{}-{}-{}-{}", part(0), part(1), part(2), part(3))
}

fn sid(text: &str) -> Result<Local, String> {
    let mut sid = PSID::default();
    unsafe { ConvertStringSidToSidW(PCWSTR(wide(OsStr::new(text)).as_ptr()), &raw mut sid) }
        .map_err(|error| failed("a sandbox identity could not be made", error))?;
    Ok(Local(sid.0))
}

fn allow(folder: &Path, identity: &str) -> Result<(), String> {
    let name = wide(folder.as_os_str());
    let name = PCWSTR(name.as_ptr());
    let what = format!("{} could not be opened to the sandbox", folder.display());
    let mut current: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&raw mut current),
            None,
            &raw mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(failed(&what, status.to_hresult().message()));
    }
    let _descriptor = Local(descriptor.0);
    if described(descriptor, DACL_SECURITY_INFORMATION)?
        .split('(')
        .any(|entry| entry.contains(identity))
    {
        return Ok(());
    }
    let owner = sid(identity)?;
    let write = FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD;
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: (write | FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: if folder.is_dir() {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            NO_INHERITANCE
        },
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: PWSTR(owner.0.cast()),
            ..TRUSTEE_W::default()
        },
    };
    let mut fresh: *mut ACL = std::ptr::null_mut();
    let status = unsafe { SetEntriesInAclW(Some(&[access]), Some(current), &raw mut fresh) };
    if status != ERROR_SUCCESS {
        return Err(failed(&what, status.to_hresult().message()));
    }
    let fresh = Local(fresh.cast());
    let status = unsafe {
        SetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(fresh.0.cast()),
            None,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(failed(&what, status.to_hresult().message()))
    }
}

fn lower(folder: &Path) -> Result<(), String> {
    let what = format!("{} could not be opened to the sandbox", folder.display());
    let name = wide(folder.as_os_str());
    let name = PCWSTR(name.as_ptr());
    let mut current = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &raw mut current,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(failed(&what, status.to_hresult().message()));
    }
    let _current = Local(current.0);
    if described(current, LABEL_SECURITY_INFORMATION)?.contains(";;;LW)") {
        return Ok(());
    }
    let label = if folder.is_dir() {
        "S:(ML;OICI;NW;;;LW)"
    } else {
        "S:(ML;;NW;;;LW)"
    };
    let label = wide(OsStr::new(label));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(label.as_ptr()),
            SDDL_REVISION_1,
            &raw mut descriptor,
            None,
        )
    }
    .map_err(|error| failed(&what, error))?;
    let _descriptor = Local(descriptor.0);
    let mut present = BOOL::default();
    let mut defaulted = BOOL::default();
    let mut list: *mut ACL = std::ptr::null_mut();
    unsafe {
        GetSecurityDescriptorSacl(
            descriptor,
            &raw mut present,
            &raw mut list,
            &raw mut defaulted,
        )
    }
    .map_err(|error| failed(&what, error))?;
    let status = unsafe {
        SetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            Some(list),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(failed(&what, status.to_hresult().message()))
    }
}

fn low_integrity(token: HANDLE) -> Result<(), String> {
    let level = sid(LOW_INTEGRITY)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: PSID(level.0),
            Attributes: SE_GROUP_INTEGRITY.cast_unsigned(),
        },
    };
    unsafe {
        SetTokenInformation(
            token,
            TokenIntegrityLevel,
            (&raw const label).cast(),
            u32::try_from(size_of_val(&label)).unwrap_or_default(),
        )
    }
    .map_err(|error| failed("the restricted identity could not be lowered", error))
}

fn described(
    descriptor: PSECURITY_DESCRIPTOR,
    part: OBJECT_SECURITY_INFORMATION,
) -> Result<String, String> {
    let mut text = PWSTR::null();
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            part,
            &raw mut text,
            None,
        )
    }
    .map_err(|error| failed("the folder permissions could not be read", error))?;
    let _text = Local(text.0.cast());
    unsafe { text.to_string() }.map_err(|error| error.to_string())
}

fn restricted_token(identities: &[String]) -> Result<Owned, String> {
    let what = "the restricted identity could not be made";
    let mut own = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &raw mut own,
        )
    }
    .map_err(|error| failed(what, error))?;
    let own = Owned(own);
    let mut size = 0;
    let _ = unsafe { GetTokenInformation(own.0, TokenGroups, None, 0, &raw mut size) };
    let mut groups = vec![0_u64; (size as usize).div_ceil(8)];
    unsafe {
        GetTokenInformation(
            own.0,
            TokenGroups,
            Some(groups.as_mut_ptr().cast()),
            size,
            &raw mut size,
        )
    }
    .map_err(|error| failed(what, error))?;
    let listed = groups.as_ptr().cast::<TOKEN_GROUPS>();
    let listed = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*listed).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*listed).GroupCount as usize,
        )
    };
    let logon = SE_GROUP_LOGON_ID.cast_unsigned();
    let mut allowed: Vec<SID_AND_ATTRIBUTES> = listed
        .iter()
        .filter(|group| group.Attributes & logon == logon)
        .map(|group| SID_AND_ATTRIBUTES {
            Sid: group.Sid,
            Attributes: 0,
        })
        .collect();
    let made = identities
        .iter()
        .map(|identity| sid(identity))
        .collect::<Result<Vec<_>, _>>()?;
    allowed.extend(made.iter().map(|sid| SID_AND_ATTRIBUTES {
        Sid: PSID(sid.0),
        Attributes: 0,
    }));
    let mut token = HANDLE::default();
    unsafe {
        CreateRestrictedToken(
            own.0,
            WRITE_RESTRICTED | DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            None,
            None,
            Some(&allowed),
            &raw mut token,
        )
    }
    .map_err(|error| failed(what, error))?;
    let token = Owned(token);
    low_integrity(token.0)?;
    Ok(token)
}

fn push_argument(line: &mut Vec<u16>, argument: &OsStr) {
    let units: Vec<u16> = argument.encode_wide().collect();
    let plain = !units.is_empty()
        && !units
            .iter()
            .any(|unit| [0x20, 0x09, 0x0A, 0x0B, 0x0D, 0x22].contains(unit));
    if plain {
        line.extend(units);
        return;
    }
    let slash = u16::from(b'\\');
    let quote = u16::from(b'"');
    line.push(quote);
    let mut slashes = 0;
    for unit in units {
        if unit == slash {
            slashes += 1;
            continue;
        }
        let count = if unit == quote {
            slashes * 2 + 1
        } else {
            slashes
        };
        line.extend(std::iter::repeat_n(slash, count));
        slashes = 0;
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(slash, slashes * 2));
    line.push(quote);
}

fn command_line(plan: &Plan) -> Vec<u16> {
    let batch = Path::new(&plan.program)
        .extension()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("cmd") || kind.eq_ignore_ascii_case("bat"));
    let mut line = Vec::new();
    if batch {
        line.extend("cmd.exe /d /c ".encode_utf16());
    }
    push_argument(&mut line, &plan.program);
    for argument in &plan.args {
        line.push(u16::from(b' '));
        push_argument(&mut line, argument);
    }
    line.push(0);
    line
}

fn join_hidden_console() -> Result<(), String> {
    if unsafe { GetConsoleCP() } != 0 {
        return Ok(());
    }
    let what = "a hidden console could not be made";
    let mut holder = Command::new("cmd.exe")
        .args(["/d", "/q", "/k"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|error| failed(what, error))?;
    let mut joined = unsafe { AttachConsole(holder.id()) };
    for _ in 0..CONSOLE_TRIES {
        if joined.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        joined = unsafe { AttachConsole(holder.id()) };
    }
    let _ = holder.kill();
    let _ = holder.wait();
    joined.map_err(|error| failed(what, error))
}

pub fn run(plan: &Plan) -> Result<u32, String> {
    let mut identities = vec![EVERYONE.to_owned()];
    for folder in &plan.projects {
        let identity = sid_text(&folder.to_string_lossy());
        allow(folder, &identity)?;
        lower(folder)?;
        identities.push(identity);
    }
    let shared = sid_text(SHARED);
    for folder in &plan.shared {
        allow(folder, &shared)?;
        lower(folder)?;
    }
    identities.push(shared);
    let token = restricted_token(&identities)?;
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
        .map(Owned)
        .map_err(|error| failed("the command group could not be made", error))?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            u32::try_from(size_of_val(&limits)).unwrap_or_default(),
        )
    }
    .map_err(|error| failed("the command group could not be limited", error))?;
    let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .map(|kind| unsafe { GetStdHandle(kind) }.unwrap_or_default());
    for handle in handles.iter().filter(|handle| !handle.is_invalid()) {
        let _ =
            unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) };
    }
    join_hidden_console()?;
    let startup = STARTUPINFOW {
        cb: u32::try_from(size_of::<STARTUPINFOW>()).unwrap_or_default(),
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: handles[0],
        hStdOutput: handles[1],
        hStdError: handles[2],
        ..STARTUPINFOW::default()
    };
    let mut line = command_line(plan);
    let mut process = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessAsUserW(
            Some(token.0),
            PCWSTR::null(),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            None,
            PCWSTR::null(),
            &raw const startup,
            &raw mut process,
        )
    }
    .map_err(|error| {
        failed(
            &format!("{} could not start", plan.program.to_string_lossy()),
            error,
        )
    })?;
    let child = Owned(process.hProcess);
    let thread = Owned(process.hThread);
    if let Err(error) = unsafe { AssignProcessToJobObject(job.0, child.0) } {
        let _ = unsafe { TerminateProcess(child.0, 1) };
        return Err(failed("the command could not join its group", error));
    }
    unsafe {
        ResumeThread(thread.0);
        WaitForSingleObject(child.0, INFINITE);
    }
    let mut code = 1;
    unsafe { GetExitCodeProcess(child.0, &raw mut code) }
        .map_err(|error| failed("the result could not be read", error))?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::{command_line, sid_text};
    use crate::Plan;

    #[test]
    fn arguments_are_quoted_the_way_windows_expects() {
        let line = command_line(&Plan {
            program: "pwsh".into(),
            args: ["-NoProfile", "say \"hi\"", "C:\\dir with space\\", ""]
                .map(Into::into)
                .to_vec(),
            ..Plan::default()
        });
        assert_eq!(
            String::from_utf16_lossy(&line[..line.len() - 1]),
            "pwsh -NoProfile \"say \\\"hi\\\"\" \"C:\\dir with space\\\\\" \"\""
        );
    }

    #[test]
    fn each_folder_has_its_own_steady_identity() {
        assert_eq!(sid_text("C:\\Work\\A"), sid_text("c:\\work\\a"));
        assert_ne!(sid_text("C:\\Work\\A"), sid_text("C:\\Work\\B"));
    }
}
