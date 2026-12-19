//! The log, also kept in memory (the last few thousand lines) so Settings →
//! About → Save log can hand a problem report to someone without a
//! terminal: written to a file in Liquify's cache folder and opened.
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const KEEP: usize = 4000;
static LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// A file the log also goes to (Android: stderr goes nowhere there, and some phones
/// scramble apps' lines in logcat).
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// Also write every line to `path` (truncated first). Android's and Windows' log (see
/// android.rs, lib.rs).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn also_to_file(path: &std::path::Path) {
    // The run before stays beside it (`<name>.1`): when something went wrong and the
    // listener restarted Liquify to get past it, that run's log is the one that tells why.
    let mut previous = path.as_os_str().to_owned();
    previous.push(".1");
    let _ = std::fs::rename(path, &previous);
    if let Ok(f) = std::fs::File::create(path)
        && let Ok(mut slot) = FILE.lock()
    {
        *slot = Some(f);
    }
}

struct Tee(env_logger::Logger);

impl log::Log for Tee {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.0.enabled(m)
    }
    fn log(&self, r: &log::Record) {
        if !self.0.matches(r) {
            return;
        }
        self.0.log(r);
        let line = redact(&format!("{} {:<5} {}] {}", clock(), r.level(), r.target(), r.args()));
        if let Ok(mut f) = FILE.lock()
            && let Some(f) = f.as_mut()
        {
            let _ = writeln!(f, "{line}");
        }
        if let Ok(mut l) = LINES.lock() {
            if l.len() >= KEEP {
                l.pop_front();
            }
            l.push_back(line);
        }
    }
    fn flush(&self) {
        self.0.flush();
    }
}

/// Logging to stderr (RUST_LOG as before) and to the in-memory copy.
pub fn init(default_filter: &str) {
    let inner = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter)).build();
    let max = inner.filter();
    if log::set_boxed_logger(Box::new(Tee(inner))).is_ok() {
        log::set_max_level(max);
    }
}

/// UTC time of day, to the second (no date library needed).
fn clock() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

/// The Spotify username librespot logs ("Authenticated as '…'") stays out
/// of a report.
fn redact(line: &str) -> String {
    match line.find("Authenticated as '") {
        Some(i) => {
            let start = i + "Authenticated as '".len();
            match line[start..].find('\'') {
                Some(end) => format!("{}…{}", &line[..start], &line[start + end..]),
                None => line.to_string(),
            }
        }
        None => line.to_string(),
    }
}

/// Writes the report (what this is running on, then the recent log) to
/// Liquify's cache folder and returns its path.
pub fn save(app: &str, version: &str) -> std::io::Result<PathBuf> {
    let dir = crate::core::config::cache_dir().join("logs");
    std::fs::create_dir_all(&dir)?;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = dir.join(format!("{}-log-{secs}.txt", app.to_lowercase()));
    let mut f = std::fs::File::create(&path)?;
    // (Windows' browsers take a text file without this mark for an old encoding.)
    #[cfg(windows)]
    f.write_all("\u{feff}".as_bytes())?;
    #[cfg(windows)]
    let os = super::windows_shell::version();
    #[cfg(not(windows))]
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| "unknown".into());
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    writeln!(f, "{app} {version}")?;
    writeln!(f, "System: {os}{}", if std::env::var_os("FLATPAK_ID").is_some() { " (Flatpak)" } else { "" })?;
    if cfg!(target_os = "linux") {
        writeln!(f, "Desktop: {} {}", var("XDG_CURRENT_DESKTOP"), var("XDG_SESSION_TYPE"))?;
    }
    let s = crate::core::config::load_settings();
    writeln!(f, "Spotify plan: {}", if s.last_tier.is_empty() { "unknown" } else { s.last_tier.as_str() })?;
    writeln!(f, "Times are UTC.\n")?;
    for l in LINES.lock().map(|l| l.clone()).unwrap_or_default() {
        writeln!(f, "{l}")?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_username_stays_out() {
        assert_eq!(super::redact("Authenticated as 'abc123' !"), "Authenticated as '…' !");
        assert_eq!(super::redact("nothing here"), "nothing here");
    }
}
