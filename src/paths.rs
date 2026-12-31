use std::path::{Path, PathBuf};

use windows::Win32::System::SystemInformation::GetLocalTime;

fn timestamp_name() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn unique_output_path(dir: &Path) -> PathBuf {
    let stamp = timestamp_name();
    let mut p = dir.join(format!("rec-{stamp}.mp4"));
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("rec-{stamp}-{n}.mp4"));
        n += 1;
    }
    p
}
