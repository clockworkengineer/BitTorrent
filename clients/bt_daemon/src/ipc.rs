//! IPC server transport implementations (Single Responsibility Principle).
//!
//! Abstracts platform-specific Unix domain sockets and Windows Named Pipes.

const MAX_IPC_FRAME_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_IPC_CLIENTS: usize = 32;

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(unix)]
pub struct IpcServer {
    socket_path: String,
}

#[cfg(unix)]
impl IpcServer {
    pub fn new(name: &str) -> Self {
        Self {
            socket_path: format!("/tmp/{}.sock", name),
        }
    }

    pub fn listen<F>(&self, handler: F) -> std::io::Result<()>
    where
        F: Fn(String) -> String + Send + Sync + 'static,
    {
        let _ = std::fs::remove_file(&self.socket_path);
        let listener = UnixListener::bind(&self.socket_path)?;
        // Restrict socket access to current user only (0600)
        let _ = std::fs::set_permissions(&self.socket_path, std::fs::Permissions::from_mode(0o600));
        let handler = std::sync::Arc::new(handler);
        let active_clients = std::sync::Arc::new(AtomicUsize::new(0));

        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    if active_clients.load(Ordering::Relaxed) >= MAX_CONCURRENT_IPC_CLIENTS {
                        continue;
                    }
                    active_clients.fetch_add(1, Ordering::Relaxed);
                    let active_clone = active_clients.clone();
                    let handler_clone = handler.clone();
                    std::thread::spawn(move || {
                        struct ClientGuard(std::sync::Arc<AtomicUsize>);
                        impl Drop for ClientGuard {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::Relaxed);
                            }
                        }
                        let _guard = ClientGuard(active_clone);
                        let mut writer = match stream.try_clone() {
                            Ok(w) => w,
                            Err(_) => return,
                        };
                        let mut reader = BufReader::new(stream);
                        let mut line = String::new();
                        loop {
                            line.clear();
                            let n = match (&mut reader)
                                .take((MAX_IPC_FRAME_BYTES + 1) as u64)
                                .read_line(&mut line)
                            {
                                Ok(n) if n > 0 && n <= MAX_IPC_FRAME_BYTES => n,
                                _ => break,
                            };
                            let _ = n;
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                let reply = handler_clone(trimmed.to_string());
                                let mut reply_bytes = reply.into_bytes();
                                reply_bytes.push(b'\n');
                                if writer.write_all(&reply_bytes).is_err() {
                                    break;
                                }
                                let _ = writer.flush();
                            }
                        }
                    });
                }
                Err(_) => {}
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
#[cfg(windows)]
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(windows)]
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
#[cfg(windows)]
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

#[cfg(windows)]
pub struct IpcServer {
    pipe_name: Vec<u16>,
}

#[cfg(windows)]
impl IpcServer {
    pub fn new(name: &str) -> Self {
        let full_name = format!("\\\\.\\pipe\\{}", name);
        let mut wname: Vec<u16> = full_name.encode_utf16().collect();
        wname.push(0);
        Self { pipe_name: wname }
    }

    pub fn listen<F>(&self, handler: F) -> std::io::Result<()>
    where
        F: Fn(String) -> String + Send + Sync + 'static,
    {
        let handler = std::sync::Arc::new(handler);
        let active_clients = std::sync::Arc::new(AtomicUsize::new(0));

        // Build a restricted owner-only DACL via SDDL: Owner + LocalSystem only (blocks other local users)
        let sddl: Vec<u16> = "D:(A;;GA;;;OW)(A;;GA;;;SY)\0".encode_utf16().collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let sd_ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        struct SecurityDescGuard(PSECURITY_DESCRIPTOR);
        impl Drop for SecurityDescGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        LocalFree(self.0);
                    }
                }
            }
        }
        let _sd_guard = SecurityDescGuard(sd);
        let sa = if sd_ok != 0 && !sd.is_null() {
            Some(SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            })
        } else {
            None
        };
        let sa_ptr = sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES).unwrap_or(ptr::null());

        loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    self.pipe_name.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    MAX_CONCURRENT_IPC_CLIENTS as u32,
                    4096, // out buffer
                    4096, // in buffer
                    0,    // default timeout
                    sa_ptr,
                )
            };

            if pipe == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }

            let connected = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
            let last_err = if connected == 0 {
                unsafe { windows_sys::Win32::Foundation::GetLastError() }
            } else {
                0
            };
            if connected != 0
                || last_err == 997
                || last_err == windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED
            {
                if active_clients.load(Ordering::Relaxed) >= MAX_CONCURRENT_IPC_CLIENTS {
                    unsafe {
                        DisconnectNamedPipe(pipe);
                        CloseHandle(pipe);
                    }
                    continue;
                }
                active_clients.fetch_add(1, Ordering::Relaxed);
                let active_clone = active_clients.clone();
                let handler_clone = handler.clone();
                let pipe_raw = pipe as usize;
                std::thread::spawn(move || {
                    struct ClientGuard(std::sync::Arc<AtomicUsize>);
                    impl Drop for ClientGuard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                    let _guard = ClientGuard(active_clone);
                    let h_pipe = pipe_raw as HANDLE;
                    let mut buf = [0u8; 4096];
                    let mut read_bytes = 0u32;
                    let mut request_str = String::new();
                    loop {
                        let ok = unsafe {
                            ReadFile(
                                h_pipe,
                                buf.as_mut_ptr() as *mut _,
                                buf.len() as u32,
                                &mut read_bytes,
                                ptr::null_mut(),
                            )
                        };
                        if ok == 0 || read_bytes == 0 {
                            break;
                        }
                        if request_str.len() + (read_bytes as usize) > MAX_IPC_FRAME_BYTES {
                            break;
                        }
                        if let Ok(s) = std::str::from_utf8(&buf[..read_bytes as usize]) {
                            request_str.push_str(s);
                            if request_str.contains('\n') {
                                let mut lines: Vec<&str> = request_str.split('\n').collect();
                                let remaining = lines.pop().unwrap_or("").to_string();
                                for line in lines {
                                    let trimmed = line.trim();
                                    if !trimmed.is_empty() {
                                        let reply = handler_clone(trimmed.to_string());
                                        let mut reply_bytes = reply.into_bytes();
                                        reply_bytes.push(b'\n');
                                        let mut written = 0u32;
                                        unsafe {
                                            WriteFile(
                                                h_pipe,
                                                reply_bytes.as_ptr() as *const _,
                                                reply_bytes.len() as u32,
                                                &mut written,
                                                ptr::null_mut(),
                                            );
                                        }
                                    }
                                }
                                request_str = remaining;
                            }
                        }
                    }
                    unsafe {
                        DisconnectNamedPipe(h_pipe);
                        CloseHandle(h_pipe);
                    }
                });
            } else {
                unsafe {
                    CloseHandle(pipe);
                }
            }
        }
    }
}
