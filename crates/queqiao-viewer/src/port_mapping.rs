//! The device shortcut and the session menu share the controller's live TCP rules.
use std::{
    net::Ipv6Addr,
    time::{Duration, Instant},
};

use queqiao_core::text::{tr, trf};
use queqiao_display::{MappingAction, MappingDraft, MappingRow, MappingWindow};
use queqiao_tunnel::Tunnels;

#[derive(Default)]
pub(crate) struct MappingUi {
    window: Option<MappingWindow>,
    ready: bool,
    refreshed: Option<Instant>,
}

impl MappingUi {
    pub(crate) fn open(&mut self, device: &str) {
        if let Some(window) = self.window.as_ref() {
            window.focus();
            return;
        }
        match MappingWindow::new(device) {
            Ok(mut window) => {
                window.ready(self.ready);
                self.window = Some(window);
                self.refreshed = None;
            }
            Err(error) => {
                let title = trf("TCP port mapping · {name}", &[("name", device)]);
                std::thread::spawn(move || queqiao_display::show_error(&title, &error.to_string()));
            }
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.window.is_some()
    }

    pub(crate) fn set_ready(&mut self, ready: bool) {
        self.ready = ready;
        if let Some(window) = self.window.as_mut() {
            window.ready(ready);
        }
    }

    pub(crate) fn poll(&mut self, tunnels: &mut Tunnels) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        // Populate a reopened window before processing its first close request.
        if self.refreshed.is_none() {
            window.set_rows(rows(tunnels));
        }
        match window.poll_action() {
            Some(MappingAction::Close) => {
                self.window = None;
                return;
            }
            Some(MappingAction::StopAll) => {
                for rule in tunnels.rules() {
                    tunnels.remove_rule(rule.id);
                }
                self.window = None;
                return;
            }
            Some(MappingAction::Add(draft)) => {
                let result = if self.ready {
                    add_mapping(tunnels, draft)
                } else {
                    Err(tr("Waiting for the device to connect…").into())
                };
                window.submitted(result);
            }
            Some(MappingAction::Remove(id)) => tunnels.remove_rule(id),
            None if self
                .refreshed
                .is_some_and(|at| at.elapsed() < Duration::from_millis(250)) =>
            {
                return;
            }
            None => {}
        }
        window.set_rows(rows(tunnels));
        self.refreshed = Some(Instant::now());
    }
}

fn rows(tunnels: &Tunnels) -> Vec<MappingRow> {
    tunnels
        .rules()
        .into_iter()
        .map(|rule| MappingRow {
            id: rule.id,
            name: if rule.name.is_empty() {
                format!("TCP {}", rule.port)
            } else {
                rule.name
            },
            local: rule.local.port(),
            host: rule.host,
            port: rule.port,
            connections: rule.open,
            error: rule.last_error,
        })
        .collect()
}

fn add_mapping(tunnels: &mut Tunnels, draft: MappingDraft) -> Result<(), String> {
    let local = draft.local.trim();
    let local_port = local
        .parse::<u16>()
        .map_err(|_| trf("{port} is not a port (0 to 65535)", &[("port", local)]))?;
    let port = draft
        .port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| tr("Enter a target port from 1 to 65535.").to_owned())?;
    let address = draft.host.trim();
    let invalid_host = || tr("Enter an IP address or hostname without a port.").to_owned();
    let host = if address.contains([':', '[', ']']) {
        let inner = address
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(address);
        let ip = inner.split_once('%').map_or(inner, |(ip, _)| ip);
        ip.parse::<Ipv6Addr>().map_err(|_| invalid_host())?;
        queqiao_tunnel::parse_target(&format!("[{inner}]:{port}"))
    } else {
        queqiao_tunnel::parse_target(&format!("{address}:{port}"))
    }
    .map_err(|_| invalid_host())?
    .0;
    tunnels.add_named_rule(draft.name.trim(), local_port, &host, port)?;
    Ok(())
}
