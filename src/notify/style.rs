//! How a notification reads: one table of `kind → emoji + label`, the single
//! source for every backend, and [`format`], which renders an [`Event`] as
//! its title, one line of detail and the link to follow.
//!
//! `[notify.emoji]` overrides any row's emoji (`""` drops it).

use std::collections::BTreeMap;

use super::Event;

/// `[notify.emoji]`: a kind's name from [`KINDS`] to the emoji shown for it.
pub type Emoji = BTreeMap<String, String>;

/// The longest line, in characters.
const LINE_MAX: usize = 140;

/// Used for a kind the table does not know.
const FALLBACK: &str = "🔔";

/// One row of the table: the name `[notify.emoji]` takes, its emoji, and
/// the event kinds it covers.
pub const KINDS: &[(&str, &str, &[&str])] = &[
    ("question", "❓", &["question"]),
    ("signoff", "🙋", &["signoff"]),
    ("done", "✅", &["done"]),
    ("blocked", "🚧", &["blocked"]),
    ("stuck", "🚧", &["stuck"]),
    ("review", "👀", &["review"]),
    ("ci", "🔴", &["ci", "ci_failed"]),
    ("mention", "💬", &["mention"]),
    ("release", "🚀", &["release"]),
    ("budget", "🧾", &["budget"]),
];

/// What `[notify.emoji]` may name besides [`KINDS`].
const OTHER: &str = "other";

/// Whether `emoji` has only keys it may.
pub fn check(emoji: &Emoji) -> Result<(), String> {
    for key in emoji.keys() {
        if key != OTHER && !KINDS.iter().any(|(name, _, _)| name == key) {
            let valid: Vec<&str> = KINDS
                .iter()
                .map(|(name, _, _)| *name)
                .chain([OTHER])
                .collect();
            return Err(format!(
                "[notify.emoji] {key}: not a kind of notification (one of {})",
                valid.join(", ")
            ));
        }
    }
    Ok(())
}

/// What a backend shows of an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// `<emoji> <label>`.
    pub title: String,
    /// The one key fact: the first line of the body, cut.
    pub line: String,
    /// Where to follow it: the PR, else the plete or web link, else the
    /// command that shows it. Never empty.
    pub link: String,
    /// The emoji alone, for the `command` backend.
    pub emoji: String,
}

impl Rendered {
    /// The title and the line as one text, for a preview.
    pub fn text(&self) -> String {
        match self.line.is_empty() {
            true => self.title.clone(),
            false => format!("{}: {}", self.title, self.line),
        }
    }
}

/// `event`, rendered with `emoji` over the defaults.
pub fn format(event: &Event, emoji: &Emoji) -> Rendered {
    let row = KINDS
        .iter()
        .find(|(_, _, kinds)| kinds.contains(&event.kind.as_str()));
    let (name, default) = row.map_or((OTHER, FALLBACK), |(name, emoji, _)| (name, emoji));
    let emoji = emoji.get(name).map_or(default, String::as_str).to_string();
    let task = event.task.as_deref().filter(|t| !t.is_empty());
    let label = match (name, task) {
        ("question", Some(task)) => format!("question from {task}"),
        ("question", None) => "question".into(),
        ("signoff", _) => "needs your sign-off".into(),
        ("done", Some(task)) => format!("{task} done"),
        ("done", None) => "done".into(),
        ("blocked" | "stuck", Some(task)) => format!("{task} {name}"),
        ("blocked" | "stuck", None) => name.into(),
        ("review", _) => "review needs you".into(),
        ("ci", _) => format!("CI failing on {}", pr_name(event)),
        ("mention", _) => "mention".into(),
        ("release", _) => "released".into(),
        ("budget", Some(task)) => format!("{task} budget paused"),
        ("budget", None) => "budget paused".into(),
        _ => event.title.trim().to_string(),
    };
    let title = match emoji.is_empty() {
        true => label,
        false => format!("{emoji} {label}"),
    };
    Rendered {
        title,
        line: line(&event.body),
        link: link(event),
        emoji,
    }
}

/// `#41` for a PR at `…/pull/41`; else what the event says it is about.
fn pr_name(event: &Event) -> String {
    let number = event
        .pr
        .as_deref()
        .and_then(|url| url.trim_end_matches('/').rsplit('/').next())
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    match number {
        Some(n) => format!("#{n}"),
        None => event
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("a PR")
            .to_string(),
    }
}

/// The first line of `body` with something on it, cut to [`LINE_MAX`].
fn line(body: &str) -> String {
    let first = body.lines().map(str::trim).find(|l| !l.is_empty());
    let first = first.unwrap_or_default();
    match first.chars().count() > LINE_MAX {
        true => {
            let cut: String = first.chars().take(LINE_MAX - 1).collect();
            format!("{}…", cut.trim_end())
        }
        false => first.to_string(),
    }
}

