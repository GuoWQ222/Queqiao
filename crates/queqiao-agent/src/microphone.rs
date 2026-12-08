//! The viewer's microphone on this PC beyond playing it into the virtual microphone (session.rs does that): the virtual
//! microphone made this PC's default microphone when it comes, unless the viewer asks otherwise
//! (`Command::MicrophoneAsDefault`), and put back when the session ends, when the viewer turns that off, and at the
//! next start of an agent that ended in a session (a record file says what to put back). Not when the microphone stops:
//! it stays the default, silent, so that turning the microphone off and on does not move the programs recording (a
//! program that follows the default stopped recording at the second change, 2026-12-08). And who records, told to the
//! viewer (`Message::MicrophoneUse`) on each change while it comes.

use std::path::PathBuf;

use queqiao_audio::{DefaultMicrophone, MicrophoneUsers, VirtualMicrophone};
use queqiao_core::protocol::Message;

/// What the default change was, kept while it lasts.
fn record_path() -> Option<PathBuf> {
    queqiao_core::config_folder()
        .ok()
        .map(|folder| folder.join("microphone_default.txt"))
}

/// The default microphone as a session changed it: put back by [`MadeDefault::put_back`] (with a line for the log), or,
/// when the session ends another way (an error leaves it early), when dropped.
pub(crate) struct MadeDefault(Option<DefaultMicrophone>);

impl MadeDefault {
    /// Puts it back now: the line for the log.
    pub(crate) fn put_back(mut self) -> String {
        self.0
            .take()
            .map(|made| put_back(&made))
            .unwrap_or_default()
    }
}

impl Drop for MadeDefault {
    fn drop(&mut self) {
        if let Some(made) = self.0.take() {
            let _ = put_back(&made);
        }
    }
}

/// Makes the virtual microphone this PC's default microphone: what to put back (None when it failed), and the line for
/// the session's log.
pub(crate) fn make_default(cable: &VirtualMicrophone) -> (Option<MadeDefault>, String) {
    match queqiao_audio::make_default_microphone(&cable.microphone) {
        Ok(made) if made.is_empty() => (
            Some(MadeDefault(Some(made))),
            format!(
                "microphone: \"{}\" was this PC's default microphone already",
                cable.microphone
            ),
        ),
        Ok(made) => {
            if let Some(path) = record_path() {
                let _ = std::fs::write(path, made.to_record());
            }
            let line = format!(
                "microphone: \"{}\" is this PC's default microphone while it comes ({} of the system's defaults changed)",
                cable.microphone,
                made.before.len()
            );
            (Some(MadeDefault(Some(made))), line)
        }
        Err(error) => (
            None,
            format!(
                "microphone: \"{}\" could not be made the default microphone: {error}",
                cable.microphone
            ),
        ),
    }
}

/// Puts back what [`make_default`] changed: the line for the log.
fn put_back(made: &DefaultMicrophone) -> String {
    if made.is_empty() {
        return "microphone: the default microphone was ours before the session: left so".into();
    }
    let line = match queqiao_audio::put_back_default_microphone(made) {
        Ok(0) => "microphone: the default microphone was changed meanwhile: left as it is".into(),
        Ok(back) => {
            format!("microphone: the default microphone put back ({back} of the system's defaults)")
        }
        Err(error) => format!("microphone: putting the default microphone back failed: {error}"),
    };
    // The record is this change's (not one a later session wrote).
    if let Some(path) = record_path()
        && std::fs::read_to_string(&path).is_ok_and(|text| text == made.to_record())
    {
        let _ = std::fs::remove_file(path);
    }
    line
}

/// At the agent's start: a default microphone a session changed and could not put back (the agent ended in it, the PC
/// lost power) goes back now.
pub(crate) fn put_back_left_over() -> Option<String> {
    let path = record_path()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let made = DefaultMicrophone::from_record(&text)?;
    Some(format!("a session before: {}", put_back(&made)))
}

/// The message telling the viewer who records, and the line for the log.
pub(crate) fn tell(users: &MicrophoneUsers) -> (Message, String) {
    let line = format!(
        "microphone: recording on it now: {}; on another microphone: {}",
        if users.listening.is_empty() {
            "nobody".to_string()
        } else {
            users
                .listening
                .iter()
                .map(|program| shown(program))
                .collect::<Vec<_>>()
                .join(", ")
        },
        if users.elsewhere.is_empty() {
            "nobody".to_string()
        } else {
            users
                .elsewhere
                .iter()
                .map(|(program, microphone)| format!("{} on \"{microphone}\"", shown(program)))
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    (
        Message::MicrophoneUse {
            listening: users.listening.clone(),
            elsewhere: users.elsewhere.clone(),
        },
        line,
    )
}

fn shown(program: &str) -> &str {
    if program.is_empty() {
        "a program"
    } else {
        program
    }
}

#[cfg(test)]
mod tests {
    use queqiao_audio::MicrophoneUsers;
    use queqiao_core::protocol::Message;

    #[test]
    fn who_records_is_told_and_logged() {
        let (message, line) = super::tell(&MicrophoneUsers {
            listening: vec![String::new(), "Zoom".into()],
            elsewhere: vec![("WeChat".into(), "Microphone (Realtek)".into())],
        });
        assert_eq!(
            line,
            "microphone: recording on it now: a program, Zoom; on another microphone: WeChat on \"Microphone (Realtek)\""
        );
        assert!(
            matches!(message, Message::MicrophoneUse { listening, .. } if listening.len() == 2)
        );
        let (_, line) = super::tell(&MicrophoneUsers::default());
        assert_eq!(
            line,
            "microphone: recording on it now: nobody; on another microphone: nobody"
        );
    }
}
