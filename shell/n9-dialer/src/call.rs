//! Машина состояний звонка. Без D-Bus и без процессов: снимок → фаза, жест → команды.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MmState {
    Unknown = 0,
    Dialing = 1,
    RingingOut = 2,
    RingingIn = 3,
    Active = 4,
    Held = 5,
    Waiting = 6,
    Terminated = 7,
}

impl MmState {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Dialing,
            2 => Self::RingingOut,
            3 => Self::RingingIn,
            4 => Self::Active,
            5 => Self::Held,
            6 => Self::Waiting,
            7 => Self::Terminated,
            _ => Self::Unknown,
        }
    }

    pub fn is_live(self) -> bool {
        !matches!(self, Self::Unknown | Self::Terminated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Unknown = 0,
    Incoming = 1,
    Outgoing = 2,
}

impl Direction {
    pub fn from_i32(v: i32) -> Self {
        match v {
            1 => Self::Incoming,
            2 => Self::Outgoing,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallSnap {
    pub path: String,
    pub number: String,
    pub state: MmState,
    pub direction: Direction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    CreateCall { number: String },
    Start { path: String },
    Accept { path: String },
    Hangup { path: String },
    SendDtmf { path: String, tones: String },
    HoldAndAccept,
    /// `Voice.HangupAndAccept`: сбросить активный и принять ожидающий.
    ReleaseAndAccept,
    /// `Voice.HoldAndAccept` при втором звонке на удержании: поменять местами.
    Swap,
    Hold,
    Unhold,
    Speaker(bool),
    MuteMic(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Incoming {
        path: String,
        number: String,
        waiting_over_active: bool,
    },
    Outgoing {
        path: String,
        number: String,
        state: MmState,
    },
    Active {
        path: String,
        number: String,
        started_ms: u64,
        held: bool,
    },
    Ended {
        number: String,
        direction: Direction,
        started_ms: u64,
        ended_ms: u64,
        missed: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserCmd {
    Dial(String),
    Accept,
    /// Ожидающий поверх активного: сбросить активный и принять новый.
    AcceptReleasing,
    /// Второй звонок на удержании становится активным.
    Swap,
    Reject,
    Hangup,
    ToggleMute,
    ToggleSpeaker,
    ToggleHold,
    ToggleDtmf,
    SendDtmf(char),
    DismissEnded,
}

pub struct Engine {
    pub phase: Phase,
    pub muted: bool,
    pub speaker: bool,
    pub dtmf_open: bool,
    /// В этом цикле уже был Active/Held. Нужен для missed.
    ever_active: bool,
    started_ms: u64,
    active_path: String,
    /// Когда начался разговор по каждому живому звонку: при смене звонка таймер не сбрасывается.
    starts: Vec<(String, u64)>,
    /// Второй живой звонок (на удержании), если он есть: (путь, номер).
    other: Option<(String, String)>,
    direction: Direction,
    /// Номера входящих, которые положили. Отдаёт `take_blocked`.
    pending_blocked: Vec<String>,
    /// Пути, чей номер уже в `pending_blocked`, пока этот входящий ещё в снимке.
    seen_blocked: Vec<String>,
    /// Вместе с `crate::block::is_blocked`, для тестов.
    forced_blocked: Vec<String>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            phase: Phase::Idle,
            muted: false,
            speaker: false,
            dtmf_open: false,
            ever_active: false,
            started_ms: 0,
            active_path: String::new(),
            starts: Vec::new(),
            other: None,
            direction: Direction::Unknown,
            pending_blocked: Vec::new(),
            seen_blocked: Vec::new(),
            forced_blocked: Vec::new(),
        }
    }

    /// Номера, отклонённые с прошлого вызова. Очередь очищается.
    pub fn take_blocked(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_blocked)
    }

    /// Эти номера тоже заблокированы, вместе с `crate::block::is_blocked`.
    pub fn force_blocked_for_test(&mut self, numbers: Vec<String>) {
        self.forced_blocked = numbers;
    }

    /// Фаза по снимку. Заблокированный входящий — Hangup, без `Phase::Incoming`.
    pub fn on_snapshot(&mut self, calls: &[CallSnap], now_ms: u64) -> Vec<Cmd> {
        let live: Vec<&CallSnap> = calls.iter().filter(|c| c.state.is_live()).collect();
        self.starts.retain(|(p, _)| live.iter().any(|c| &c.path == p));
        if live.is_empty() {
            self.other = None;
            self.seen_blocked.clear();
            self.without_live(now_ms);
            return Vec::new();
        }
        let mut rest = Vec::with_capacity(live.len());
        let mut rejected = Vec::new();
        let mut cmds = Vec::new();
        for snap in live {
            if self.is_blocked_incoming(snap) {
                cmds.push(Cmd::Hangup {
                    path: snap.path.clone(),
                });
                if !self.seen_blocked.iter().any(|p| p == &snap.path) {
                    self.seen_blocked.push(snap.path.clone());
                    self.pending_blocked.push(snap.number.clone());
                }
                rejected.push(snap);
            } else {
                rest.push(snap);
            }
        }
        self.seen_blocked
            .retain(|p| rejected.iter().any(|c| &c.path == p));
        if rest.is_empty() {
            self.settle_blocked_only(&rejected, now_ms);
            return cmds;
        }
        let (snap, waiting) = self.select(&rest);
        self.other = rest
            .iter()
            .find(|c| c.path != snap.path && matches!(c.state, MmState::Held | MmState::Active))
            .map(|c| (c.path.clone(), c.number.clone()));
        self.adopt(snap, waiting, &rest, now_ms);
        cmds
    }

    pub fn on_user(&mut self, cmd: UserCmd, now_ms: u64) -> Vec<Cmd> {
        let _ = now_ms;
        match cmd {
            UserCmd::Dial(number) => {
                if matches!(self.phase, Phase::Idle | Phase::Ended { .. }) {
                    self.muted = false;
                    self.speaker = false;
                    self.dtmf_open = false;
                }
                self.reset_cycle();
                self.direction = Direction::Outgoing;
                self.phase = Phase::Outgoing {
                    path: String::new(),
                    number: number.clone(),
                    state: MmState::Dialing,
                };
                vec![Cmd::CreateCall { number }]
            }
            UserCmd::Accept => match &self.phase {
                Phase::Incoming {
                    waiting_over_active: true,
                    ..
                } => vec![Cmd::HoldAndAccept],
                Phase::Incoming { path, .. } if !path.is_empty() => {
                    vec![Cmd::Accept { path: path.clone() }]
                }
                _ => Vec::new(),
            },
            UserCmd::AcceptReleasing => match &self.phase {
                Phase::Incoming {
                    waiting_over_active: true,
                    ..
                } => vec![Cmd::ReleaseAndAccept],
                _ => Vec::new(),
            },
            UserCmd::Swap => match (&self.phase, &self.other) {
                (Phase::Active { .. }, Some(_)) => vec![Cmd::Swap],
                _ => Vec::new(),
            },
            UserCmd::Reject => match &self.phase {
                Phase::Incoming { path, .. } if !path.is_empty() => {
                    vec![Cmd::Hangup { path: path.clone() }]
                }
                _ => Vec::new(),
            },
            UserCmd::Hangup => match self.live_path() {
                Some(path) => vec![Cmd::Hangup { path }],
                None => Vec::new(),
            },
            UserCmd::ToggleMute => {
                self.muted = !self.muted;
                vec![Cmd::MuteMic(self.muted)]
            }
            UserCmd::ToggleSpeaker => {
                self.speaker = !self.speaker;
                vec![Cmd::Speaker(self.speaker)]
            }
            UserCmd::ToggleHold => match &self.phase {
                Phase::Active { held: true, .. } => vec![Cmd::Unhold],
                Phase::Active { held: false, .. } => vec![Cmd::Hold],
                _ => Vec::new(),
            },
            UserCmd::ToggleDtmf => {
                self.dtmf_open = !self.dtmf_open;
                Vec::new()
            }
            UserCmd::SendDtmf(c) => {
                if !is_dtmf(c) {
                    return Vec::new();
                }
                match self.live_path() {
                    Some(path) => vec![Cmd::SendDtmf {
                        path,
                        tones: c.to_string(),
                    }],
                    None => Vec::new(),
                }
            }
            UserCmd::DismissEnded => {
                if matches!(self.phase, Phase::Ended { .. }) {
                    self.phase = Phase::Idle;
                    self.reset_cycle();
                }
                Vec::new()
            }
        }
    }

    pub fn number(&self) -> Option<&str> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Incoming { number, .. }
            | Phase::Outgoing { number, .. }
            | Phase::Active { number, .. }
            | Phase::Ended { number, .. } => Some(number.as_str()),
        }
    }

    pub fn elapsed_s(&self, now_ms: u64) -> u32 {
        let Phase::Active { started_ms, .. } = &self.phase else {
            return 0;
        };
        (now_ms.saturating_sub(*started_ms) / 1000) as u32
    }

    /// Второй звонок на удержании: (путь, номер).
    pub fn other_call(&self) -> Option<(&str, &str)> {
        self.other.as_ref().map(|(p, n)| (p.as_str(), n.as_str()))
    }

    pub fn held(&self) -> bool {
        matches!(self.phase, Phase::Active { held: true, .. })
    }

    pub fn is_live(&self) -> bool {
        matches!(
            self.phase,
            Phase::Incoming { .. } | Phase::Outgoing { .. } | Phase::Active { .. }
        )
    }

    pub fn cancel_to_idle(&mut self) {
        self.phase = Phase::Idle;
        self.starts.clear();
        self.other = None;
        self.dtmf_open = false;
        self.reset_cycle();
    }

    /// RingingIn/Waiting с непустым номером из чёрного списка. Active и набор — нет.
    fn is_blocked_incoming(&self, snap: &CallSnap) -> bool {
        matches!(snap.state, MmState::RingingIn | MmState::Waiting)
            && self.number_is_blocked(&snap.number)
    }

    fn number_is_blocked(&self, number: &str) -> bool {
        if number.is_empty() {
            return false;
        }
        if self
            .forced_blocked
            .iter()
            .any(|n| n == number || tails_match(n, number))
        {
            return true;
        }
        crate::block::is_blocked(number)
    }

    /// Единственный живой был заблокированным входящим: как «нет живых», но не missed.
    fn settle_blocked_only(&mut self, rejected: &[&CallSnap], now_ms: u64) {
        let incoming_path = match &self.phase {
            Phase::Incoming { path, .. } => Some(path.clone()),
            _ => None,
        };
        let quiet = incoming_path.is_some_and(|path| {
            !self.ever_active && rejected.iter().any(|c| c.path == path)
        });
        if quiet {
            self.phase = Phase::Idle;
            self.dtmf_open = false;
            self.reset_cycle();
            return;
        }
        self.without_live(now_ms);
    }

    fn reset_cycle(&mut self) {
        self.ever_active = false;
        self.started_ms = 0;
        self.active_path.clear();
        self.direction = Direction::Unknown;
    }

    /// Исходящий с пустым path модем ещё не показал — пустой снимок его не гасит.
    fn without_live(&mut self, now_ms: u64) {
        if matches!(&self.phase, Phase::Outgoing { path, .. } if path.is_empty()) {
            return;
        }
        self.finish(now_ms);
    }

    fn finish(&mut self, now_ms: u64) {
        if !self.is_live() {
            return;
        }
        let number = self.number().unwrap_or("").to_string();
        let direction = match &self.phase {
            Phase::Incoming { .. } => Direction::Incoming,
            Phase::Outgoing { .. } => Direction::Outgoing,
            Phase::Active { .. } => self.direction,
            _ => Direction::Unknown,
        };
        let missed = matches!(self.phase, Phase::Incoming { .. }) && !self.ever_active;
        let started_ms = if self.ever_active {
            self.started_ms
        } else {
            now_ms
        };
        self.phase = Phase::Ended {
            number,
            direction,
            started_ms,
            ended_ms: now_ms,
            missed,
        };
        self.ever_active = false;
        self.active_path.clear();
        self.starts.clear();
        self.other = None;
    }

    fn adopt(&mut self, snap: &CallSnap, waiting: bool, live: &[&CallSnap], now_ms: u64) {
        let from_rest = matches!(self.phase, Phase::Idle | Phase::Ended { .. });
        let same = self.same_call(snap);
        let back_to_active = !self.active_path.is_empty()
            && snap.path == self.active_path
            && matches!(snap.state, MmState::Active | MmState::Held);

        if from_rest {
            self.starts.clear();
            self.muted = false;
            self.speaker = false;
            self.dtmf_open = false;
            self.reset_cycle();
        } else if !same && !waiting && !back_to_active {
            self.reset_cycle();
        }

        if matches!(snap.state, MmState::Active | MmState::Held) {
            self.note_active(snap, now_ms);
        } else if waiting {
            if let Some(act) = self.pick_active(live) {
                self.note_active(act, now_ms);
            }
        }
        self.note_direction(snap);

        let number = self.merge_number(snap, same);
        let path = snap.path.clone();
        let next = match snap.state {
            MmState::RingingIn | MmState::Waiting => Phase::Incoming {
                path,
                number,
                waiting_over_active: waiting,
            },
            MmState::Dialing | MmState::RingingOut => Phase::Outgoing {
                path,
                number,
                state: snap.state,
            },
            MmState::Active | MmState::Held => Phase::Active {
                path,
                number,
                started_ms: self.started_ms,
                held: snap.state == MmState::Held,
            },
            MmState::Unknown | MmState::Terminated => return,
        };
        self.phase = next;
    }

    fn note_active(&mut self, snap: &CallSnap, now_ms: u64) {
        // Начало разговора помнится по звонку: вернулись к первому после второго — его время цело.
        let start = match self.starts.iter().find(|(p, _)| p == &snap.path) {
            Some((_, t)) => *t,
            None => {
                self.starts.push((snap.path.clone(), now_ms));
                now_ms
            }
        };
        self.active_path = snap.path.clone();
        self.started_ms = start;
        self.ever_active = true;
    }

    fn note_direction(&mut self, snap: &CallSnap) {
        // Ожидающий второй вызов не затирает направление уже активного.
        if matches!(snap.state, MmState::RingingIn | MmState::Waiting) && self.ever_active {
            return;
        }
        let d = if snap.direction != Direction::Unknown {
            snap.direction
        } else {
            match snap.state {
                MmState::RingingIn | MmState::Waiting => Direction::Incoming,
                MmState::Dialing | MmState::RingingOut => Direction::Outgoing,
                _ => Direction::Unknown,
            }
        };
        if d != Direction::Unknown {
            self.direction = d;
        }
    }

    fn merge_number(&self, snap: &CallSnap, same: bool) -> String {
        if same {
            if let Some(cur) = self.number() {
                if !cur.is_empty() && (snap.number.is_empty() || tails_match(cur, &snap.number)) {
                    return cur.to_string();
                }
            }
        }
        if !snap.number.is_empty() {
            snap.number.clone()
        } else if same {
            self.number().unwrap_or("").to_string()
        } else {
            String::new()
        }
    }

    fn same_call(&self, snap: &CallSnap) -> bool {
        match &self.phase {
            Phase::Incoming { path, .. } | Phase::Active { path, .. } => {
                !path.is_empty() && path == &snap.path
            }
            Phase::Outgoing { path, number, .. } => {
                if !path.is_empty() {
                    path == &snap.path
                } else {
                    tails_match(number, &snap.number)
                }
            }
            Phase::Idle | Phase::Ended { .. } => false,
        }
    }

    fn select<'a>(&self, live: &[&'a CallSnap]) -> (&'a CallSnap, bool) {
        let ring = self.pick(live, |c| {
            matches!(c.state, MmState::RingingIn | MmState::Waiting)
        });
        let active = self.pick_active(live);
        if let Some(r) = ring {
            return (r, active.is_some());
        }
        if let Some(a) = active {
            return (a, false);
        }
        if let Some(o) = self.pick(live, |c| {
            matches!(c.state, MmState::Dialing | MmState::RingingOut)
        }) {
            return (o, false);
        }
        (live[0], false)
    }

    fn pick_active<'a>(&self, live: &[&'a CallSnap]) -> Option<&'a CallSnap> {
        self.pick(live, |c| c.state == MmState::Active)
            .or_else(|| self.pick(live, |c| c.state == MmState::Held))
    }

    fn pick<'a>(
        &self,
        live: &[&'a CallSnap],
        pred: impl Fn(&CallSnap) -> bool,
    ) -> Option<&'a CallSnap> {
        let mut fallback: Option<&CallSnap> = None;
        for c in live.iter().copied().filter(|c| pred(c)) {
            if self
                .current_path()
                .is_some_and(|p| !p.is_empty() && p == c.path)
            {
                return Some(c);
            }
            if let Phase::Outgoing { path, number, .. } = &self.phase {
                if path.is_empty() && tails_match(number, &c.number) {
                    return Some(c);
                }
            }
            if fallback.is_none() {
                fallback = Some(c);
            }
        }
        fallback
    }

    fn current_path(&self) -> Option<&str> {
        match &self.phase {
            Phase::Incoming { path, .. }
            | Phase::Outgoing { path, .. }
            | Phase::Active { path, .. } => Some(path.as_str()),
            _ => None,
        }
    }

    fn live_path(&self) -> Option<String> {
        self.current_path()
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
    }
}

