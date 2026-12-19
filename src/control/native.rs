//! Fixed native launchers only. Never pass model text to a command interpreter
//! or let a child inherit the MCP transport.
use std::process::Stdio;

use tokio::process::Command;
use url::Url;

use super::*;

pub(super) fn focused(observation: &Observation, target: &str) -> bool {
    observation.active_window.as_ref().is_some_and(|window| {
        !target.is_empty()
            && (window.id == target
                || window.title.eq_ignore_ascii_case(target)
                || window
                    .app
                    .as_deref()
                    .is_some_and(|app| app.eq_ignore_ascii_case(target)))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FocusCandidate {
    pub id: String,
    pub title: String,
    pub app: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FocusMatch<'a> {
    Unique(&'a FocusCandidate),
    Ambiguous(Vec<&'a FocusCandidate>),
    None,
}

pub(super) enum FocusOutcome {
    Focused(Option<String>),
    Ambiguous(String),
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn app_matches(app: &str, target: &str) -> bool {
    let app = app.trim();
    if app.eq_ignore_ascii_case(target) {
        return true;
    }
    if let Some(stem) = app
        .strip_suffix(".exe")
        .or_else(|| app.strip_suffix(".EXE"))
        && stem.eq_ignore_ascii_case(target)
    {
        return true;
    }
    // X11 WM_CLASS is often "instance.Class" (e.g. "rustgis.RustGIS").
    app.rsplit('.')
        .next()
        .is_some_and(|segment| segment.eq_ignore_ascii_case(target))
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn title_suffix_matches(title: &str, target: &str) -> bool {
    let title = title.trim_end();
    for sep in [" - ", " — ", " – ", " | "] {
        if let Some((_, suffix)) = title.rsplit_once(sep)
            && suffix.trim().eq_ignore_ascii_case(target)
        {
            return true;
        }
    }
    false
}

/// Rank visible window candidates so an exact title, app name, or title suffix
/// wins over incidental substring matches (for example another app whose title
/// mentions the target), and ties at the best tier are reported as ambiguous.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(super) fn pick_focus_window<'a>(
    candidates: &'a [FocusCandidate],
    target: &str,
) -> FocusMatch<'a> {
    let target = target.trim();
    if target.is_empty() {
        return FocusMatch::None;
    }
    let needle = target.to_lowercase();
    let mut best_tier: Option<u8> = None;
    let mut matches: Vec<&'a FocusCandidate> = Vec::new();

    for candidate in candidates {
        let title = candidate.title.trim();
        let tier = if candidate.id == target
            || (!title.is_empty() && title.eq_ignore_ascii_case(target))
        {
            Some(0)
        } else if candidate
            .app
            .as_deref()
            .is_some_and(|app| app_matches(app, target))
        {
            Some(1)
        } else if !title.is_empty() && title_suffix_matches(title, target) {
            Some(2)
        } else if !title.is_empty() && title.to_lowercase().contains(&needle) {
            Some(3)
        } else {
            None
        };

        let Some(tier) = tier else {
            continue;
        };
        match best_tier {
            None => {
                best_tier = Some(tier);
                matches.push(candidate);
            }
            Some(best) if tier < best => {
                best_tier = Some(tier);
                matches.clear();
                matches.push(candidate);
            }
            Some(best) if tier == best => {
                matches.push(candidate);
            }
            Some(_) => {}
        }
    }

    match matches.len() {
        0 => FocusMatch::None,
        1 => FocusMatch::Unique(matches[0]),
        _ => FocusMatch::Ambiguous(matches),
    }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn format_ambiguous(target: &str, matches: &[&FocusCandidate]) -> String {
    let listed: Vec<String> = matches
        .iter()
        .take(5)
        .map(|candidate| format!("\"{}\"", candidate.title))
        .collect();
    let extra = if matches.len() > 5 {
        format!(" (+{} more)", matches.len() - 5)
    } else {
        String::new()
    };
    format!(
        "Ambiguous focus_window target \"{target}\"; matching windows: {}{extra}. Pass a more exact window title.",
        listed.join(", ")
    )
}

#[cfg(target_os = "windows")]
fn windows_visible_candidates() -> Vec<(isize, FocusCandidate)> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetPropW, GetWindowTextLengthW, GetWindowTextW,
            IsWindowVisible,
        },
    };

    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            if !GetPropW(hwnd, crate::desktop::win32::PILL_PROPERTY).is_null() {
                return 1;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return 1;
            }
            let mut title_buf = vec![0u16; len as usize + 1];
            let written = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
            if written <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&title_buf[..written as usize]);
            let mut class_buf = [0u16; 256];
            let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
            let app =
                (class_len > 0).then(|| String::from_utf16_lossy(&class_buf[..class_len as usize]));
            let out = &mut *(data as *mut Vec<(isize, FocusCandidate)>);
            out.push((
                hwnd as isize,
                FocusCandidate {
                    id: format!("{hwnd:p}"),
                    title,
                    app,
                },
            ));
        }
        1
    }

    let mut out = Vec::new();
    unsafe {
        EnumWindows(Some(collect), (&raw mut out) as LPARAM);
    }
    out
}

