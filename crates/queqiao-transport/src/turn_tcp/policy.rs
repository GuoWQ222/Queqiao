//! The same policy runs separately at each end of each relay leg, once for each
//! direction. Rates are measured with session traffic; silence supplies no evidence.
use super::*;
use queqiao_core::relay_path::Traffic;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(super) enum Route {
    Udp,
    #[default]
    Primary,
    Alternate,
    Both,
    Four,
}

impl Route {
    pub fn tcp(self) -> TcpPath {
        match self {
            Self::Both => TcpPath::Both,
            Self::Four => TcpPath::Four,
            Self::Alternate => TcpPath::Alternate,
            _ => TcpPath::Primary,
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Sample {
    offered: u64,
    received: u64,
    seconds: f64,
    trouble: u8,
    media: u8,
    delay_ms: f64,
    rounds: u8,
}

impl Sample {
    fn rate(self) -> f64 {
        self.received as f64 / self.seconds
    }
    fn fraction(self) -> f64 {
        (self.received as f64 / self.offered.max(1) as f64).min(1.)
    }
    fn active(self) -> bool {
        self.offered as f64 / self.seconds >= 32. * 1024.
            || (self.offered >= 4096 && self.media >= 2)
    }
    fn comparable(self, before: Self) -> bool {
        self.offered > 0
            && self.offered as f64 / self.seconds >= before.offered as f64 / before.seconds * 0.75
            && self.media <= before.media
            && self.trouble <= before.trouble
            && self.fraction() + 0.04 >= before.fraction()
            && self.delay_ms <= before.delay_ms * 1.25 + 15.
    }
    fn impaired(self) -> bool {
        self.fraction() < 0.9 || self.trouble >= 2
    }
    fn improves(self, before: Self) -> bool {
        // Do not attribute a quiet desktop, a new burst of demand, or worse
        // media delivery to a successful trial.
        self.comparable(before)
            && (self.trouble + 1 < before.trouble
                || self.fraction() > before.fraction() + 0.08
                || (self.rate() > before.rate() * 1.15
                    && self.rate() >= before.offered as f64 / before.seconds * 0.9))
    }
}

#[derive(Default)]
pub(super) struct Policy {
    pub route: Route,
    udp: bool,
    trial: Option<(Route, Sample)>,
    window: Sample,
    settle: bool,
    cooldown: u8,
    impaired: u8,
    probe_rounds: u8,
    missing_udp: u8,
    failures: u8,
    skip_udp: bool,
    try_parallel: bool,
}

impl Policy {
    fn change(&mut self, route: Route) {
        self.route = route;
        self.window = Sample::default();
        self.settle = true;
        self.impaired = 0;
    }

    // The first probes select a protocol. Later, a small difference between
    // probe RTTs is only a hint for a future trial, never a reason to move video.
    pub fn probe(&mut self, preferred: bool, udp_reply: bool, tcp_reply: bool) {
        self.udp = preferred;
        self.probe_rounds = self.probe_rounds.saturating_add(1);
        self.missing_udp = if !udp_reply && tcp_reply {
            self.missing_udp.saturating_add(1)
        } else {
            0
        };
        if self.route == Route::Udp && self.missing_udp >= 3 {
            self.trial = None;
            self.cooldown = 15;
            self.change(Route::Primary);
        } else if self.probe_rounds <= 3 && preferred && self.route == Route::Primary {
            self.change(Route::Udp);
        }
    }

    pub fn gap(&mut self) {
        self.window = Sample::default();
        self.settle = true;
        self.impaired = 0;
    }

    pub fn secondary_failed(&mut self, index: usize) {
        if self.route.tcp().extra_count() > index {
            self.trial = None;
            self.cooldown = 15;
            self.change(if index > 0 {
                Route::Both
            } else {
                Route::Primary
            });
        }
    }

    pub fn sample(
        &mut self,
        offered: u64,
        received: u64,
        dt: Duration,
        media: bool,
        queued: bool,
        delay: Duration,
    ) {
        if dt.is_zero() || dt > Duration::from_secs(3) || self.settle {
            self.impaired = 0;
            self.settle = false;
            self.window = Sample::default();
            return;
        }
        let w = &mut self.window;
        w.offered = w.offered.saturating_add(offered);
        w.received = w.received.saturating_add(received);
        w.seconds += dt.as_secs_f64();
        w.trouble += u8::from(media || queued);
        w.media += u8::from(media);
        w.delay_ms += delay.as_secs_f64() * 1000.;
        w.rounds += 1;
        if w.rounds < 4 {
            return;
        }
        let mut current = std::mem::take(w);
        current.delay_ms /= f64::from(current.rounds);
        self.evaluate(current);
    }

    fn evaluate(&mut self, current: Sample) {
        if let Some((prior, baseline)) = self.trial.take() {
            if current.improves(baseline) {
                self.failures = 0;
                self.cooldown = 15;
            } else {
                self.skip_udp = self.route == Route::Udp;
                match self.route {
                    Route::Alternate => self.try_parallel = true,
                    Route::Both => self.try_parallel = false,
                    _ => {}
                }
                self.change(prior);
                self.failures = self.failures.saturating_add(1).min(3);
                self.cooldown = 15 << (self.failures - 1);
            }
            return;
        }
        self.cooldown = self.cooldown.saturating_sub(1);
        if !current.active() || !current.impaired() {
            self.impaired = 0;
            return;
        }
        self.impaired = self.impaired.saturating_add(1);
        if self.cooldown > 0 || self.impaired < 2 {
            return;
        }
        let next = if self.route != Route::Udp && self.udp && !self.skip_udp {
            Route::Udp
        } else {
            self.skip_udp = false;
            match self.route {
                Route::Udp => Route::Primary,
                Route::Primary if self.try_parallel => Route::Both,
                Route::Primary => Route::Alternate,
                Route::Alternate | Route::Four => Route::Both,
                Route::Both => Route::Four,
            }
        };
        self.trial = Some((self.route, current));
        self.change(next);
    }
}

pub(super) struct Snapshot {
    pub at: Instant,
    pub relay: Traffic,
    pub local: Traffic,
}

impl Snapshot {
    pub fn measure(
        &self,
        previous: &Self,
        up: &mut Policy,
        down: &mut Policy,
        shared: &Shared,
        down_tcp: TcpPath,
        delay: Duration,
    ) {
        let dt = self.at.saturating_duration_since(previous.at);
        let up_trouble = shared.up_trouble.swap(false, Ordering::Relaxed);
        let blocked = shared.blocked.swap(false, Ordering::Relaxed);
        if shared.tcp_up.load(Ordering::Relaxed) == up.route.tcp() as u8 {
            up.sample(
                self.local.upload.saturating_sub(previous.local.upload),
                self.relay.upload.saturating_sub(previous.relay.upload),
                dt,
                up_trouble,
                blocked,
                delay,
            );
        }
        let down_trouble = shared.down_trouble.swap(false, Ordering::Relaxed);
        if down_tcp == down.route.tcp() {
            down.sample(
                self.relay.download.saturating_sub(previous.relay.download),
                self.local.download.saturating_sub(previous.local.download),
                dt,
                down_trouble,
                self.relay.queued > previous.relay.queued,
                delay,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(received: u64, trouble: u8) -> Sample {
        Sample {
            offered: 1_000_000,
            received,
            trouble,
            media: 0,
            seconds: 4.,
            rounds: 4,
            delay_ms: 60.,
        }
    }

    #[test]
    fn healthy_video_stays_on_its_protocol_despite_probe_jitter_and_idle_periods() {
        let mut p = Policy::default();
        for _ in 0..3 {
            p.probe(false, false, true);
        }
        for _ in 0..80 {
            p.probe(true, true, true);
            p.evaluate(load(990_000, 0));
            p.evaluate(load(700_000, 2));
            p.evaluate(Sample {
                offered: 0,
                ..load(0, 0)
            });
            assert_eq!(p.route, Route::Primary);
        }
        p.evaluate(load(700_000, 2));
        p.evaluate(load(700_000, 2));
        assert_eq!(p.route, Route::Udp);
        p.evaluate(load(990_000, 0));
        for _ in 0..60 {
            p.probe(false, true, true);
            p.evaluate(load(990_000, 0));
            assert_eq!(p.route, Route::Udp);
        }
        for _ in 0..2 {
            p.probe(false, false, true);
            assert_eq!(p.route, Route::Udp);
        }
        p.probe(false, false, true);
        assert_eq!(p.route, Route::Primary);
    }

    #[test]
    fn a_failed_trial_rolls_back_and_backs_off_before_trying_parallel_tcp() {
        let mut p = Policy::default();
        let bad = load(720_000, 3);
        p.evaluate(bad);
        p.evaluate(bad);
        assert_eq!(p.route, Route::Alternate);
        p.evaluate(bad);
        assert_eq!(p.route, Route::Primary);
        for _ in 0..14 {
            p.evaluate(bad);
            assert_eq!(p.route, Route::Primary);
        }
        p.evaluate(bad);
        assert_eq!(p.route, Route::Both);
        p.evaluate(load(980_000, 0));
        for _ in 0..60 {
            p.evaluate(load(975_000, 0));
            assert_eq!(p.route, Route::Both);
        }
        p.secondary_failed(0);
        assert_eq!(p.route, Route::Primary);
    }
}
