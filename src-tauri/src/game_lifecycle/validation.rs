//! Checks for launch arguments, environment variables and Wine DLL overrides.

#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
use crate::database::EffectiveCompatibilityConfig;
#[cfg(target_os = "linux")]
use crate::game_process;

pub(crate) fn validate_launch_arguments(arguments: &[String]) -> Result<(), String> {
    if arguments.iter().any(|argument| argument.contains('\0')) {
        return Err("Launch arguments cannot contain null characters".to_owned());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn validate_launch_environment(
    environment: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    game_process::validate_environment_variables(environment, "Compatibility environment")?;
    for key in environment.keys() {
        if [
            "WINEPREFIX",
            "PROTONPATH",
            "SteamAppId",
            "SteamGameId",
            "STEAM_COMPAT_APP_ID",
            "UMU_ID",
            "STEAM_COMPAT_DATA_PATH",
            "STEAM_COMPAT_CLIENT_INSTALL_PATH",
            "WINEDLLOVERRIDES",
        ]
        .iter()
        .any(|reserved| key.eq_ignore_ascii_case(reserved))
        {
            return Err(format!(
                "Compatibility environment variable {key} is managed by Legio"
            ));
        }
    }
    Ok(())
}

/// Checked when compatibility settings are saved, so invalid values never reach a launch.
#[cfg(target_os = "linux")]
pub(crate) fn validate_saved_compatibility(
    environment: &std::collections::BTreeMap<String, String>,
    dll_overrides: &std::collections::BTreeMap<String, String>,
    debug_logging: bool,
) -> Result<(), String> {
    validate_launch_environment(environment)?;
    validate_dll_overrides(dll_overrides)?;
    crate::compatibility_options::validate_environment_keys(environment, debug_logging)
}

#[cfg(target_os = "linux")]
pub(super) fn validate_dll_overrides(
    overrides: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, value) in overrides {
        if name.is_empty()
            || !name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'*')
            })
            || value.is_empty()
            || !value
                .split(',')
                .all(|part| matches!(part, "native" | "builtin" | "n" | "b"))
        {
            return Err("Compatibility DLL override is invalid".to_owned());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn apply_dll_overrides(command: &mut Command, config: &EffectiveCompatibilityConfig) {
    let merged = config
        .online_fix
        .then(|| baseline_dll_overrides(&config.dll_overrides));
    let overrides = merged.as_ref().unwrap_or(&config.dll_overrides);
    if !overrides.is_empty() {
        command.env("WINEDLLOVERRIDES", format_dll_overrides(overrides));
    }
}

#[cfg(target_os = "linux")]
const BASELINE_DLL_OVERRIDES: &[(&str, &str)] = &[
    ("OnlineFix64", "n"),
    ("SteamOverlay64", "n"),
    ("winmm", "n,b"),
    ("dnet", "n"),
    ("steam_api64", "n"),
    ("winhttp", "n,b"),
];

#[cfg(target_os = "linux")]
fn baseline_dll_overrides(
    configured: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut merged: std::collections::BTreeMap<String, String> = BASELINE_DLL_OVERRIDES
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    merged.extend(
        configured
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    merged
}

#[cfg(target_os = "linux")]
fn format_dll_overrides(overrides: &std::collections::BTreeMap<String, String>) -> String {
    overrides
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn compatibility_launch_config_validates_arguments_environment_and_dll_overrides() {
        assert!(validate_launch_arguments(&["-safe".to_owned()]).is_ok());
        assert!(validate_launch_arguments(&["bad\0arg".to_owned()]).is_err());

        let mut environment = std::collections::BTreeMap::new();
        environment.insert("WINEDEBUG".to_owned(), "-all".to_owned());
        assert!(validate_launch_environment(&environment).is_ok());
        environment.insert("WINEPREFIX".to_owned(), "/tmp/override".to_owned());
        assert!(validate_launch_environment(&environment).is_err());

        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("d3d11".to_owned(), "native,builtin".to_owned());
        overrides.insert("dxgi".to_owned(), "n".to_owned());
        assert!(validate_dll_overrides(&overrides).is_ok());
        assert_eq!(
            format_dll_overrides(&overrides),
            "d3d11=native,builtin;dxgi=n"
        );
        overrides.insert(
            "dxgi".to_owned(),
            "anything;STEAM_COMPAT_DATA_PATH=/tmp".to_owned(),
        );
        assert!(validate_dll_overrides(&overrides).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn online_fix_toggle_controls_whether_baseline_overrides_are_exported() {
        fn exported(online_fix: bool, configured: &[(&str, &str)]) -> Option<String> {
            let dll_overrides = configured
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            let mut command = Command::new("true");
            apply_dll_overrides(
                &mut command,
                &EffectiveCompatibilityConfig {
                    online_fix,
                    dll_overrides,
                    ..EffectiveCompatibilityConfig::default()
                },
            );
            command
                .get_envs()
                .find(|(key, _)| *key == "WINEDLLOVERRIDES")
                .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
        }

        assert_eq!(
            exported(true, &[]).as_deref(),
            Some("OnlineFix64=n;SteamOverlay64=n;dnet=n;steam_api64=n;winhttp=n,b;winmm=n,b")
        );
        assert_eq!(exported(false, &[]), None);
        assert_eq!(
            exported(false, &[("d3d11", "n,b")]).as_deref(),
            Some("d3d11=n,b")
        );
        let baseline = baseline_dll_overrides(&std::collections::BTreeMap::new());
        assert!(validate_dll_overrides(&baseline).is_ok());
        assert_eq!(
            exported(true, &[("winmm", "b"), ("d3d11", "n,b")]).as_deref(),
            Some(
                "OnlineFix64=n;SteamOverlay64=n;d3d11=n,b;dnet=n;steam_api64=n;winhttp=n,b;winmm=b"
            )
        );
    }
}