#[cfg(target_os = "windows")]
fn try_activate_hwnd(hwnd_raw: isize) -> bool {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            GetForegroundWindow, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
        },
    };
    let hwnd = hwnd_raw as HWND;
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd
    }
}

#[cfg(target_os = "linux")]
fn parse_wmctrl_list(output: &str) -> Vec<FocusCandidate> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts.next()?;
            let _desktop = parts.next()?;
            let wm_class = parts.next()?;
            let _host = parts.next()?;
            let title = parts.collect::<Vec<_>>().join(" ");
            if title.is_empty() {
                return None;
            }
            Some(FocusCandidate {
                id: id.to_string(),
                title,
                app: (wm_class != "N/A").then(|| wm_class.to_string()),
            })
        })
        .collect()
}

pub(super) async fn focus_window(target: &str) -> Result<FocusOutcome, ControlError> {
    let _ = launcher("focus_window", target)?;
    #[cfg(target_os = "windows")]
    {
        let entries = windows_visible_candidates();
        let candidates: Vec<FocusCandidate> = entries.iter().map(|(_, c)| c.clone()).collect();
        match pick_focus_window(&candidates, target) {
            FocusMatch::Unique(chosen) => {
                let title = chosen.title.clone();
                let hwnd_raw = entries
                    .iter()
                    .find(|(_, c)| c.id == chosen.id)
                    .map(|(hwnd, _)| *hwnd);
                if hwnd_raw.is_none_or(|hwnd| !try_activate_hwnd(hwnd)) {
                    launch("focus_window", &title).await?;
                }
                Ok(FocusOutcome::Focused(Some(title)))
            }
            FocusMatch::Ambiguous(matches) => {
                Ok(FocusOutcome::Ambiguous(format_ambiguous(target, &matches)))
            }
            FocusMatch::None => Err(DesktopError::Backend(format!(
                "focus_window failed: no window matches \"{target}\""
            ))
            .into()),
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(output) = Command::new("wmctrl")
            .arg("-lx")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            && output.status.success()
        {
            let candidates = parse_wmctrl_list(&String::from_utf8_lossy(&output.stdout));
            return match pick_focus_window(&candidates, target) {
                FocusMatch::Unique(chosen) => {
                    let status = Command::new("wmctrl")
                        .args(["-i", "-a", &chosen.id])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true)
                        .status()
                        .await
                        .map_err(|err| DesktopError::Unavailable(err.to_string()))?;
                    if !status.success() {
                        return Err(DesktopError::Backend(format!(
                            "focus_window failed: {status}"
                        ))
                        .into());
                    }
                    Ok(FocusOutcome::Focused(Some(chosen.title.clone())))
                }
                FocusMatch::Ambiguous(matches) => {
                    Ok(FocusOutcome::Ambiguous(format_ambiguous(target, &matches)))
                }
                FocusMatch::None => Err(DesktopError::Backend(format!(
                    "focus_window failed: no window matches \"{target}\""
                ))
                .into()),
            };
        }
        launch("focus_window", target).await?;
        Ok(FocusOutcome::Focused(None))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        launch("focus_window", target).await?;
        Ok(FocusOutcome::Focused(None))
    }
}

pub(super) async fn launch(intent: &str, target: &str) -> Result<(), ControlError> {
    #[cfg(target_os = "windows")]
    if intent == "launch_app" {
        return crate::desktop::win32::launch_app(target)
            .await
            .map_err(|err| match err {
                DesktopError::InvalidInput(msg) => ControlError::InvalidRequest(msg),
                other => ControlError::from(other),
            });
    }
    let mut command = launcher(intent, target)?;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|err| DesktopError::Unavailable(err.to_string()))?;
    if !status.success() {
        return Err(DesktopError::Backend(format!("{intent} failed: {status}")).into());
    }
    Ok(())
}

