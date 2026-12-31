use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::Win32::System::SystemInformation::GetLocalTime;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn log_line(msg: impl AsRef<str>) {
    let line = format!("{} {}\n", timestamp_ms(), msg.as_ref());
    if let Some(path) = LOG_PATH.get() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
    if cfg!(debug_assertions) {
        eprint!("{}", line);
    }
}

pub fn set_log_path(path: PathBuf) {
    let _ = LOG_PATH.set(path);
}

fn timestamp_ms() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}
