//! Rules for windows as they open, by app, title and tag: which workspace
//! they go to, how large and where, and how they are kept.

use meridian_config::groups;

/// What a rule does to the windows it matches; what it leaves out stays as
/// it would be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowRule {
    /// Matched whole, whatever the case; empty matches every app.
    pub app_id: String,
    /// Found anywhere in the title; empty matches every title.
    pub title: String,
    /// Matched whole: the tag the app gives the window over
    /// xdg-toplevel-tag, which stays as its title changes; empty matches
    /// every window.
    pub tag: String,
    /// Counted from one.
    pub workspace: Option<usize>,
    /// Of what the client draws, the titlebar aside.
    pub size: Option<(i32, i32)>,
    /// From the top left corner of what the output leaves windows.
    pub position: Option<(i32, i32)>,
    pub maximized: bool,
    pub above: bool,
    pub sticky: bool,
    /// Below one.
    pub opacity: Option<f64>,
    /// Meridian's titlebar on it, or none, whatever the client asks for.
    pub titlebar: Option<bool>,
    /// Meridian's shadow and corners on it, or none, whatever it looks
    /// like.
    pub shadow: Option<bool>,
    /// Black in screenshots, recordings and screen sharing.
    pub hidden_from_captures: bool,
}

/// The least opacity a rule can give, so a window is never lost.
const LEAST_OPACITY: f64 = 0.1;

impl WindowRule {
    pub(crate) fn matches(&self, app_id: &str, title: &str, tag: &str) -> bool {
        (self.app_id.is_empty() || self.app_id.eq_ignore_ascii_case(app_id))
            && title.contains(&self.title)
            && (self.tag.is_empty() || self.tag == tag)
    }

    fn from_kept(kept: &groups::WindowRule) -> Self {
        let pair = |first: Option<i32>, second: Option<i32>| Some((first?, second?));
        Self {
            app_id: kept.app_id.clone(),
            title: kept.title.clone(),
            tag: kept.tag.clone(),
            workspace: kept
                .workspace
                .filter(|&number| number > 0)
                .and_then(|number| usize::try_from(number).ok()),
            size: pair(kept.width, kept.height).filter(|&(width, height)| width > 0 && height > 0),
            position: pair(kept.x, kept.y),
            maximized: kept.maximized,
            above: kept.above,
            sticky: kept.sticky,
            opacity: kept
                .opacity
                .filter(|&opacity| opacity < 1.0)
                .map(|opacity| opacity.max(LEAST_OPACITY)),
            titlebar: kept.titlebar,
            shadow: kept.shadow,
            hidden_from_captures: kept.hidden_from_captures,
        }
    }
}

/// The rules of the window rules' file.
pub fn read_window_rules(kept: &groups::WindowRules) -> Vec<WindowRule> {
    kept.rules.iter().map(WindowRule::from_kept).collect()
}

/// Every rule matching a window, taken together: later rules over earlier
/// ones where both say.
pub fn window_rule(
    rules: &[WindowRule],
    app_id: &str,
    title: &str,
    tag: &str,
) -> Option<WindowRule> {
    rules
        .iter()
        .filter(|rule| rule.matches(app_id, title, tag))
        .cloned()
        .reduce(|earlier, later| WindowRule {
            workspace: later.workspace.or(earlier.workspace),
            size: later.size.or(earlier.size),
            position: later.position.or(earlier.position),
            maximized: later.maximized || earlier.maximized,
            above: later.above || earlier.above,
            sticky: later.sticky || earlier.sticky,
            opacity: later.opacity.or(earlier.opacity),
            titlebar: later.titlebar.or(earlier.titlebar),
            shadow: later.shadow.or(earlier.shadow),
            hidden_from_captures: later.hidden_from_captures || earlier.hidden_from_captures,
            ..later
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_is_kept_within_what_a_rule_can_do() {
        let kept = groups::WindowRules {
            rules: vec![
                groups::WindowRule {
                    app_id: "org.example.Chat".to_owned(),
                    workspace: Some(3),
                    width: Some(800),
                    above: true,
                    opacity: Some(0.05),
                    ..groups::WindowRule::default()
                },
                groups::WindowRule {
                    title: "Picture".to_owned(),
                    workspace: Some(0),
                    width: Some(0),
                    height: Some(300),
                    x: Some(-20),
                    y: Some(40),
                    opacity: Some(1.0),
                    titlebar: Some(false),
                    ..groups::WindowRule::default()
                },
            ],
        };
        let read = read_window_rules(&kept);
        assert_eq!(
            read[0],
            WindowRule {
                app_id: "org.example.Chat".to_owned(),
                workspace: Some(3),
                above: true,
                opacity: Some(LEAST_OPACITY),
                ..WindowRule::default()
            }
        );
        assert_eq!(
            read[1],
            WindowRule {
                title: "Picture".to_owned(),
                position: Some((-20, 40)),
                titlebar: Some(false),
                ..WindowRule::default()
            }
        );
    }

    #[test]
    fn matching_rules_add_up_later_ones_winning() {
        let rules = [
            WindowRule {
                app_id: "org.example.Chat".to_owned(),
                workspace: Some(2),
                sticky: true,
                ..WindowRule::default()
            },
            WindowRule {
                title: "Call".to_owned(),
                workspace: Some(4),
                size: Some((400, 300)),
                ..WindowRule::default()
            },
            WindowRule {
                app_id: "org.example.Other".to_owned(),
                above: true,
                ..WindowRule::default()
            },
        ];
        let rule = window_rule(&rules, "ORG.example.chat", "Call with a friend", "").unwrap();
        assert_eq!(rule.workspace, Some(4));
        assert_eq!(rule.size, Some((400, 300)));
        assert!(rule.sticky && !rule.above);
        assert_eq!(
            window_rule(&rules, "org.example.Chat", "Messages", "")
                .unwrap()
                .workspace,
            Some(2)
        );
        assert!(window_rule(&rules, "org.example.Mail", "Inbox", "").is_none());
    }

    #[test]
    fn a_rule_with_a_tag_matches_only_windows_given_it() {
        let rules = [WindowRule {
            app_id: "org.example.Mail".to_owned(),
            tag: "composer".to_owned(),
            above: true,
            ..WindowRule::default()
        }];
        let matched = |title, tag| window_rule(&rules, "org.example.Mail", title, tag).is_some();
        assert!(matched("New Message", "composer"));
        assert!(matched("Re: Lunch", "composer"));
        assert!(!matched("Inbox", "main window"));
        assert!(!matched("Inbox", ""));
    }
}
