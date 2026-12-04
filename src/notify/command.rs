//! The `command` backend: a program of the user's, run directly (split like
//! `agent`) with the notification in `PLETE_NOTIFY_TITLE`,
//! `PLETE_NOTIFY_SUBTITLE`, `PLETE_NOTIFY_BODY`, `PLETE_NOTIFY_URL` and
//! `PLETE_NOTIFY_EMOJI` (the one `[notify.emoji]` and the defaults give).
//!
//! `[notify] command` names it for `via = ["command"]`; `$PLETE_NOTIFY_CMD`,
//! in the process that sends, runs in place of the `desktop` backend, for
//! tests and for anyone who wants notifications somewhere else.

use anyhow::{bail, Result};

use crate::config::split_command;

use super::{
    one_line, openable_url, run,
    style::{self, Emoji},
    Event, Invocation, Notifier, Tokens, BODY_MAX, TITLE_MAX,
};

pub struct Command {
    /// Its name in `via`: `command`, or `desktop` when it stands in for it.
    pub name: &'static str,
    pub command: String,
    pub emoji: Emoji,
}

impl Notifier for Command {
    fn name(&self) -> &str {
        self.name
    }

    fn send(&self, event: &Event, _: &dyn Tokens) -> Result<()> {
        let Some(run_it) = invocation(event, &self.command, &self.emoji) else {
            bail!("the notify command is empty");
        };
        run(&run_it);
        Ok(())
    }
}

fn invocation(event: &Event, command: &str, emoji: &Emoji) -> Option<Invocation> {
    let argv = split_command(command);
    if argv.is_empty() {
        return None;
    }
    let url = event.link.as_deref().filter(|u| openable_url(u));
    let env = [
        ("PLETE_NOTIFY_TITLE", one_line(&event.title, TITLE_MAX)),
        (
            "PLETE_NOTIFY_SUBTITLE",
            event
                .subtitle
                .as_deref()
                .map(|s| one_line(s, TITLE_MAX))
                .unwrap_or_default(),
        ),
        ("PLETE_NOTIFY_BODY", one_line(&event.body, BODY_MAX)),
        ("PLETE_NOTIFY_URL", url.unwrap_or_default().to_string()),
        ("PLETE_NOTIFY_EMOJI", style::format(event, emoji).emoji),
    ];
    Some(Invocation {
        argv,
        env: env.map(|(k, v)| (k.to_string(), v)).to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_gets_the_notification_in_its_environment() {
        let n = Event {
            title: "t".into(),
            subtitle: Some("sub".into()),
            body: "b\nmore".into(),
            link: Some("file:///etc/passwd".into()),
            ..Event::default()
        };
        let run = invocation(&n, "/bin/stub --flag", &Emoji::new()).unwrap();
        assert_eq!(run.argv, ["/bin/stub", "--flag"]);
        let get = |k: &str| {
            run.env
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PLETE_NOTIFY_TITLE"), Some("t"));
        assert_eq!(get("PLETE_NOTIFY_SUBTITLE"), Some("sub"));
        assert_eq!(get("PLETE_NOTIFY_BODY"), Some("b more"));
        // Not a web page: never opened.
        assert_eq!(get("PLETE_NOTIFY_URL"), Some(""));
        // No kind of the table: the fallback emoji.
        assert_eq!(get("PLETE_NOTIFY_EMOJI"), Some("🔔"));
        assert_eq!(run.env.len(), 5);
        assert!(invocation(&n, "  ", &Emoji::new()).is_none());
    }

    #[test]
    fn the_emoji_is_the_one_the_config_gives() {
        let n = Event {
            kind: "question".into(),
            ..Event::default()
        };
        let emoji = Emoji::from([("question".to_string(), "🤔".to_string())]);
        let run = invocation(&n, "/bin/stub", &emoji).unwrap();
        assert!(run
            .env
            .contains(&("PLETE_NOTIFY_EMOJI".to_string(), "🤔".to_string())));
    }
}
