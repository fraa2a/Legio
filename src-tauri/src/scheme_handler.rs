//! Linux URL scheme registration. The deep-link plugin starts host tools with
//! the AppImage's bundled library paths, which crash them, so Legio writes the
//! plugin's handler file itself and runs those tools with the host environment.

use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
use tauri::{AppHandle, Manager};

#[cfg(target_os = "linux")]
const AUR_DESKTOP_FILE: &str = "legio-launcher.desktop";

/// The desktop file that opens Legio: the package wrapper on the AUR, else a
/// handler file named like the plugin's so earlier registrations stay valid.
#[cfg(target_os = "linux")]
pub(crate) fn desktop_file() -> Result<String, String> {
    if crate::commands::is_aur_package() {
        return Ok(AUR_DESKTOP_FILE.to_owned());
    }
    let exe = tauri::utils::platform::current_exe()
        .map_err(|error| format!("Could not find Legio executable: {error}"))?;
    let name = exe
        .file_name()
        .ok_or_else(|| "Legio executable has no file name".to_owned())?;
    Ok(format!("{}-handler.desktop", name.to_string_lossy()))
}

#[cfg(target_os = "linux")]
pub(crate) fn xdg_mime() -> Command {
    let mut command = Command::new("xdg-mime");
    crate::launch_environment::apply(&mut command);
    command
}

/// Makes Legio the default handler of `scheme`.
#[cfg(target_os = "linux")]
pub(crate) fn register(app: &AppHandle, scheme: &str) -> Result<(), String> {
    let desktop_file = desktop_file()?;
    let mime = format!("x-scheme-handler/{scheme}");
    // The AUR package wrapper keeps the AUR updater settings, so it is used as is.
    if !crate::commands::is_aur_package() {
        let directory = applications_directory(app)?;
        let desktop_path = directory.join(&desktop_file);
        let existing = read_existing(&desktop_path)?;
        let mut types = existing.as_deref().map(mime_types).unwrap_or_default();
        if !types.contains(&mime.as_str()) {
            types.push(&mime);
        }
        let entry = desktop_entry(&display_name(app, &desktop_file), &exec_line(app)?, &types);
        let changed = existing.as_deref() != Some(entry.as_str());
        if changed {
            std::fs::write(&desktop_path, entry)
                .map_err(|error| format!("Could not write {}: {error}", desktop_path.display()))?;
        }
        if changed || !desktop_cache_is_valid(&directory, &desktop_path, &mime, &desktop_file) {
            update_database(&directory)?;
        }
    }
    let output = xdg_mime()
        .args(["query", "default", &mime])
        .output()
        .map_err(|error| format!("Could not query the default handler with xdg-mime: {error}"))?;
    if output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == desktop_file {
        return Ok(());
    }
    run(xdg_mime().args(["default", &desktop_file, &mime]))
}

/// Removes `scheme` from Legio's handler file. Returns whether it was listed.
/// The AUR package's desktop file is never changed.
#[cfg(target_os = "linux")]
pub(crate) fn remove(app: &AppHandle, scheme: &str) -> Result<bool, String> {
    if crate::commands::is_aur_package() {
        return Ok(false);
    }
    let desktop_file = desktop_file()?;
    let mime = format!("x-scheme-handler/{scheme}");
    let directory = applications_directory(app)?;
    let path = directory.join(&desktop_file);
    let Some(existing) = read_existing(&path)? else {
        return Ok(false);
    };
    let types = mime_types(&existing);
    if !types.contains(&mime.as_str()) {
        return Ok(false);
    }
    let types: Vec<&str> = types.into_iter().filter(|value| *value != mime).collect();
    let entry = desktop_entry(&display_name(app, &desktop_file), &exec_line(app)?, &types);
    std::fs::write(&path, entry)
        .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    update_database(&directory)?;
    Ok(true)
}

