//! Shared window-ranking and cross-platform metadata helpers for `focus_window`.

use crate::desktop::WindowInfo;

/// Visible top-level window descriptor used for `focus_window` ranking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusCandidate {
    pub id: String,
    pub title: String,
    pub app: Option<String>,
    /// Platform window class name when distinct from `app` (for example Win32
    /// `MozillaWindowClass` alongside `firefox.exe`, preserving compatibility
    /// with `Observation.active_window.app` on Windows).
    pub class: Option<String>,
}

impl From<&WindowInfo> for FocusCandidate {
    fn from(window: &WindowInfo) -> Self {
        Self {
            id: window.id.clone(),
            title: window.title.clone(),
            app: window.app.clone(),
            class: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusMatch<'a> {
    Unique(&'a FocusCandidate),
    Ambiguous(Vec<&'a FocusCandidate>),
    None,
}

fn strip_exe_suffix(name: &str) -> Option<&str> {
    let suffix_start = name.len().checked_sub(4)?;
    name.as_bytes()[suffix_start..]
        .eq_ignore_ascii_case(b".exe")
        .then(|| &name[..suffix_start])
}

/// Extract the executable filename from a Windows or POSIX image path
/// (for example `C:\Program Files\Google\Chrome\Application\chrome.exe` -> `chrome.exe`).
pub fn executable_basename(path: &str) -> Option<String> {
    path.trim_end_matches('\0')
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn app_matches(app: &str, target: &str) -> bool {
    let app = app.trim();
    if app.eq_ignore_ascii_case(target) {
        return true;
    }
    if let Some(stem) = strip_exe_suffix(app) {
        // Windows executables (for example `Acme.Editor.Helper.exe`) match only
        // by full executable name or full stem — never by X11 dot segments.
        return stem.eq_ignore_ascii_case(target);
    }
    // X11 WM_CLASS is formatted as two dot-separated tokens: "instance.Class"
    // (for example "rustgis.RustGIS" or "Navigator.firefox").
    if let Some((instance, class)) = app.split_once('.')
        && !class.contains('.')
    {
        return (!instance.is_empty() && instance.eq_ignore_ascii_case(target))
            || (!class.is_empty() && class.eq_ignore_ascii_case(target));
    }
    false
}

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

/// Rank visible window candidates so an exact ID/title, app/process/class name,
/// or title suffix wins over incidental substring matches (for example another
/// app whose title mentions the target), and ties at the best tier are
/// reported as ambiguous.
pub fn pick_focus_window<'a>(candidates: &'a [FocusCandidate], target: &str) -> FocusMatch<'a> {
    let target = target.trim();
    if target.is_empty() {
        return FocusMatch::None;
    }
    let needle = target.to_lowercase();
    let mut best_tier: Option<u8> = None;
    let mut matches: Vec<&'a FocusCandidate> = Vec::new();

    for candidate in candidates {
        let title = candidate.title.trim();
        let tier = if candidate.id.eq_ignore_ascii_case(target)
            || (!title.is_empty() && title.eq_ignore_ascii_case(target))
        {
            Some(0)
        } else if candidate
            .app
            .as_deref()
            .is_some_and(|app| app_matches(app, target))
            || candidate
                .class
                .as_deref()
                .is_some_and(|class| class.trim().eq_ignore_ascii_case(target))
        {
            Some(1)
        } else if !title.is_empty() && title_suffix_matches(title, target) {
            Some(2)
        } else if (!title.is_empty() && title.to_lowercase().contains(&needle))
            || candidate
                .app
                .as_deref()
                .is_some_and(|app| app.to_lowercase().contains(&needle))
            || candidate
                .class
                .as_deref()
                .is_some_and(|class| class.to_lowercase().contains(&needle))
        {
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

pub fn format_ambiguous(target: &str, matches: &[&FocusCandidate]) -> String {
    let listed: Vec<String> = matches
        .iter()
        .take(5)
        .map(|candidate| format!("\"{}\" (id: {})", candidate.title, candidate.id))
        .collect();
    let extra = if matches.len() > 5 {
        format!(" (+{} more)", matches.len() - 5)
    } else {
        String::new()
    };
    format!(
        "Ambiguous focus_window target \"{target}\"; matching windows: {}{extra}. Pass a more exact window title or window ID.",
        listed.join(", ")
    )
}

/// Normalize hexadecimal X11 window IDs from `wmctrl -lx` (`0x0000002a`) to
/// decimal (`42`) so they match `Observation.active_window.id` on X11.
pub fn normalize_x11_window_id(raw: &str) -> String {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X"))
        && let Ok(value) = u64::from_str_radix(hex, 16)
    {
        return value.to_string();
    }
    raw.to_string()
}

/// Format a normalized decimal X11 window ID for `wmctrl -i -a <id>`.
pub fn format_wmctrl_window_id(id: &str) -> String {
    if let Ok(value) = id.parse::<u64>() {
        return format!("0x{value:x}");
    }
    id.to_string()
}

fn take_field(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed.find([' ', '\t']).unwrap_or(trimmed.len());
    Some((&trimmed[..end], &trimmed[end..]))
}

/// Parse `wmctrl -lx` output into normalized `FocusCandidate` entries,
/// converting hex window IDs to decimal and preserving exact title whitespace
/// (repeated spaces and tabs) after the single delimiter following the host.
pub fn parse_wmctrl_list(output: &str) -> Vec<FocusCandidate> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let (raw_id, rest) = take_field(line)?;
            let (_desktop, rest) = take_field(rest)?;
            let (wm_class, rest) = take_field(rest)?;
            let (_host, rest) = take_field(rest)?;
            let title = rest
                .strip_prefix(' ')
                .or_else(|| rest.strip_prefix('\t'))
                .unwrap_or(rest);
            if title.trim().is_empty() {
                return None;
            }
            Some(FocusCandidate {
                id: normalize_x11_window_id(raw_id),
                title: title.to_string(),
                app: (wm_class != "N/A").then(|| wm_class.to_string()),
                class: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, title: &str, app: Option<&str>, class: Option<&str>) -> FocusCandidate {
        FocusCandidate {
            id: id.into(),
            title: title.into(),
            app: app.map(str::to_owned),
            class: class.map(str::to_owned),
        }
    }

    #[test]
    fn executable_basename_extracts_windows_and_posix_process_names() {
        assert_eq!(
            executable_basename(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            Some("chrome.exe".into())
        );
        assert_eq!(
            executable_basename("C:\\Users\\dev\\target\\release\\RustGIS.exe\0"),
            Some("RustGIS.exe".into())
        );
        assert_eq!(
            executable_basename("C:\\Windows\\notepad.EXE\0"),
            Some("notepad.EXE".into())
        );
        assert_eq!(
            executable_basename("/usr/bin/firefox"),
            Some("firefox".into())
        );
        assert_eq!(executable_basename(""), None);
    }

    #[test]
    fn focus_window_ranks_realistic_windows_process_metadata_above_substrings() {
        let browser_candidates = vec![
            candidate(
                "0x1001",
                "Debugging chrome focus bug",
                Some("WindowsTerminal.exe"),
                Some("CASCADIA_HOSTING_WINDOW_CLASS"),
            ),
            candidate(
                "0x1002",
                "Docs - Google Chrome",
                Some("chrome.exe"),
                Some("Chrome_WidgetWin_1"),
            ),
        ];
        assert_eq!(
            pick_focus_window(&browser_candidates, "chrome"),
            FocusMatch::Unique(&browser_candidates[1])
        );

        let rustgis_candidates = vec![
            candidate(
                "0x2001",
                "Working on RustGIS bug - Visual Studio Code",
                Some("Code.exe"),
                Some("Chrome_WidgetWin_1"),
            ),
            candidate("0x2002", "Workspace", Some("RustGIS.exe"), Some("eframe")),
        ];
        assert_eq!(
            pick_focus_window(&rustgis_candidates, "RustGIS"),
            FocusMatch::Unique(&rustgis_candidates[1])
        );
    }

    #[test]
    fn windows_executable_does_not_split_on_dots_for_tier1_app_match() {
        let candidates = vec![
            candidate(
                "0x1",
                "Helper Status",
                Some("Acme.Editor.Helper.exe"),
                Some("HelperWindow"),
            ),
            candidate(
                "0x2",
                "Notes - Editor",
                Some("writer.exe"),
                Some("WriterMain"),
            ),
        ];
        // Full executable stem is "Acme.Editor.Helper", not "Editor", so
        // the Tier 2 title suffix on "Notes - Editor" wins over the Tier 3
        // app-name substring in "Acme.Editor.Helper.exe".
        assert_eq!(
            pick_focus_window(&candidates, "Editor"),
            FocusMatch::Unique(&candidates[1])
        );
        // Full executable stem and full executable name still match at Tier 1.
        assert_eq!(
            pick_focus_window(&candidates, "Acme.Editor.Helper"),
            FocusMatch::Unique(&candidates[0])
        );
        assert_eq!(
            pick_focus_window(&candidates, "Acme.Editor.Helper.exe"),
            FocusMatch::Unique(&candidates[0])
        );
    }

    #[test]
    fn windows_candidates_preserve_class_name_matching_alongside_executable_name() {
        let candidates = vec![
            candidate(
                "0x1",
                "Docs - Mozilla Firefox",
                Some("firefox.exe"),
                Some("MozillaWindowClass"),
            ),
            candidate(
                "0x2",
                "Terminal",
                Some("WindowsTerminal.exe"),
                Some("CASCADIA_HOSTING_WINDOW_CLASS"),
            ),
        ];
        // Both executable stem and observed Win32 class name match Firefox at Tier 1.
        assert_eq!(
            pick_focus_window(&candidates, "firefox"),
            FocusMatch::Unique(&candidates[0])
        );
        assert_eq!(
            pick_focus_window(&candidates, "MozillaWindowClass"),
            FocusMatch::Unique(&candidates[0])
        );
    }

    #[test]
    fn focus_window_prefers_exact_title_over_app_and_app_over_suffix_and_substring() {
        let candidates = vec![
            candidate("0x1", "Notes - RustGIS", Some("notepad.exe"), None),
            candidate("0x2", "Workspace", Some("RustGIS.exe"), Some("eframe")),
            candidate("0x3", "RustGIS notes", Some("WindowsTerminal.exe"), None),
        ];
        assert_eq!(
            pick_focus_window(&candidates, "RustGIS"),
            FocusMatch::Unique(&candidates[1])
        );
        assert_eq!(
            pick_focus_window(&candidates, "Notes - RustGIS"),
            FocusMatch::Unique(&candidates[0])
        );
        let suffix_vs_substring = vec![
            candidate("0x4", "Editor tips", Some("chrome.exe"), None),
            candidate("0x5", "Notes - Editor", Some("notepad.exe"), None),
        ];
        assert_eq!(
            pick_focus_window(&suffix_vs_substring, "Editor"),
            FocusMatch::Unique(&suffix_vs_substring[1])
        );
    }

    #[test]
    fn focus_window_tier3_matches_substring_in_title_app_or_class_name() {
        let candidates = vec![
            candidate(
                "0x1",
                "Inbox",
                Some("thunderbird.exe"),
                Some("MozillaMailClass"),
            ),
            candidate("0x2", "Untitled", Some("notepad.exe"), Some("Notepad")),
        ];
        assert_eq!(
            pick_focus_window(&candidates, "thunder"),
            FocusMatch::Unique(&candidates[0])
        );
        assert_eq!(
            pick_focus_window(&candidates, "MozillaMail"),
            FocusMatch::Unique(&candidates[0])
        );
    }

    #[test]
    fn focus_window_reports_ambiguity_with_candidate_ids_when_windows_tie() {
        let identical_titles = vec![
            candidate("0x10", "Untitled", Some("notepad.exe"), Some("Notepad")),
            candidate("0x20", "Untitled", Some("notepad.exe"), Some("Notepad")),
        ];
        match pick_focus_window(&identical_titles, "Untitled") {
            FocusMatch::Ambiguous(matches) => {
                assert_eq!(matches.len(), 2);
                let message = format_ambiguous("Untitled", &matches);
                assert!(message.contains("\"Untitled\" (id: 0x10)"), "{message}");
                assert!(message.contains("\"Untitled\" (id: 0x20)"), "{message}");
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }

        let substring_tie = vec![
            candidate("0x3", "Editor tips - Browser", Some("chrome.exe"), None),
            candidate("0x4", "Editor guide - Browser", Some("chrome.exe"), None),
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

    #[test]
    fn parse_wmctrl_list_normalizes_hex_ids_and_preserves_title_whitespace() {
        let sample = "\
0x0000002a  0 rustgis.RustGIS       workstation My   Window\tTitle  \n\
0x04000007 -1 N/A                   N/A Top Panel\r\n\
0x00000064  0 Navigator.firefox     host-1    Leading  and\ttabbed\n\
0x00000065  0 empty.Empty           host-1    \n";

        let parsed = parse_wmctrl_list(sample);
        assert_eq!(
            parsed,
            vec![
                candidate("42", "My   Window\tTitle  ", Some("rustgis.RustGIS"), None),
                candidate("67108871", "Top Panel", None, None),
                candidate(
                    "100",
                    "   Leading  and\ttabbed",
                    Some("Navigator.firefox"),
                    None,
                ),
            ]
        );
        assert_eq!(
            pick_focus_window(&parsed, "42"),
            FocusMatch::Unique(&parsed[0])
        );
        assert_eq!(
            pick_focus_window(&parsed, "RustGIS"),
            FocusMatch::Unique(&parsed[0])
        );
        assert_eq!(
            pick_focus_window(&parsed, "firefox"),
            FocusMatch::Unique(&parsed[2])
        );
        assert_eq!(
            pick_focus_window(&parsed, "My   Window\tTitle"),
            FocusMatch::Unique(&parsed[0])
        );
        assert_eq!(format_wmctrl_window_id("42"), "0x2a");
    }
}
