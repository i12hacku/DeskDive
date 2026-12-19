//! Shared window-ranking and cross-platform metadata helpers for `focus_window`.

use crate::desktop::WindowInfo;

/// Visible top-level window descriptor used for `focus_window` ranking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusCandidate {
    pub id: String,
    pub title: String,
    pub app: Option<String>,
}

impl From<&WindowInfo> for FocusCandidate {
    fn from(window: &WindowInfo) -> Self {
        Self {
            id: window.id.clone(),
            title: window.title.clone(),
            app: window.app.clone(),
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
    if let Some(stem) = strip_exe_suffix(app)
        && stem.eq_ignore_ascii_case(target)
    {
        return true;
    }
    // X11 WM_CLASS is often "instance.Class" (e.g. "rustgis.RustGIS").
    app.split('.')
        .any(|segment| !segment.is_empty() && segment.eq_ignore_ascii_case(target))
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

/// Rank visible window candidates so an exact ID/title, app/process name, or
/// title suffix wins over incidental substring matches (for example another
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
        {
            Some(1)
        } else if !title.is_empty() && title_suffix_matches(title, target) {
            Some(2)
        } else if (!title.is_empty() && title.to_lowercase().contains(&needle))
            || candidate
                .app
                .as_deref()
                .is_some_and(|app| app.to_lowercase().contains(&needle))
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
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            FocusCandidate {
                id: "0x1001".into(),
                title: "Debugging chrome focus bug".into(),
                app: Some("WindowsTerminal.exe".into()),
            },
            FocusCandidate {
                id: "0x1002".into(),
                title: "Docs - Google Chrome".into(),
                app: Some("chrome.exe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&browser_candidates, "chrome"),
            FocusMatch::Unique(&browser_candidates[1])
        );

        let rustgis_candidates = vec![
            FocusCandidate {
                id: "0x2001".into(),
                title: "Working on RustGIS bug - Visual Studio Code".into(),
                app: Some("Code.exe".into()),
            },
            FocusCandidate {
                id: "0x2002".into(),
                title: "Workspace".into(),
                app: Some("RustGIS.exe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&rustgis_candidates, "RustGIS"),
            FocusMatch::Unique(&rustgis_candidates[1])
        );
    }

    #[test]
    fn focus_window_prefers_exact_title_over_app_and_app_over_suffix_and_substring() {
        let candidates = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Notes - RustGIS".into(),
                app: Some("notepad.exe".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Workspace".into(),
                app: Some("RustGIS.exe".into()),
            },
            FocusCandidate {
                id: "0x3".into(),
                title: "RustGIS notes".into(),
                app: Some("WindowsTerminal.exe".into()),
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
        // Suffix beats incidental substring when no exact title or app matches.
        let suffix_vs_substring = vec![
            FocusCandidate {
                id: "0x4".into(),
                title: "Editor tips".into(),
                app: Some("chrome.exe".into()),
            },
            FocusCandidate {
                id: "0x5".into(),
                title: "Notes - Editor".into(),
                app: Some("notepad.exe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&suffix_vs_substring, "Editor"),
            FocusMatch::Unique(&suffix_vs_substring[1])
        );
    }

    #[test]
    fn focus_window_tier3_matches_substring_in_title_or_app_name() {
        let candidates = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Inbox".into(),
                app: Some("thunderbird.exe".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Untitled".into(),
                app: Some("notepad.exe".into()),
            },
        ];
        assert_eq!(
            pick_focus_window(&candidates, "thunder"),
            FocusMatch::Unique(&candidates[0])
        );
    }

    #[test]
    fn focus_window_reports_ambiguity_when_multiple_windows_tie_at_best_tier() {
        let suffix_tie = vec![
            FocusCandidate {
                id: "0x1".into(),
                title: "Doc A - Editor".into(),
                app: Some("editor.exe".into()),
            },
            FocusCandidate {
                id: "0x2".into(),
                title: "Doc B - Editor".into(),
                app: Some("editor.exe".into()),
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
                app: Some("chrome.exe".into()),
            },
            FocusCandidate {
                id: "0x4".into(),
                title: "Editor guide - Browser".into(),
                app: Some("chrome.exe".into()),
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
                FocusCandidate {
                    id: "42".into(),
                    title: "My   Window\tTitle  ".into(),
                    app: Some("rustgis.RustGIS".into()),
                },
                FocusCandidate {
                    id: "67108871".into(),
                    title: "Top Panel".into(),
                    app: None,
                },
                FocusCandidate {
                    id: "100".into(),
                    title: "   Leading  and\ttabbed".into(),
                    app: Some("Navigator.firefox".into()),
                },
            ]
        );
        assert_eq!(
            pick_focus_window(&parsed, "42"),
            FocusMatch::Unique(&parsed[0])
        );
        assert_eq!(
            pick_focus_window(&parsed, "My   Window\tTitle"),
            FocusMatch::Unique(&parsed[0])
        );
        assert_eq!(format_wmctrl_window_id("42"), "0x2a");
    }
}
