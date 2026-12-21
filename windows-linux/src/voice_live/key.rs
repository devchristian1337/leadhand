//! Where the API key comes from: the environment, or Windows Credential
//! Manager, where `leadhand voice set-key` puts it. Never a plain file, a
//! command line or a log.

use std::io::BufRead;

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

const TARGET: &str = "leadhand/gemini-api-key";
pub const HOW_TO: &str =
    "no Gemini API key: create one at https://aistudio.google.com/apikey, then run `leadhand voice set-key`";

pub fn load() -> Option<String> {
    ["GEMINI_API_KEY", "GOOGLE_API_KEY"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|key| key.trim().to_string())
        .find(|key| !key.is_empty())
        .or_else(stored)
}

fn stored() -> Option<String> {
    let target = HSTRING::from(TARGET);
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut found).ok()?;
        let credential = &*found;
        let key = (!credential.CredentialBlob.is_null()).then(|| {
            let bytes = std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize);
            String::from_utf8_lossy(bytes).trim().to_string()
        });
        CredFree(found.cast());
        key.filter(|key| !key.is_empty())
    }
}

/// `leadhand voice set-key`: ask for the key without showing it, and keep it.
pub fn set() -> Result<(), String> {
    eprint!("Paste your Gemini API key (it is not shown) and press Enter: ");
    let line = read_hidden()?;
    eprintln!();
    let key = line.trim();
    if key.len() < 20 || !key.chars().all(|c| c.is_ascii_graphic()) {
        return Err("that does not look like an API key; nothing was saved".into());
    }
    let mut target: Vec<u16> = TARGET.encode_utf16().chain([0]).collect();
    let mut user: Vec<u16> = "leadhand".encode_utf16().chain([0]).collect();
    let mut blob = key.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }.map_err(|error| format!("could not save the key: {error}"))
}

pub fn remove() -> Result<(), String> {
    let target = HSTRING::from(TARGET);
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Err(error) if error.code() != ERROR_NOT_FOUND.to_hresult() => Err(format!("could not remove the key: {error}")),
        _ => Ok(()),
    }
}

/// A line from the terminal with its echo off; from a pipe, just the line.
fn read_hidden() -> Result<String, String> {
    let console = unsafe { GetStdHandle(STD_INPUT_HANDLE) }.map_err(|error| error.to_string())?;
    let mut mode = CONSOLE_MODE::default();
    let interactive = unsafe { GetConsoleMode(console, &mut mode) }.is_ok();
    if interactive {
        let _ = unsafe { SetConsoleMode(console, mode & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if interactive {
        let _ = unsafe { SetConsoleMode(console, mode) };
    }
    read.map(|_| line).map_err(|error| format!("could not read the key: {error}"))
}