#[cfg(target_os = "linux")]
fn applications_directory(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let directory = app
        .path()
        .data_dir()
        .map_err(|error| format!("Could not find the applications folder: {error}"))?
        .join("applications");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create {}: {error}", directory.display()))?;
    Ok(directory)
}

#[cfg(target_os = "linux")]
fn read_existing(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

#[cfg(target_os = "linux")]
fn display_name(app: &AppHandle, desktop_file: &str) -> String {
    app.config()
        .product_name
        .clone()
        .unwrap_or_else(|| desktop_file.to_owned())
}

#[cfg(target_os = "linux")]
fn exec_line(app: &AppHandle) -> Result<String, String> {
    let program = match app.env().appimage {
        Some(appimage) => appimage,
        None => tauri::utils::platform::current_exe()
            .map_err(|error| format!("Could not find Legio executable: {error}"))?
            .into_os_string(),
    };
    Ok(format!(
        "{} %u",
        quoted_argument(&program.to_string_lossy())?
    ))
}

/// `value` as a quoted desktop entry `Exec` argument.
fn quoted_argument(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err("Legio's path contains control characters".to_owned());
    }
    let mut quoted = String::from("\"");
    for character in value.chars() {
        match character {
            // Escaped for the quoting rule, then the backslash again for the string rule.
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(character);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

fn mime_types(entry: &str) -> Vec<&str> {
    entry
        .lines()
        .find_map(|line| line.strip_prefix("MimeType="))
        .map(|value| value.split(';').filter(|value| !value.is_empty()).collect())
        .unwrap_or_default()
}

fn desktop_entry(name: &str, exec: &str, mime_types: &[&str]) -> String {
    let types: String = mime_types.iter().map(|value| format!("{value};")).collect();
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nTerminal=false\nMimeType={types}\nNoDisplay=true\n"
    )
}

#[cfg(any(target_os = "linux", test))]
fn mimeinfo_cache_has_entry(contents: &str, mime: &str, desktop_file: &str) -> bool {
    let mut in_cache = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            in_cache = line == "[MIME Cache]";
        } else if in_cache
            && !line.starts_with('#')
            && let Some((key, entries)) = line.split_once('=')
            && key == mime
            && entries.split(';').any(|entry| entry == desktop_file)
        {
            return true;
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn desktop_cache_is_valid(
    directory: &Path,
    desktop_path: &Path,
    mime: &str,
    desktop_file: &str,
) -> bool {
    let cache_path = directory.join("mimeinfo.cache");
    let Ok(cache_mtime) = cache_path
        .metadata()
        .and_then(|metadata| metadata.modified())
    else {
        return false;
    };
    let Ok(desktop_mtime) = desktop_path
        .metadata()
        .and_then(|metadata| metadata.modified())
    else {
        return false;
    };
    cache_mtime >= desktop_mtime
        && std::fs::read_to_string(cache_path)
            .is_ok_and(|contents| mimeinfo_cache_has_entry(&contents, mime, desktop_file))
}

#[cfg(target_os = "linux")]
fn update_database(directory: &Path) -> Result<(), String> {
    let mut command = Command::new("update-desktop-database");
    command.arg(directory);
    crate::launch_environment::apply(&mut command);
    match command.status() {
        // Not every distro ships it, and the cache it refreshes is only an optimization.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not start update-desktop-database: {error}")),
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("update-desktop-database failed: {status}")),
    }
}

#[cfg(target_os = "linux")]
fn run(command: &mut Command) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command
        .status()
        .map_err(|error| format!("Could not start {name}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{name} failed: {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    const MIME: &str = "x-scheme-handler/legio";
    const DESKTOP_FILE: &str = "legio.desktop";
    const CACHE_ENTRY: &str = "[MIME Cache]\nx-scheme-handler/legio=legio.desktop;\n";

    #[test]
    fn matches_cache_entries() {
        for contents in [
            CACHE_ENTRY,
            "[MIME Cache]\nx-scheme-handler/legio=other.desktop;legio.desktop;third.desktop;\n",
            "[MIME Cache]\r\n# comment\r\n\r\nx-scheme-handler/legio=legio.desktop;\r\n",
        ] {
            assert!(
                mimeinfo_cache_has_entry(contents, MIME, DESKTOP_FILE),
                "{contents:?}"
            );
        }
    }

    #[test]
    fn rejects_other_entries() {
        for contents in [
            "[MIME Cache]\nx-scheme-handler/legio=my-legio.desktop;\n",
            "x-scheme-handler/legio=legio.desktop;\n",
            "[MIME Cache]\nx-scheme-handler/other=legio.desktop;\n",
            "[MIME Cache]\n#x-scheme-handler/legio=legio.desktop;\n[Other]\nx-scheme-handler/legio=legio.desktop;\n",
        ] {
            assert!(
                !mimeinfo_cache_has_entry(contents, MIME, DESKTOP_FILE),
                "{contents:?}"
            );
        }
    }

    #[test]
    fn validates_cache_file() {
        let directory = TempDir::new();
        let desktop_path = directory.join(DESKTOP_FILE);
        let cache_path = directory.join("mimeinfo.cache");
        let now = SystemTime::now();
        let desktop_mtime = now - Duration::from_secs(60);
        fs::File::create(&desktop_path)
            .unwrap()
            .set_modified(desktop_mtime)
            .unwrap();
        let valid = || desktop_cache_is_valid(directory.path(), &desktop_path, MIME, DESKTOP_FILE);
        let write_cache = |contents: &[u8], mtime| {
            use std::io::Write;
            let mut file = fs::File::create(&cache_path).unwrap();
            file.write_all(contents).unwrap();
            file.set_modified(mtime).unwrap();
        };

        assert!(!valid(), "missing cache");
        write_cache(CACHE_ENTRY.as_bytes(), now);
        assert!(valid(), "newer cache");
        write_cache(CACHE_ENTRY.as_bytes(), desktop_mtime);
        assert!(valid(), "equal timestamps");
        write_cache(
            CACHE_ENTRY.as_bytes(),
            desktop_mtime - Duration::from_secs(60),
        );
        assert!(!valid(), "stale cache");
        write_cache(b"[MIME Cache]\n", now);
        assert!(!valid(), "missing entry");
        write_cache(b"\xff", now);
        assert!(!valid(), "invalid UTF-8");
    }

    #[test]
    fn rewrites_plugin_entries() {
        // Written by the deep-link plugin, which leaves no trailing separator.
        let plugin = "[Desktop Entry]\nType=Application\nName=Legio Launcher\nExec=\"/x\" %u\nTerminal=false\nMimeType=x-scheme-handler/legio;x-scheme-handler/ror2mm\nNoDisplay=true\n";
        let types = mime_types(plugin);
        assert_eq!(types, ["x-scheme-handler/legio", "x-scheme-handler/ror2mm"]);
        assert_eq!(
            desktop_entry("Legio Launcher", "\"/x\" %u", &types),
            "[Desktop Entry]\nType=Application\nName=Legio Launcher\nExec=\"/x\" %u\nTerminal=false\nMimeType=x-scheme-handler/legio;x-scheme-handler/ror2mm;\nNoDisplay=true\n"
        );
        assert!(mime_types("[Desktop Entry]\n").is_empty());
    }

    #[test]
    fn quotes_exec_paths() {
        assert_eq!(
            quoted_argument("/home/a b/Legio.AppImage").unwrap(),
            "\"/home/a b/Legio.AppImage\""
        );
        assert_eq!(
            quoted_argument("/a$\"`\\100%").unwrap(),
            "\"/a\\\\$\\\\\"\\\\`\\\\\\\\100%%\""
        );
        assert!(quoted_argument("/a\nExec=x").is_err());
    }
}
