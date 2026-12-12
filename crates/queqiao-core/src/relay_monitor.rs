//! A session menu reads a snapshot without waiting for network I/O. The account
//! thread measures in the background and refreshes more often while the menu is visible.
use crate::account::{NamedRelay, RelayRtt};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub name: String,
    pub ms: Option<u32>,
    pub penalty: u32,
    pub load: Option<u16>,
}

#[derive(Default, Debug)]
struct Data {
    visible: Option<Instant>,
    refresh: bool,
    updated: Option<Instant>,
    readings: Vec<Reading>,
}

#[derive(Clone, Debug, Default)]
pub struct RelayMonitor {
    stats: Arc<Mutex<Data>>,
    // Measurements belong to the account. The live path belongs to one session.
    path: Arc<Mutex<Option<String>>>,
}

impl PartialEq for RelayMonitor {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.stats, &other.stats) && Arc::ptr_eq(&self.path, &other.path)
    }
}
impl Eq for RelayMonitor {}

impl RelayMonitor {
    /// Connect a session to its account, including after account reconnection.
    /// Keep the path reported by this session, even if it arrived before the list.
    pub fn follow(&mut self, source: &Self) {
        if !Arc::ptr_eq(&self.stats, &source.stats) {
            self.stats = source.stats.clone();
        }
    }
    /// None until ICE has reported a path. An empty name means direct.
    pub fn set_path(&self, path: Option<String>) {
        if let Ok(mut current) = self.path.lock() {
            *current = path;
        }
    }
    pub fn refresh(&self) {
        if let Ok(mut data) = self.stats.lock() {
            data.refresh = true;
        }
    }
    pub fn requested(&self) -> (bool, bool) {
        let Ok(mut data) = self.stats.lock() else {
            return (false, false);
        };
        let visible = data
            .visible
            .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        (visible, std::mem::take(&mut data.refresh))
    }
    pub fn publish(&self, names: &[NamedRelay], rtts: &[RelayRtt], usage: &[(String, u16)]) {
        let readings = names
            .iter()
            .map(|n| {
                let r = rtts.iter().find(|r| r.relay == n.address);
                Reading {
                    name: n.name.clone(),
                    ms: r.map(|r| r.ms),
                    penalty: r.map_or(0, |r| r.penalty_ms),
                    load: usage
                        .iter()
                        .find(|(a, _)| *a == n.address)
                        .map(|(_, pct)| (*pct).min(100)),
                }
            })
            .collect();
        if let Ok(mut data) = self.stats.lock() {
            data.readings = readings;
            data.updated = Some(Instant::now());
        }
    }
    pub fn snapshot(&self) -> (Option<String>, Vec<Reading>) {
        self.read(true)
    }
    pub fn cached(&self) -> (Option<String>, Vec<Reading>) {
        self.read(false)
    }
    fn read(&self, visible: bool) -> (Option<String>, Vec<Reading>) {
        let Ok(mut data) = self.stats.lock() else {
            return (None, vec![]);
        };
        if visible {
            data.visible = Some(Instant::now());
        }
        let fresh = data
            .updated
            .is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        (
            self.path.lock().ok().and_then(|p| p.clone()),
            if fresh { data.readings.clone() } else { vec![] },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_and_stale_are_not_zero() {
        let m = RelayMonitor::default();
        let named = [
            NamedRelay {
                name: "a".into(),
                address: "a:1".into(),
                tcp: false,
            },
            NamedRelay {
                name: "b".into(),
                address: "b:1".into(),
                tcp: true,
            },
        ];
        let rtts = [RelayRtt {
            relay: "b:1".into(),
            ms: 13,
            penalty_ms: 75,
        }];
        m.publish(&named, &rtts, &[("a:1".into(), 0)]);
        assert_eq!(m.requested(), (false, false));
        let (_, rows) = m.snapshot();
        assert_eq!((rows[0].ms, rows[0].load), (None, Some(0)));
        assert_eq!((rows[1].ms, rows[1].load), (Some(13), None));
        m.refresh();
        assert_eq!(m.requested(), (true, true));
        assert_eq!(m.requested(), (true, false));
        m.stats.lock().unwrap().updated = Some(Instant::now() - Duration::from_secs(16));
        assert!(m.snapshot().1.is_empty());
        let old = r#"{"type":"relays","relays":[]}"#;
        assert!(
            matches!(serde_json::from_str::<crate::account::ServerMessage>(old).unwrap(),crate::account::ServerMessage::Relays{bandwidth_pct,..} if bandwidth_pct.is_empty())
        );
    }
}
