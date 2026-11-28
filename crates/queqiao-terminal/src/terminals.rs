//! The command lines of one session on the controlled PC, on every system (docs/LINUX.md): opened, written to,
//! resized and closed as the viewer says, their output sent in turn; each runs in a [`Pty`] (ConPTY on Windows, a
//! pseudo terminal on Linux). Moved from pty.rs.

use std::collections::{BTreeMap, BTreeSet};

use crate::TerminalMessage;
use crate::pty::Pty;

/// Command lines open at once, at most.
const MAX_OPEN: usize = 8;

/// The command lines of one session, by the viewer's numbers.
pub struct Terminals {
    allowed: bool,
    /// While this PC is locked and its password not yet given (why): no command line opens, and keys for those open
    /// are dropped, as the desktop's input is (the security check of 2026-11-28, H-2).
    held: Option<String>,
    /// Command lines told of `held` (once each while it lasts).
    told: BTreeSet<u32>,
    open: BTreeMap<u32, Pty>,
}

impl Terminals {
    /// With `allowed` false (the person at this PC turned terminals off) every Open is refused.
    pub fn new(allowed: bool) -> Terminals {
        Terminals {
            allowed,
            held: None,
            told: BTreeSet::new(),
            open: BTreeMap::new(),
        }
    }

    /// Holds the command lines while `reason` is given (this PC locked, its password not yet given), lets them go on
    /// with `None`. Output and endings of those open still go to the viewer.
    pub fn hold(&mut self, reason: Option<String>) {
        if reason.is_none() {
            self.told.clear();
        }
        self.held = reason;
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// A message from the viewer; returns the replies.
    pub fn handle(&mut self, message: TerminalMessage) -> Vec<TerminalMessage> {
        match message {
            TerminalMessage::Open { id, cols, rows } => {
                let refused = if !self.allowed {
                    Some("the person at that PC does not allow remote command lines".to_string())
                } else if let Some(reason) = &self.held {
                    Some(reason.clone())
                } else if self.open.len() >= MAX_OPEN {
                    Some(format!("at most {MAX_OPEN} command lines at once"))
                } else if self.open.contains_key(&id) {
                    Some(format!("command line {id} is open already"))
                } else {
                    None
                };
                if let Some(reason) = refused {
                    return vec![TerminalMessage::Failed { id, reason }];
                }
                match Pty::spawn(cols, rows) {
                    Ok(pty) => {
                        let shell = pty.shell.to_string();
                        self.open.insert(id, pty);
                        vec![TerminalMessage::Opened { id, shell }]
                    }
                    Err(reason) => vec![TerminalMessage::Failed { id, reason }],
                }
            }
            TerminalMessage::Input { id, .. } if self.held.is_some() => {
                // Dropped; the command line says why, once.
                match &self.held {
                    Some(reason) if self.open.contains_key(&id) && self.told.insert(id) => {
                        vec![TerminalMessage::Output {
                            id,
                            data: format!("\r\n[{reason}]\r\n").into_bytes(),
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            TerminalMessage::Input { id, data } => {
                match self.open.get(&id).map(|pty| pty.write(&data)) {
                    Some(Err(reason)) => vec![TerminalMessage::Failed { id, reason }],
                    _ => Vec::new(),
                }
            }
            TerminalMessage::Resize { id, cols, rows } => {
                if let Some(pty) = self.open.get(&id) {
                    let _ = pty.resize(cols, rows);
                }
                Vec::new()
            }
            TerminalMessage::Close { id } => {
                self.open.remove(&id);
                self.told.remove(&id);
                Vec::new()
            }
            // Messages for the viewer are not ours.
            _ => Vec::new(),
        }
    }

    /// Output and endings to send, at most about `room` bytes of output.
    pub fn poll(&mut self, room: usize) -> Vec<TerminalMessage> {
        let mut messages = Vec::new();
        let mut left = room;
        let mut ended = Vec::new();
        for (&id, pty) in &self.open {
            for data in pty.take_output(left) {
                left = left.saturating_sub(data.len());
                messages.push(TerminalMessage::Output { id, data });
            }
            // Ended, and all its output taken: the last output goes before the ending.
            if let Some(code) = pty.exit_code()
                && left > 0
            {
                let rest = pty.take_output(usize::MAX);
                let drained = rest.is_empty();
                messages.extend(
                    rest.into_iter()
                        .map(|data| TerminalMessage::Output { id, data }),
                );
                if drained {
                    ended.push((id, code));
                }
            }
        }
        for (id, code) in ended {
            self.open.remove(&id);
            messages.push(TerminalMessage::Exited { id, code });
        }
        messages
    }
}
