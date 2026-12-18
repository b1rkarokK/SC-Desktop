//! Optional integration with an already installed, user-run Flowseal Zapret.
//! SC Desk only adds SoundCloud hostnames to the user's domain list; it never
//! installs WinDivert, creates services, or edits Zapret launch strategies.

use base64::Engine as _;
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

use crate::error::{AppError, AppResult};

const HOSTS: &[&str] = &["soundcloud.com", "sndcdn.com", "soundcloud.cloud"];

#[derive(Debug, Serialize)]
pub struct SyncReport {
    pub installations: usize,
    pub files_updated: usize,
    pub domains_added: usize,
    pub domains_already_present: usize,
    pub backups: Vec<String>,
}

fn zapret_root_from_process(path: &Path) -> Option<PathBuf> {
    let bin = path.parent()?;
    let root = bin.parent()?;
    (root.join("service.bat").is_file() && root.join("lists").is_dir()).then(|| root.to_path_buf())
}

#[cfg(windows)]
fn running_installations() -> Vec<PathBuf> {
    use std::os::windows::process::CommandExt;
    // Query executable paths instead of guessing folder names or scanning every
    // drive. UTF-8 output preserves paths containing non-ASCII characters.
    let script = r#"[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('winws2.exe','winws.exe','winws1.exe') -and $_.ExecutablePath } | ForEach-Object { $_.ExecutablePath }"#;
    let encoded = base64::engine::general_purpose::STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .creation_flags(0x0800_0000)
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut roots = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(root) = zapret_root_from_process(Path::new(line)) {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

#[cfg(not(windows))]
fn running_installations() -> Vec<PathBuf> {
    Vec::new()
}

async fn choose_root(app: &tauri::AppHandle) -> AppResult<Option<PathBuf>> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(crate::lang::pick(
            "Выберите папку Zapret (где лежит service.bat)",
            "Select the Zapret folder (containing service.bat)",
        ))
        .pick_folder(move |picked| {
            let _ = tx.send(picked.and_then(|path| path.into_path().ok()));
        });
    Ok(rx.await.ok().flatten())
}

fn sync_one(root: &Path, report: &mut SyncReport) -> AppResult<()> {
    if !root.join("service.bat").is_file() {
        return Err(AppError::Other(
            "В выбранной папке не найден service.bat Zapret".into(),
        ));
    }
    let lists = root.join("lists");
    if !lists.is_dir() {
        return Err(AppError::Other(
            "В выбранной папке не найдена папка lists Zapret".into(),
        ));
    }
    // The Flowseal profile targets this host list for HTTP(S) and QUIC. Zapret
    // matches subdomains automatically, so CDN hostnames are covered without
    // pinning short-lived/shared CDN IP addresses.
    let file = lists.join("list-general-user.txt");
    let original = if file.exists() {
        fs::read(&file)?
    } else {
        Vec::new()
    };
    let text = std::str::from_utf8(&original).map_err(|_| {
        AppError::Other("Файл list-general-user.txt не в UTF-8; оставил его без изменений".into())
    })?;
    let present: HashSet<String> = text
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches("#")
                .trim()
                .to_ascii_lowercase()
        })
        .collect();
    let missing: Vec<&str> = HOSTS
        .iter()
        .copied()
        .filter(|host| !present.contains(&host.to_ascii_lowercase()))
        .collect();
    report.domains_already_present += HOSTS.len() - missing.len();
    if missing.is_empty() {
        return Ok(());
    }

    if file.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let backup = file.with_file_name(format!("list-general-user.txt.scdesk-{stamp}.bak"));
        fs::copy(&file, &backup)?;
        report.backups.push(backup.to_string_lossy().into_owned());
    }
    let mut output = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)?;
    if !original.is_empty() && !text.ends_with('\n') && !text.ends_with('\r') {
        output.write_all(b"\r\n")?;
    }
    output.write_all(b"# SC Desk: SoundCloud hosts\r\n")?;
    for host in &missing {
        writeln!(output, "{host}")?;
    }
    output.flush()?;
    report.files_updated += 1;
    report.domains_added += missing.len();
    Ok(())
}

pub async fn sync(app: &tauri::AppHandle) -> AppResult<SyncReport> {
    let mut roots = running_installations();
    if roots.is_empty() {
        let Some(root) = choose_root(app).await? else {
            return Err(AppError::Other("Импорт Zapret отменён".into()));
        };
        roots.push(root);
    }
    let mut report = SyncReport {
        installations: roots.len(),
        files_updated: 0,
        domains_added: 0,
        domains_already_present: 0,
        backups: Vec::new(),
    };
    let mut errors = Vec::new();
    for root in &roots {
        match sync_one(root, &mut report) {
            Ok(()) => tracing::info!(path=%root.display(), "Zapret SoundCloud host list synced"),
            Err(error) => errors.push(format!("{}: {error}", root.display())),
        }
    }
    if report.files_updated == 0 && !errors.is_empty() {
        return Err(AppError::Other(errors.join("; ")));
    }
    if !errors.is_empty() {
        tracing::warn!(errors=%errors.join("; "), "some Zapret installations were not updated");
    }
    Ok(report)
}