/// The PR, else the link the event has, else the command that shows what
/// it is about.
fn link(event: &Event) -> String {
    fn non_empty(s: &Option<String>) -> Option<&str> {
        s.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    if let Some(url) = non_empty(&event.pr).or(non_empty(&event.link)) {
        return url.to_string();
    }
    // `r41/user` is report 41 again, escalated.
    let report = event
        .reference
        .as_deref()
        .and_then(|r| r.split('/').next())
        .filter(|r| {
            r.strip_prefix(['r', 'm'])
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        });
    match (report, event.task.as_deref().filter(|t| !t.is_empty())) {
        (Some(reference), _) => format!("plete show {reference}"),
        (None, Some(task)) => format!("plete task last {task}"),
        (None, None) => "plete brief".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str) -> Event {
        Event {
            kind: kind.into(),
            task: Some("fix-login".into()),
            title: "plete: old title".into(),
            body: "ship it now?".into(),
            ..Event::default()
        }
    }

    #[test]
    fn every_kind_has_its_emoji_and_title() {
        let mut ci = event("ci");
        ci.pr = Some("https://github.com/o/r/pull/7".into());
        let expected = [
            ("question", "❓ question from fix-login"),
            ("signoff", "🙋 needs your sign-off"),
            ("done", "✅ fix-login done"),
            ("blocked", "🚧 fix-login blocked"),
            ("stuck", "🚧 fix-login stuck"),
            ("review", "👀 review needs you"),
            ("mention", "💬 mention"),
            ("release", "🚀 released"),
            ("budget", "🧾 fix-login budget paused"),
        ];
        assert_eq!(expected.len() + 1, KINDS.len());
        for (kind, title) in expected {
            assert_eq!(format(&event(kind), &Emoji::new()).title, title, "{kind}");
        }
        assert_eq!(
            format(&ci, &Emoji::new()).title,
            "🔴 CI failing on #7".to_string()
        );
        // The github watch's own name for it.
        ci.kind = "ci_failed".into();
        assert_eq!(format(&ci, &Emoji::new()).title, "🔴 CI failing on #7");
    }

    #[test]
    fn an_unknown_kind_keeps_its_title_with_the_fallback_emoji() {
        let r = format(&event("action"), &Emoji::new());
        assert_eq!(r.title, "🔔 plete: old title");
    }

    #[test]
    fn the_config_overrides_an_emoji_and_may_drop_it() {
        let mut emoji = Emoji::new();
        emoji.insert("question".into(), "🤔".into());
        emoji.insert("done".into(), String::new());
        emoji.insert("other".into(), "📣".into());
        assert_eq!(
            format(&event("question"), &emoji).title,
            "🤔 question from fix-login"
        );
        let done = format(&event("done"), &emoji);
        assert_eq!(done.title, "fix-login done");
        assert_eq!(done.emoji, "");
        assert_eq!(format(&event("x"), &emoji).title, "📣 plete: old title");
        assert!(check(&emoji).is_ok());
        emoji.insert("bogus".into(), "x".into());
        let err = check(&emoji).unwrap_err();
        assert!(err.contains("bogus") && err.contains("question"), "{err}");
    }

    #[test]
    fn the_line_is_the_first_line_cut_on_a_character() {
        let line = |body: &str| {
            format(
                &Event {
                    body: body.into(),
                    ..event("done")
                },
                &Emoji::new(),
            )
            .line
        };
        assert_eq!(line(""), "");
        assert_eq!(line("short"), "short");
        assert_eq!(line("\n  first \nsecond"), "first");
        let exact = "x".repeat(140);
        assert_eq!(line(&exact), exact);
        let long = "é".repeat(141);
        let cut = line(&long);
        assert_eq!(cut.chars().count(), 140);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn the_link_is_the_pr_then_the_link_then_a_command() {
        let mut e = event("question");
        e.reference = Some("r41/user".into());
        assert_eq!(format(&e, &Emoji::new()).link, "plete show r41");
        e.link = Some("plete://report/41".into());
        assert_eq!(format(&e, &Emoji::new()).link, "plete://report/41");
        e.pr = Some("https://github.com/o/r/pull/7".into());
        assert_eq!(
            format(&e, &Emoji::new()).link,
            "https://github.com/o/r/pull/7"
        );
        let bare = Event {
            kind: "question".into(),
            task: Some("t".into()),
            ..Event::default()
        };
        assert_eq!(format(&bare, &Emoji::new()).link, "plete task last t");
        assert_eq!(format(&Event::default(), &Emoji::new()).link, "plete brief");
    }

    #[test]
    fn the_text_is_the_title_and_the_line() {
        let r = format(&event("question"), &Emoji::new());
        assert_eq!(r.text(), "❓ question from fix-login: ship it now?");
        let r = format(
            &Event {
                body: String::new(),
                ..event("question")
            },
            &Emoji::new(),
        );
        assert_eq!(r.text(), "❓ question from fix-login");
    }
}