fn launcher(intent: &str, target: &str) -> Result<Command, ControlError> {
    if target.trim().is_empty()
        || target.trim().starts_with('-')
        || target.contains(char::is_control)
    {
        return Err(ControlError::InvalidRequest("Invalid native target".into()));
    }
    if intent == "open_url"
        && !Url::parse(target)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
    {
        return Err(ControlError::InvalidRequest(
            "Expected an HTTP or HTTPS URL".into(),
        ));
    }
    #[cfg(not(target_os = "windows"))]
    if intent == "launch_app" && target.contains(['/', '\\']) {
        return Err(ControlError::InvalidRequest(
            "Expected an application name".into(),
        ));
    }
    #[cfg(target_os = "windows")]
    if intent == "launch_app" {
        crate::desktop::win32_plan::app_target(target)
            .map_err(|e| ControlError::InvalidRequest(e.to_string()))?;
        return Err(ControlError::InvalidRequest(
            "Windows launch_app routes directly through desktop::win32::launch_app".into(),
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let mut command;
    #[cfg(target_os = "linux")]
    {
        command = match intent {
            "open_url" => Command::new("xdg-open"),
            "launch_app" => Command::new("gtk-launch"),
            "focus_window" => {
                let mut focus = Command::new("wmctrl");
                focus.arg("-a");
                focus
            }
            _ => return Err(ControlError::InvalidRequest("Unknown intent".into())),
        };
        command.arg(target);
    }
    #[cfg(target_os = "macos")]
    {
        command = Command::new("open");
        if intent != "open_url" {
            command.arg("-a");
        }
        command.arg(target);
    }
    #[cfg(target_os = "windows")]
    {
        if intent == "focus_window" {
            command = Command::new("powershell.exe");
            command.env_remove("PSModulePath");
            command.env("DESKDIVE_FOCUS", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "if (!(New-Object -ComObject WScript.Shell).AppActivate($env:DESKDIVE_FOCUS)) { exit 1 }",
            ]);
        } else {
            command = Command::new("powershell.exe");
            command.env_remove("PSModulePath");
            command.env("DESKDIVE_URL", target).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "try { Start-Process -FilePath $env:DESKDIVE_URL -ErrorAction Stop; exit 0 } catch { exit 1 }",
            ]);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    return Err(DesktopError::Unavailable(format!("Unsupported intent: {intent}")).into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn native_commands_keep_targets_in_one_argument() {
        for (intent, target, program, args) in [
            (
                "open_url",
                "https://example.org/?a=1&b=2",
                "xdg-open",
                vec!["https://example.org/?a=1&b=2"],
            ),
            (
                "launch_app",
                "org.example.Editor",
                "gtk-launch",
                vec!["org.example.Editor"],
            ),
            (
                "focus_window",
                "Draft & Notes",
                "wmctrl",
                vec!["-a", "Draft & Notes"],
            ),
        ] {
            let command = launcher(intent, target).unwrap();
            assert_eq!(command.as_std().get_program(), program);
            assert_eq!(command.as_std().get_args().collect::<Vec<_>>(), args);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_focus_and_url_use_expected_native_commands() {
        let focus = launcher("focus_window", "Notepad").unwrap();
        assert_eq!(focus.as_std().get_program(), "powershell.exe");
        let url = launcher("open_url", "https://example.org").unwrap();
        let url_cmd = url.as_std();
        assert_eq!(url_cmd.get_program(), "powershell.exe");
        let url_envs: Vec<_> = url_cmd.get_envs().collect();
        assert!(url_envs.contains(&(
            std::ffi::OsStr::new("DESKDIVE_URL"),
            Some(std::ffi::OsStr::new("https://example.org"))
        )));
        assert!(url_envs.contains(&(std::ffi::OsStr::new("PSModulePath"), None)));
        assert!(crate::desktop::win32_plan::app_target(r#""C:\Tools\My App.exe""#).is_ok());
    }

    #[cfg(target_os = "windows")]
    fn windows_open_url_invocation(command: &Command) -> (String, std::ffi::OsString) {
        let std_cmd = command.as_std();
        assert_eq!(std_cmd.get_program(), "powershell.exe");
        let args: Vec<_> = std_cmd.get_args().collect();
        let pos = args
            .iter()
            .position(|arg| *arg == "-Command")
            .expect("missing -Command argument");
        let script = args[pos + 1]
            .to_str()
            .expect("non-UTF-8 PowerShell script")
            .to_owned();
        let envs: Vec<_> = std_cmd.get_envs().collect();
        assert!(envs.contains(&(std::ffi::OsStr::new("PSModulePath"), None)));
        let url = envs
            .iter()
            .find_map(|(k, v)| (*k == std::ffi::OsStr::new("DESKDIVE_URL")).then_some(*v))
            .flatten()
            .expect("missing DESKDIVE_URL environment variable")
            .to_os_string();
        (script, url)
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_url_dispatches_and_preserves_query_separators() {
        let target = "https://example.org/search?a=1&b=2";
        let command = launcher("open_url", target).unwrap();
        let (script, env_url) = windows_open_url_invocation(&command);
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("captured-url.txt");
        let wrapped = format!(
            "function Start-Process {{ \
                [CmdletBinding()] \
                param([Parameter(Mandatory=$true)][string]$FilePath) \
                if ($PSBoundParameters['ErrorAction'] -ne 'Stop') {{ throw 'expected -ErrorAction Stop' }} \
                Set-Content -LiteralPath $env:DESKDIVE_CAPTURE -Value $FilePath -NoNewline \
            }}; \
            {script}"
        );
        let status = std::process::Command::new(command.as_std().get_program())
            .env_remove("PSModulePath")
            .env("DESKDIVE_URL", &env_url)
            .env("DESKDIVE_CAPTURE", &capture)
            .args(["-NoProfile", "-NonInteractive", "-Command", &wrapped])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "expected zero exit code, got {status}");
        assert_eq!(std::fs::read_to_string(&capture).unwrap(), target);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_open_url_propagates_nonzero_exit_on_failure() {
        let target = "https://example.org/fail?a=1&b=2";
        let command = launcher("open_url", target).unwrap();
        let (script, env_url) = windows_open_url_invocation(&command);
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("invoked.txt");
        let wrapped = format!(
            "function Start-Process {{ \
                [CmdletBinding()] \
                param([Parameter(Mandatory=$true)][string]$FilePath) \
                if ($PSBoundParameters['ErrorAction'] -ne 'Stop') {{ throw 'expected -ErrorAction Stop' }} \
                Set-Content -LiteralPath $env:DESKDIVE_CAPTURE -Value $FilePath -NoNewline; \
                throw 'simulated Start-Process failure' \
            }}; \
            {script}"
        );
        let status = std::process::Command::new(command.as_std().get_program())
            .env_remove("PSModulePath")
            .env("DESKDIVE_URL", &env_url)
            .env("DESKDIVE_CAPTURE", &marker)
            .args(["-NoProfile", "-NonInteractive", "-Command", &wrapped])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "expected nonzero exit code when Start-Process fails, got {status}"
        );
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), target);
    }

    #[test]
    fn invalid_targets_are_rejected_before_creating_a_native_command() {
        for (intent, target) in [
            ("open_url", "file:///tmp/document"),
            ("open_url", "text without a scheme"),
            ("launch_app", "/tmp/program"),
            ("launch_app", "-h"),
            ("launch_app", " -h"),
            ("focus_window", "  "),
            ("focus_window", "foo\nbar"),
        ] {
            assert!(matches!(
                launcher(intent, target),
                Err(ControlError::InvalidRequest(_))
            ));
        }
    }

    #[test]
    fn focus_window_prefers_app_or_title_suffix_over_incidental_substring() {
        let candidates = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Working on RustGIS bug - AI Client".into(),
                app: Some("AIClient".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Untitled - RustGIS".into(),
                app: Some("eframe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&candidates, "RustGIS"),
            FocusMatch::Unique(&candidates[1])
        );

        let editor_candidates = vec![
            FocusCandidate {
                id: "0x3".into(),
                title: "Editor tips".into(),
                app: Some("Chrome".into()),
            },
            FocusCandidate {
                id: "0x4".into(),
                title: "Notes - Editor".into(),
                app: Some("Notepad".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&editor_candidates, "Editor"),
            FocusMatch::Unique(&editor_candidates[1])
        );
    }

    #[test]
    fn focus_window_prefers_exact_title_and_app_name_over_suffix() {
        let candidates = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Notes - RustGIS".into(),
                app: Some("Notepad".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Workspace".into(),
                app: Some("RustGIS.exe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&candidates, "RustGIS"),
            FocusMatch::Unique(&candidates[1])
        );

        assert_eq!(
            pick_focus_window(&candidates, "Notes - RustGIS"),
            FocusMatch::Unique(&candidates[0])
        );
    }

    #[test]
    fn focus_window_reports_ambiguity_when_multiple_windows_tie_at_best_tier() {
        let suffix_tie = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Doc A - Editor".into(),
                app: Some("App".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Doc B - Editor".into(),
                app: Some("App".into()),
            },
        ];
        match pick_focus_window(&suffix_tie, "Editor") {
            FocusMatch::Ambiguous(matches) => {
                assert_eq!(matches.len(), 2);
                let message = format_ambiguous("Editor", &matches);
                assert!(message.contains("Doc A - Editor"), "{message}");
                assert!(message.contains("Doc B - Editor"), "{message}");
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }

        let substring_tie = vec![
            FocusCandidate {
                id: "0x3".into(),
                title: "Editor tips - Browser".into(),
                app: Some("Browser".into()),
            },
            FocusCandidate {
                id: "0x4".into(),
                title: "Editor guide - Browser".into(),
                app: Some("Browser".into()),
            },
        ];
        assert!(matches!(
            pick_focus_window(&substring_tie, "Editor"),
            FocusMatch::Ambiguous(ref m) if m.len() == 2
        ));
        assert_eq!(
            pick_focus_window(&substring_tie, "Missing"),
            FocusMatch::None
        );
    }
}
