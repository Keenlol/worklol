//! Pure decision logic: "should this second count as real work?"
//!
//! Kept free of OS calls so it can be unit-tested on any platform.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// No session running.
    Stopped,
    /// Session running but no target app picked.
    NoTarget,
    /// Target app focused and user recently gave input: time counts.
    Active,
    /// Target app focused, but no input for longer than the idle threshold.
    Idle,
    /// Some other app is focused (e.g. doom scrolling).
    OtherApp,
    /// The user is interacting with our own floating window. Neutral: no time
    /// counts, but it's not treated as "leaving".
    Overlay,
}

impl Activity {
    pub fn counts(self) -> bool {
        matches!(self, Activity::Active)
    }
}

pub struct Inputs<'a> {
    pub running: bool,
    pub target_app: Option<&'a str>,
    /// App name of the focused window, if it could be determined.
    pub focused_app: Option<&'a str>,
    /// True when the focused window belongs to this process.
    pub focused_is_self: bool,
    pub idle_secs: u64,
    pub idle_threshold_secs: u64,
}

pub fn classify(i: &Inputs) -> Activity {
    if !i.running {
        return Activity::Stopped;
    }
    let Some(target) = i.target_app else {
        return Activity::NoTarget;
    };
    if i.focused_is_self {
        return Activity::Overlay;
    }
    match i.focused_app {
        Some(app) if app_matches(app, target) => {
            if i.idle_secs >= i.idle_threshold_secs {
                Activity::Idle
            } else {
                Activity::Active
            }
        }
        _ => Activity::OtherApp,
    }
}

/// Case-insensitive match; also ignores a trailing ".exe" so names coming from
/// different OS APIs still line up.
pub fn app_matches(a: &str, b: &str) -> bool {
    fn norm(s: &str) -> String {
        let s = s.trim().to_lowercase();
        s.strip_suffix(".exe").map(str::to_string).unwrap_or(s)
    }
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base<'a>() -> Inputs<'a> {
        Inputs {
            running: true,
            target_app: Some("CLIPStudioPaint"),
            focused_app: Some("CLIPStudioPaint"),
            focused_is_self: false,
            idle_secs: 0,
            idle_threshold_secs: 90,
        }
    }

    #[test]
    fn active_when_target_focused_and_recent_input() {
        assert_eq!(classify(&base()), Activity::Active);
        assert!(classify(&base()).counts());
    }

    #[test]
    fn idle_after_threshold() {
        let i = Inputs { idle_secs: 90, ..base() };
        assert_eq!(classify(&i), Activity::Idle);
        assert!(!classify(&i).counts());
    }

    #[test]
    fn other_app_does_not_count() {
        let i = Inputs { focused_app: Some("Safari"), ..base() };
        assert_eq!(classify(&i), Activity::OtherApp);
    }

    #[test]
    fn unknown_focus_is_other_app() {
        let i = Inputs { focused_app: None, ..base() };
        assert_eq!(classify(&i), Activity::OtherApp);
    }

    #[test]
    fn overlay_is_neutral() {
        let i = Inputs { focused_is_self: true, ..base() };
        assert_eq!(classify(&i), Activity::Overlay);
    }

    #[test]
    fn stopped_and_no_target() {
        assert_eq!(classify(&Inputs { running: false, ..base() }), Activity::Stopped);
        assert_eq!(classify(&Inputs { target_app: None, ..base() }), Activity::NoTarget);
    }

    #[test]
    fn name_matching_is_forgiving() {
        assert!(app_matches("krita.exe", "Krita"));
        assert!(app_matches(" Photoshop ", "photoshop"));
        assert!(!app_matches("Krita", "Kritaa"));
    }
}
