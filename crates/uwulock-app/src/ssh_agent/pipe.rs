//! Windows: the named pipe only this user may open. The pipe namespace is
//! shared by every user of the machine, so the pipe gets a DACL for this
//! user's SID alone (no Everyone read, no other account), its name carries
//! the SID, and a client whose process runs as someone else is dropped
//! before anything is read.

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The SID (`S-1-5-21-…`) of the user a process runs as.
fn sid_of(process: HANDLE) -> Option<String> {
    // SAFETY: the token handle is checked and closed; the buffer is as large
    // as the first call asked for; the string the SID becomes is freed with
    // LocalFree as the API wants.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut text: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 || text.is_null() {
            return None;
        }
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Some(sid)
    }
}

/// This process's user.
pub(crate) fn my_sid() -> Option<String> {
    // SAFETY: the pseudo handle of this process needs no closing.
    sid_of(unsafe { GetCurrentProcess() })
}

/// The user process `pid` runs as.
fn sid_of_pid(pid: u32) -> Option<String> {
    // SAFETY: the handle is checked and closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let sid = sid_of(process);
        CloseHandle(process);
        sid
    }
}

/// A security descriptor that lets only `sid` in, freed when dropped.
pub(crate) struct OnlyMe {
    descriptor: PSECURITY_DESCRIPTOR,
    sid: String,
}

// The descriptor is only read, by CreateNamedPipe.
unsafe impl Send for OnlyMe {}
unsafe impl Sync for OnlyMe {}

impl Drop for OnlyMe {
    fn drop(&mut self) {
        // SAFETY: made by ConvertStringSecurityDescriptor…, freed once.
        unsafe {
            LocalFree(self.descriptor.cast());
        }
    }
}

impl OnlyMe {
    pub(crate) fn new() -> Result<OnlyMe, String> {
        let sid = my_sid().ok_or("couldn't tell this user's SID")?;
        // Protected DACL: generic all for this user, nobody else.
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the string is NUL-terminated; the descriptor is written by
        // the call and freed in Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || descriptor.is_null() {
            return Err("couldn't make the pipe's access list".into());
        }
        Ok(OnlyMe { descriptor, sid })
    }

    /// Opens one instance of the pipe; `first` fails when someone else
    /// already holds the name.
    pub(crate) fn create(&self, path: &str, first: bool) -> std::io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: the attributes and the descriptor they point at live
        // through the call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    path,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast::<c_void>(),
                )
        }
    }

    /// The connected client's pid, if it runs as this user.
    pub(crate) fn client(&self, pipe: &NamedPipeServer) -> Result<Option<u32>, ()> {
        let mut pid = 0u32;
        // SAFETY: the handle is the connected pipe's, alive while `pipe` is.
        let ok = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) };
        if ok == 0 || pid == 0 {
            return Ok(None);
        }
        match sid_of_pid(pid) {
            // A process of another user: the DACL should already keep it out.
            Some(sid) if sid != self.sid => Err(()),
            // This user's, or one it may not look into (elevated): the DACL
            // let it in, so it runs as this user.
            _ => Ok(Some(pid)),
        }
    }
}