fn digit_tail(s: &str) -> String {
    let d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() > 9 {
        d[d.len() - 9..].to_string()
    } else {
        d
    }
}

/// Хвост из последних 9 цифр. Короче 9 — сравниваем целиком, пустые не совпадают.
fn tails_match(a: &str, b: &str) -> bool {
    let ta = digit_tail(a);
    let tb = digit_tail(b);
    !ta.is_empty() && ta == tb
}

fn is_dtmf(c: char) -> bool {
    matches!(c, '0'..='9' | '*' | '#' | 'A' | 'B' | 'C' | 'D')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(path: &str, number: &str, state: MmState, direction: Direction) -> CallSnap {
        CallSnap {
            path: path.into(),
            number: number.into(),
            state,
            direction,
        }
    }

    #[test]
    fn incoming_accept_active_then_ended() {
        let mut e = Engine::new();
        let inc = call("/c/1", "5550100", MmState::RingingIn, Direction::Incoming);
        assert!(e.on_snapshot(&[inc], 1_000).is_empty());
        match &e.phase {
            Phase::Incoming {
                path,
                number,
                waiting_over_active,
            } => {
                assert_eq!(path, "/c/1");
                assert_eq!(number, "5550100");
                assert!(!*waiting_over_active);
            }
            other => panic!("ожидался входящий, а не {other:?}"),
        }
        assert_eq!(e.number(), Some("5550100"));
        let cmds = e.on_user(UserCmd::Accept, 1_100);
        assert_eq!(
            cmds,
            vec![Cmd::Accept {
                path: "/c/1".into()
            }]
        );
        assert!(matches!(e.phase, Phase::Incoming { .. }));

        let active = call("/c/1", "5550100", MmState::Active, Direction::Incoming);
        assert!(e
            .on_snapshot(std::slice::from_ref(&active), 5_000)
            .is_empty());
        match &e.phase {
            Phase::Active {
                path,
                started_ms,
                held,
                ..
            } => {
                assert_eq!(path, "/c/1");
                assert_eq!(*started_ms, 5_000);
                assert!(!*held);
            }
            other => panic!("ожидался разговор, а не {other:?}"),
        }
        assert_eq!(e.elapsed_s(5_000), 0);
        assert_eq!(e.elapsed_s(8_400), 3);
        assert!(e.on_snapshot(&[active], 9_000).is_empty());
        assert_eq!(e.elapsed_s(10_000), 5);
        assert!(!e.held());

        let ended = call("/c/1", "5550100", MmState::Terminated, Direction::Incoming);
        assert!(e.on_snapshot(&[ended], 12_000).is_empty());
        match &e.phase {
            Phase::Ended {
                number,
                direction,
                missed,
                started_ms,
                ended_ms,
            } => {
                assert_eq!(number, "5550100");
                assert_eq!(*direction, Direction::Incoming);
                assert!(!*missed);
                assert_eq!(*started_ms, 5_000);
                assert_eq!(*ended_ms, 12_000);
            }
            other => panic!("ожидалось завершение, а не {other:?}"),
        }
        assert!(!e.is_live());
        assert_eq!(e.elapsed_s(13_000), 0);
    }

    #[test]
    fn ringing_then_empty_is_missed() {
        let mut e = Engine::new();
        assert!(e.on_snapshot(&[], 100).is_empty());
        assert!(matches!(e.phase, Phase::Idle));
        assert!(e.number().is_none());

        e.on_snapshot(
            &[call(
                "/c/1",
                "5550101",
                MmState::RingingIn,
                Direction::Incoming,
            )],
            2_000,
        );
        assert!(e.is_live());
        e.on_snapshot(&[], 4_500);
        match &e.phase {
            Phase::Ended {
                missed,
                started_ms,
                ended_ms,
                direction,
                number,
            } => {
                assert!(*missed);
                assert_eq!(*direction, Direction::Incoming);
                assert_eq!(number, "5550101");
                assert_eq!(*started_ms, 4_500);
                assert_eq!(*ended_ms, 4_500);
            }
            other => panic!("ожидался пропущенный, а не {other:?}"),
        }
        e.on_snapshot(&[], 6_000);
        assert!(matches!(e.phase, Phase::Ended { .. }));

        e.muted = true;
        e.speaker = true;
        e.dtmf_open = true;
        e.on_snapshot(
            &[call(
                "/c/2",
                "5550199",
                MmState::RingingIn,
                Direction::Incoming,
            )],
            8_000,
        );
        assert!(!e.muted);
        assert!(!e.speaker);
        assert!(!e.dtmf_open);
        assert!(matches!(&e.phase, Phase::Incoming { path, .. } if path == "/c/2"));
        e.on_snapshot(&[], 9_000);
        match &e.phase {
            Phase::Ended { missed, number, .. } => {
                assert!(*missed);
                assert_eq!(number, "5550199");
            }
            other => panic!("новый входящий тоже пропущен, а не {other:?}"),
        }

        assert!(e.on_user(UserCmd::DismissEnded, 9_100).is_empty());
        assert!(matches!(e.phase, Phase::Idle));
        assert!(e.number().is_none());
    }

    #[test]
    fn dial_fills_path_by_number_tail() {
        let mut e = Engine::new();
        let cmds = e.on_user(UserCmd::Dial("555000111222".into()), 100);
        assert_eq!(
            cmds,
            vec![Cmd::CreateCall {
                number: "555000111222".into()
            }]
        );
        match &e.phase {
            Phase::Outgoing {
                path,
                number,
                state,
            } => {
                assert!(path.is_empty());
                assert_eq!(number, "555000111222");
                assert_eq!(*state, MmState::Dialing);
            }
            other => panic!("ожидался исходящий, а не {other:?}"),
        }
        assert!(e.on_user(UserCmd::SendDtmf('5'), 150).is_empty());
        assert!(e.on_user(UserCmd::Hangup, 160).is_empty());
        // Пустой снимок до появления объекта на модеме исходящий не сбрасывает.
        e.on_snapshot(&[], 400);
        assert!(matches!(&e.phase, Phase::Outgoing { path, .. } if path.is_empty()));

        let snap = call(
            "/c/9",
            "+1555000111222",
            MmState::RingingOut,
            Direction::Outgoing,
        );
        assert!(e.on_snapshot(&[snap], 800).is_empty());
        match &e.phase {
            Phase::Outgoing {
                path,
                number,
                state,
            } => {
                assert_eq!(path, "/c/9");
                assert_eq!(number, "555000111222");
                assert_eq!(*state, MmState::RingingOut);
            }
            other => panic!("path исходящего не заполнился: {other:?}"),
        }
    }

    #[test]
    fn toggle_mute_twice() {
        let mut e = Engine::new();
        assert_eq!(e.on_user(UserCmd::ToggleMute, 0), vec![Cmd::MuteMic(true)]);
        assert!(e.muted);
        assert_eq!(e.on_user(UserCmd::ToggleMute, 1), vec![Cmd::MuteMic(false)]);
        assert!(!e.muted);
    }

    #[test]
    fn waiting_over_active_accepts_with_hold() {
        let mut e = Engine::new();
        e.on_snapshot(
            &[call(
                "/c/a",
                "5550100",
                MmState::Active,
                Direction::Outgoing,
            )],
            1_000,
        );
        assert_eq!(e.elapsed_s(1_500), 0);
        e.on_snapshot(
            &[
                call("/c/a", "5550100", MmState::Active, Direction::Outgoing),
                call("/c/b", "5550102", MmState::RingingIn, Direction::Incoming),
            ],
            2_000,
        );
        match &e.phase {
            Phase::Incoming {
                path,
                waiting_over_active,
                number,
            } => {
                assert_eq!(path, "/c/b");
                assert!(*waiting_over_active);
                assert_eq!(number, "5550102");
            }
            other => panic!("ожидалось ожидание поверх активного, а не {other:?}"),
        }
        assert_eq!(e.on_user(UserCmd::Accept, 2_100), vec![Cmd::HoldAndAccept]);
        assert!(matches!(
            e.phase,
            Phase::Incoming {
                waiting_over_active: true,
                ..
            }
        ));
    }

    #[test]
    fn swap_then_drop_second_keeps_first_held_and_not_missed() {
        let mut e = Engine::new();
        let a = |st| call("/c/a", "5550100", st, Direction::Outgoing);
        let b = |st| call("/c/b", "5550102", st, Direction::Incoming);
        e.on_snapshot(&[a(MmState::Active)], 1_000);
        e.on_snapshot(&[a(MmState::Active), b(MmState::Waiting)], 2_000);
        assert_eq!(e.on_user(UserCmd::Accept, 2_100), vec![Cmd::HoldAndAccept]);
        // Модем: первый на удержании, второй активен.
        e.on_snapshot(&[a(MmState::Held), b(MmState::Active)], 2_500);
        assert!(matches!(&e.phase, Phase::Active { path, held: false, .. } if path == "/c/b"));
        // Абонент второго сбросил: остаётся первый на удержании, вызов не закончен.
        e.on_snapshot(&[a(MmState::Held)], 5_000);
        assert!(matches!(&e.phase, Phase::Active { path, held: true, .. } if path == "/c/a"));
        assert_eq!(e.on_user(UserCmd::ToggleHold, 5_100), vec![Cmd::Unhold]);
        e.on_snapshot(&[a(MmState::Active)], 5_300);
        assert!(matches!(&e.phase, Phase::Active { held: false, .. }));
        e.on_snapshot(&[], 9_000);
        assert!(matches!(&e.phase, Phase::Ended { missed: false, direction: Direction::Outgoing, .. }));
    }

    #[test]
    fn reject_waiting_keeps_active_call() {
        let mut e = Engine::new();
        let a = call("/c/a", "5550100", MmState::Active, Direction::Incoming);
        let b = call("/c/b", "5550102", MmState::Waiting, Direction::Incoming);
        e.on_snapshot(&[a.clone()], 1_000);
        e.on_snapshot(&[a.clone(), b], 2_000);
        assert_eq!(
            e.on_user(UserCmd::Reject, 2_100),
            vec![Cmd::Hangup { path: "/c/b".into() }]
        );
        e.on_snapshot(&[a], 2_300);
        assert!(matches!(&e.phase, Phase::Active { path, held: false, started_ms: 1_000, .. } if path == "/c/a"));
    }

    #[test]
    fn modem_restart_empty_snapshot_ends_active_call() {
        let mut e = Engine::new();
        e.on_snapshot(&[call("/c/a", "5550100", MmState::Active, Direction::Incoming)], 1_000);
        e.on_snapshot(&[], 4_000);
        assert!(matches!(&e.phase, Phase::Ended { missed: false, .. }));
        assert!(!e.is_live());
    }

    #[test]
    fn dtmf_toggle_and_send() {
        let mut e = Engine::new();
        e.on_snapshot(
            &[call(
                "/c/1",
                "5550100",
                MmState::Active,
                Direction::Incoming,
            )],
            3_000,
        );
        let open = e.on_user(UserCmd::ToggleDtmf, 3_100);
        assert!(open.is_empty());
        assert!(e.dtmf_open);
        assert_eq!(
            e.on_user(UserCmd::SendDtmf('5'), 3_200),
            vec![Cmd::SendDtmf {
                path: "/c/1".into(),
                tones: "5".into()
            }]
        );
        assert!(e.on_user(UserCmd::SendDtmf('x'), 3_300).is_empty());
        assert!(e.dtmf_open);
        assert!(e.on_user(UserCmd::ToggleDtmf, 3_400).is_empty());
        assert!(!e.dtmf_open);
    }

    #[test]
    fn held_keeps_started_ms() {
        let mut e = Engine::new();
        e.on_snapshot(
            &[call(
                "/c/1",
                "5550100",
                MmState::Active,
                Direction::Outgoing,
            )],
            10_000,
        );
        e.on_snapshot(
            &[call("/c/1", "5550100", MmState::Held, Direction::Outgoing)],
            14_000,
        );
        assert!(e.held());
        assert_eq!(e.elapsed_s(16_000), 6);
        assert_eq!(e.on_user(UserCmd::ToggleHold, 16_100), vec![Cmd::Unhold]);
        e.on_snapshot(
            &[call(
                "/c/1",
                "5550100",
                MmState::Active,
                Direction::Outgoing,
            )],
            18_000,
        );
        assert!(!e.held());
        assert_eq!(e.elapsed_s(19_000), 9);
        assert_eq!(e.on_user(UserCmd::ToggleHold, 19_100), vec![Cmd::Hold]);
    }

    #[test]
    fn blocked_incoming_hangs_up_without_incoming() {
        let mut e = Engine::new();
        e.force_blocked_for_test(vec!["555010299".into()]);
        let inc = call(
            "/c/b",
            "555010299",
            MmState::RingingIn,
            Direction::Incoming,
        );
        let cmds = e.on_snapshot(std::slice::from_ref(&inc), 1_000);
        assert_eq!(
            cmds,
            vec![Cmd::Hangup {
                path: "/c/b".into()
            }]
        );
        assert!(!matches!(e.phase, Phase::Incoming { .. }));
        assert!(matches!(e.phase, Phase::Idle));
        assert_eq!(
            e.on_snapshot(std::slice::from_ref(&inc), 1_200),
            vec![Cmd::Hangup {
                path: "/c/b".into()
            }]
        );
        assert_eq!(e.take_blocked(), vec!["555010299".to_string()]);
        assert!(e.take_blocked().is_empty());
        assert!(e.on_snapshot(&[], 1_500).is_empty());
        assert!(matches!(e.phase, Phase::Idle));

        e.force_blocked_for_test(vec![String::new(), "555010299".into()]);
        assert!(e
            .on_snapshot(
                &[call("/c/e", "", MmState::RingingIn, Direction::Incoming)],
                2_000,
            )
            .is_empty());
        assert!(matches!(&e.phase, Phase::Incoming { number, .. } if number.is_empty()));
        assert!(e.take_blocked().is_empty());
    }

    #[test]
    fn blocked_waiting_hangs_up_only_waiting() {
        let mut e = Engine::new();
        e.on_snapshot(
            &[call(
                "/c/a",
                "5550100",
                MmState::Active,
                Direction::Outgoing,
            )],
            1_000,
        );
        e.force_blocked_for_test(vec!["5550102".into()]);
        let cmds = e.on_snapshot(
            &[
                call("/c/a", "5550100", MmState::Active, Direction::Outgoing),
                call("/c/b", "5550102", MmState::Waiting, Direction::Incoming),
            ],
            2_000,
        );
        assert_eq!(
            cmds,
            vec![Cmd::Hangup {
                path: "/c/b".into()
            }]
        );
        match &e.phase {
            Phase::Active {
                path,
                number,
                started_ms,
                held,
            } => {
                assert_eq!(path, "/c/a");
                assert_eq!(number, "5550100");
                assert_eq!(*started_ms, 1_000);
                assert!(!*held);
            }
            other => panic!("фаза должна остаться на активном, а не {other:?}"),
        }
        assert_eq!(e.take_blocked(), vec!["5550102".to_string()]);
        assert!(e.take_blocked().is_empty());
    }

    #[test]
    fn dial_blocked_number_creates_call() {
        let mut e = Engine::new();
        e.force_blocked_for_test(vec!["555010299".into()]);
        let cmds = e.on_user(UserCmd::Dial("555010299".into()), 100);
        assert_eq!(
            cmds,
            vec![Cmd::CreateCall {
                number: "555010299".into()
            }]
        );
        assert!(matches!(e.phase, Phase::Outgoing { .. }));
        let snap = call(
            "/c/o",
            "555010299",
            MmState::Dialing,
            Direction::Outgoing,
        );
        assert!(e.on_snapshot(&[snap], 200).is_empty());
        assert!(matches!(&e.phase, Phase::Outgoing { path, .. } if path == "/c/o"));
        assert!(e.take_blocked().is_empty());

        let mut live = Engine::new();
        live.force_blocked_for_test(vec!["555010299".into()]);
        assert!(live
            .on_snapshot(
                &[call(
                    "/c/a",
                    "555010299",
                    MmState::Active,
                    Direction::Incoming,
                )],
                1_000,
            )
            .is_empty());
        assert!(matches!(&live.phase, Phase::Active { path, .. } if path == "/c/a"));
        assert!(live.take_blocked().is_empty());
    }

    #[test]
    fn timer_survives_call_switch() {
        let mut e = Engine::new();
        let a = |st| call("/c/a", "5550100", st, Direction::Outgoing);
        let b = |st| call("/c/b", "5550102", st, Direction::Incoming);
        e.on_snapshot(&[a(MmState::Active)], 1_000);
        e.on_snapshot(&[a(MmState::Active), b(MmState::Waiting)], 2_000);
        e.on_snapshot(&[a(MmState::Held), b(MmState::Active)], 3_000);
        // второй разговор считается от своего начала
        assert_eq!(e.elapsed_s(5_000), 2);
        // вернулись к первому (Swap): его время идёт с 1_000, не с момента переключения
        assert_eq!(e.on_user(UserCmd::Swap, 6_000), vec![Cmd::Swap]);
        e.on_snapshot(&[a(MmState::Active), b(MmState::Held)], 6_100);
        assert!(matches!(&e.phase, Phase::Active { path, started_ms: 1_000, .. } if path == "/c/a"));
        assert_eq!(e.elapsed_s(11_000), 10);
        // и обратно ко второму: его таймер тоже цел
        e.on_snapshot(&[a(MmState::Held), b(MmState::Active)], 12_000);
        assert!(matches!(&e.phase, Phase::Active { path, started_ms: 3_000, .. } if path == "/c/b"));
        // второй сброшен: первый на удержании хранит своё начало
        e.on_snapshot(&[a(MmState::Held)], 13_000);
        assert!(matches!(&e.phase, Phase::Active { path, started_ms: 1_000, held: true, .. } if path == "/c/a"));
    }

    #[test]
    fn timer_resets_for_new_cycle() {
        let mut e = Engine::new();
        let a = call("/c/a", "5550100", MmState::Active, Direction::Outgoing);
        e.on_snapshot(&[a], 1_000);
        e.on_snapshot(&[], 2_000);
        let b = call("/c/b", "5550100", MmState::Active, Direction::Outgoing);
        e.on_snapshot(&[b], 9_000);
        assert_eq!(e.elapsed_s(10_000), 1);
    }

    #[test]
    fn second_call_on_hold_is_exposed_and_swappable() {
        let mut e = Engine::new();
        let a = |st| call("/c/a", "5550100", st, Direction::Outgoing);
        let b = |st| call("/c/b", "5550102", st, Direction::Incoming);
        e.on_snapshot(&[a(MmState::Active)], 1_000);
        assert!(e.other_call().is_none());
        assert!(e.on_user(UserCmd::Swap, 1_100).is_empty(), "менять не с чем");
        e.on_snapshot(&[a(MmState::Held), b(MmState::Active)], 3_000);
        assert_eq!(e.other_call(), Some(("/c/a", "5550100")));
        assert_eq!(e.on_user(UserCmd::Swap, 3_100), vec![Cmd::Swap]);
        e.on_snapshot(&[a(MmState::Active), b(MmState::Held)], 3_200);
        assert_eq!(e.other_call(), Some(("/c/b", "5550102")));
        e.on_snapshot(&[a(MmState::Active)], 4_000);
        assert!(e.other_call().is_none());
        e.on_snapshot(&[], 5_000);
        assert!(e.other_call().is_none());
    }

    #[test]
    fn release_and_accept_only_for_waiting_over_active() {
        let mut e = Engine::new();
        let a = call("/c/a", "5550100", MmState::Active, Direction::Outgoing);
        let b = call("/c/b", "5550102", MmState::Waiting, Direction::Incoming);
        e.on_snapshot(&[a.clone()], 1_000);
        assert!(e.on_user(UserCmd::AcceptReleasing, 1_100).is_empty());
        e.on_snapshot(&[a, b], 2_000);
        assert_eq!(e.on_user(UserCmd::AcceptReleasing, 2_100), vec![Cmd::ReleaseAndAccept]);
        // Простой входящий без активного: «сбросить и принять» не существует.
        let mut e2 = Engine::new();
        e2.on_snapshot(&[call("/c/1", "5550100", MmState::RingingIn, Direction::Incoming)], 1_000);
        assert!(e2.on_user(UserCmd::AcceptReleasing, 1_100).is_empty());
    }

    #[test]
    fn state_codes() {
        assert_eq!(MmState::from_i32(3), MmState::RingingIn);
        assert_eq!(MmState::from_i32(4), MmState::Active);
        assert_eq!(MmState::from_i32(7), MmState::Terminated);
        assert_eq!(MmState::from_i32(99), MmState::Unknown);
        assert!(MmState::Dialing.is_live());
        assert!(MmState::Waiting.is_live());
        assert!(!MmState::Unknown.is_live());
        assert!(!MmState::Terminated.is_live());
        assert_eq!(Direction::from_i32(1), Direction::Incoming);
        assert_eq!(Direction::from_i32(2), Direction::Outgoing);
        assert_eq!(Direction::from_i32(-1), Direction::Unknown);
        assert!(tails_match("555000111222", "+1555000111222"));
        assert!(!tails_match("5550100", "5550101"));
    }
}
