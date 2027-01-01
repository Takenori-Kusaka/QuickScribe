// キャプチャの共通ループ（ADR-0038 決定3・4）。実デバイス（cpal / wasapi）は CaptureStream /
// StreamOpener の裏に隠し、ここは偽デバイスで単体テストできる。
// - 読めたチャンクはタイムラインへ置き、レベル累積器へ足す（バッファ全体のコピーはしない）。
// - ストリームの故障（無効化・既定変更・停止）を受けたら、ストリームを捨てて開き直す。
//   その間の状態（reconnecting/lost）とデバイス名は共有状態へ書き、監視スレッドが UI へ送る。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::level::LevelAccumulator;
use super::reconnect::{Health, ReconnectPolicy};
use super::timeline::TrackTimeline;

/// 1 回の読み取り待ちの上限（ms）。stop の確認間隔にもなる。
pub const READ_TIMEOUT_MS: u32 = 100;
/// マイクはデータが来続けるもの。これだけ来なければ止まったとみなす（ms）。
pub const INPUT_STALL_MS: f64 = 2_000.0;
/// 再接続待ちの間の休止（ms）。
const RECONNECT_POLL_MS: u64 = 50;

/// 録音開始からの時刻源（テストでは偽物を注入する）。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> f64;
    fn sleep_ms(&self, ms: u64);
}

/// 実時間の時刻源。同じ録音の全トラックで 1 つを共有する（時間軸を揃える）。
pub struct RealClock {
    start: std::time::Instant,
}

impl RealClock {
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for RealClock {
    fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
    fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// ストリームの故障（開き直しが要る）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamFault {
    /// デバイスの無効化・取り外し・バックエンドの停止など。
    DeviceLost(String),
    /// OS 既定デバイスが変わった（既定に追従している場合のみ）。
    DefaultChanged,
    /// データが来なくなった（マイク）。
    Stalled,
}

/// 開いているキャプチャストリーム。キャプチャスレッド上でのみ使う（Send 不要）。
pub trait CaptureStream {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    fn device_name(&self) -> String;
    /// 最大 `timeout_ms` 待って次のチャンクを `buf` に入れる（中身は置き換え）。
    /// `Ok(true)`=チャンクあり / `Ok(false)`=タイムアウト / `Err`=故障。
    fn read(&mut self, buf: &mut Vec<f32>, timeout_ms: u32) -> Result<bool, StreamFault>;
}

/// ストリームを（開き直しを含め）開く。キャプチャスレッドへ move して使う。
pub trait StreamOpener {
    fn open(&mut self) -> Result<Box<dyn CaptureStream>, String>;
}

/// トラックの役割（UI のラベル・統合時の話者に対応）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Mic,
    System,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Mic => "mic",
            Role::System => "system",
        }
    }
}

/// 監視用の共有状態（キャプチャスレッドが書き、監視スレッドが読む）。
#[derive(Debug)]
pub struct MeterState {
    pub acc: LevelAccumulator,
    pub device: String,
    pub health: Health,
    /// 開き直しに成功するたびに増える（監視側が無音判定をリセットする合図）。
    pub generation: u32,
}

/// 1 ソース分の共有状態。
#[derive(Debug)]
pub struct SourceShared {
    pub role: Role,
    pub timeline: Mutex<TrackTimeline>,
    pub meter: Mutex<MeterState>,
}

impl SourceShared {
    pub fn new(role: Role) -> Self {
        Self::with_timeline(role, TrackTimeline::new())
    }

    pub fn with_timeline(role: Role, timeline: TrackTimeline) -> Self {
        Self {
            role,
            timeline: Mutex::new(timeline),
            meter: Mutex::new(MeterState {
                acc: LevelAccumulator::default(),
                device: String::new(),
                health: Health::Ok,
                generation: 0,
            }),
        }
    }

    fn set_meter(&self, f: impl FnOnce(&mut MeterState)) {
        if let Ok(mut m) = self.meter.lock() {
            f(&mut m);
        }
    }
}

/// 停止フラグが立つまでキャプチャを続ける。故障したら開き直す（録音は止めない）。
/// `stall_ms` が Some のとき、その時間データが来なければ故障とみなす（マイク向け）。
pub fn run_capture_loop(
    first: Box<dyn CaptureStream>,
    opener: &mut dyn StreamOpener,
    shared: &SourceShared,
    stop: &AtomicBool,
    clock: &dyn Clock,
    stall_ms: Option<f64>,
) {
    let mut stream: Option<Box<dyn CaptureStream>> = Some(first);
    let mut buf: Vec<f32> = Vec::new();
    let mut last_data_ms = clock.now_ms();
    let mut policy = ReconnectPolicy::default();

    while !stop.load(Ordering::Relaxed) {
        if let Some(s) = stream.as_mut() {
            let fault = match s.read(&mut buf, READ_TIMEOUT_MS) {
                Ok(true) => {
                    let now = clock.now_ms();
                    if let Ok(mut t) = shared.timeline.lock() {
                        t.push(now, &buf, s.sample_rate(), s.channels());
                    }
                    shared.set_meter(|m| m.acc.add(&buf));
                    last_data_ms = now;
                    None
                }
                Ok(false) => match stall_ms {
                    Some(limit) if clock.now_ms() - last_data_ms >= limit => {
                        Some(StreamFault::Stalled)
                    }
                    _ => None,
                },
                Err(f) => Some(f),
            };
            if let Some(f) = fault {
                crate::diag_log::log(
                    "record",
                    &format!("{} stream fault, reopening: {f:?}", shared.role.as_str()),
                );
                // 先にストリームを捨ててデバイスを解放してから開き直す。
                stream = None;
                if let Ok(mut t) = shared.timeline.lock() {
                    t.mark_break();
                }
                let now = clock.now_ms();
                policy.on_lost(now);
                shared.set_meter(|m| m.health = policy.health(now));
            }
            continue;
        }

        // 再接続待ち。
        let now = clock.now_ms();
        if policy.should_attempt(now) {
            match opener.open() {
                Ok(s) => {
                    let name = s.device_name();
                    crate::diag_log::log(
                        "record",
                        &format!("{} reopened on: {name}", shared.role.as_str()),
                    );
                    policy.on_reconnected();
                    shared.set_meter(|m| {
                        m.device = name;
                        m.health = Health::Ok;
                        m.generation = m.generation.wrapping_add(1);
                    });
                    last_data_ms = clock.now_ms();
                    stream = Some(s);
                    continue;
                }
                Err(e) => {
                    policy.on_attempt_failed(now);
                    crate::diag_log::log(
                        "record",
                        &format!("{} reopen failed: {e}", shared.role.as_str()),
                    );
                }
            }
        }
        shared.set_meter(|m| m.health = policy.health(now));
        clock.sleep_ms(RECONNECT_POLL_MS);
    }
}

#[cfg(test)]
pub(crate) mod fakes {
    //! 偽デバイス・偽時計（実デバイス無しで故障・再接続を再現する）。
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc;

    /// 手動で進める時計。sleep は時間を進める。
    #[derive(Default)]
    pub struct FakeClock {
        pub now: Mutex<f64>,
    }

    impl FakeClock {
        pub fn advance(&self, ms: f64) {
            *self.now.lock().unwrap() += ms;
        }
    }

    impl Clock for FakeClock {
        fn now_ms(&self) -> f64 {
            *self.now.lock().unwrap()
        }
        fn sleep_ms(&self, ms: u64) {
            self.advance(ms as f64);
        }
    }

    /// 偽ストリームの 1 ステップ。
    #[derive(Debug, Clone)]
    pub enum Step {
        /// `ms` 経過して `frames` フレームのチャンクが届く。
        Chunk { ms: f64, frames: usize, value: f32 },
        /// `ms` 経過してタイムアウト。
        Timeout { ms: f64 },
        /// 故障。
        Fault(StreamFault),
    }

    pub struct FakeStream {
        pub name: String,
        pub sr: u32,
        pub ch: u16,
        pub steps: VecDeque<Step>,
        pub clock: Arc<FakeClock>,
        pub stop: Arc<AtomicBool>,
    }

    impl CaptureStream for FakeStream {
        fn sample_rate(&self) -> u32 {
            self.sr
        }
        fn channels(&self) -> u16 {
            self.ch
        }
        fn device_name(&self) -> String {
            self.name.clone()
        }
        fn read(&mut self, buf: &mut Vec<f32>, timeout_ms: u32) -> Result<bool, StreamFault> {
            match self.steps.pop_front() {
                Some(Step::Chunk { ms, frames, value }) => {
                    self.clock.advance(ms);
                    buf.clear();
                    buf.resize(frames * self.ch as usize, value);
                    Ok(true)
                }
                Some(Step::Timeout { ms }) => {
                    self.clock.advance(ms);
                    Ok(false)
                }
                Some(Step::Fault(f)) => Err(f),
                None => {
                    // 台本が尽きたら録音停止（テストを終わらせる）。
                    self.clock.advance(timeout_ms as f64);
                    self.stop.store(true, Ordering::Relaxed);
                    Ok(false)
                }
            }
        }
    }

    /// 開くたびに用意した結果を順に返す偽オープナ。
    pub struct FakeOpener {
        pub results: VecDeque<Result<FakeStream, String>>,
        pub opened: usize,
        pub stop: Arc<AtomicBool>,
    }

    impl StreamOpener for FakeOpener {
        fn open(&mut self) -> Result<Box<dyn CaptureStream>, String> {
            self.opened += 1;
            match self.results.pop_front() {
                Some(Ok(s)) => Ok(Box::new(s)),
                Some(Err(e)) => Err(e),
                None => {
                    // 台本が尽きたら停止（無限再試行でテストが止まらないように）。
                    self.stop.store(true, Ordering::Relaxed);
                    Err("exhausted".into())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc;

    struct Rig {
        clock: Arc<FakeClock>,
        stop: Arc<AtomicBool>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                clock: Arc::new(FakeClock::default()),
                stop: Arc::new(AtomicBool::new(false)),
            }
        }
        fn stream(&self, name: &str, sr: u32, ch: u16, steps: Vec<Step>) -> FakeStream {
            FakeStream {
                name: name.into(),
                sr,
                ch,
                steps: steps.into(),
                clock: self.clock.clone(),
                stop: self.stop.clone(),
            }
        }
        fn opener(&self, results: Vec<Result<FakeStream, String>>) -> FakeOpener {
            FakeOpener {
                results: VecDeque::from(results),
                opened: 0,
                stop: self.stop.clone(),
            }
        }
        fn run(
            &self,
            first: FakeStream,
            opener: &mut FakeOpener,
            stall: Option<f64>,
        ) -> SourceShared {
            let shared = SourceShared::new(Role::System);
            run_capture_loop(
                Box::new(first),
                opener,
                &shared,
                &self.stop,
                &*self.clock,
                stall,
            );
            shared
        }
    }

    fn chunks(n: usize, value: f32) -> Vec<Step> {
        (0..n)
            .map(|_| Step::Chunk {
                ms: 10.0,
                frames: 10,
                value,
            })
            .collect()
    }

    #[test]
    fn chunks_go_to_timeline_and_meter() {
        let rig = Rig::new();
        let first = rig.stream("Speakers", 1000, 1, chunks(5, 0.5));
        let mut opener = rig.opener(vec![]);
        let shared = rig.run(first, &mut opener, None);
        let segs = shared.timeline.into_inner().unwrap().finish();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].frames(), 50);
        let mut m = shared.meter.into_inner().unwrap();
        assert!((m.acc.take().peak - 0.5).abs() < 1e-6);
        assert_eq!(m.health, Health::Ok);
        assert_eq!(opener.opened, 0, "故障が無ければ開き直さない");
    }

    #[test]
    fn fault_reconnects_to_new_device_and_reports_name() {
        let rig = Rig::new();
        let mut steps = chunks(3, 0.1);
        steps.push(Step::Fault(StreamFault::DefaultChanged));
        let first = rig.stream("Speakers", 1000, 1, steps);
        let second = rig.stream("Headphones", 2000, 2, chunks(3, 0.2));
        let mut opener = rig.opener(vec![Ok(second)]);
        let shared = rig.run(first, &mut opener, None);
        assert_eq!(opener.opened, 1);
        let m = shared.meter.into_inner().unwrap();
        assert_eq!(m.device, "Headphones");
        assert_eq!(m.health, Health::Ok);
        assert_eq!(m.generation, 1);
        let segs = shared.timeline.into_inner().unwrap().finish();
        assert_eq!(segs.len(), 2, "再接続で新セグメント（形式も別）");
        assert_eq!((segs[1].sample_rate, segs[1].channels), (2000, 2));
    }

    #[test]
    fn reconnect_gap_is_silence_on_timeline() {
        // 30ms 録音 → 故障 → 2 回失敗（各 0.5 秒待ち）→ 成功。ギャップぶん後ろに置かれる。
        let rig = Rig::new();
        let mut steps = chunks(3, 0.1);
        steps.push(Step::Fault(StreamFault::DeviceLost("invalidated".into())));
        let first = rig.stream("A", 1000, 1, steps);
        let second = rig.stream("B", 1000, 1, chunks(3, 0.2));
        let mut opener = rig.opener(vec![
            Err("no device".into()),
            Err("no device".into()),
            Ok(second),
        ]);
        let shared = rig.run(first, &mut opener, None);
        assert_eq!(opener.opened, 3);
        let segs = shared.timeline.into_inner().unwrap().finish();
        assert_eq!(segs.len(), 2);
        assert!(
            segs[1].start_ms >= 30.0 + 1000.0 - 1.0,
            "ギャップ（約1秒）の後に置かれる: {}",
            segs[1].start_ms
        );
        let out = super::super::timeline::render_mono_16k(&segs);
        let gap_at = (500.0 * 16.0) as usize;
        assert_eq!(out[gap_at], 0.0, "ギャップは無音");
    }

    #[test]
    fn persistent_failure_reports_lost_then_recovers() {
        let rig = Rig::new();
        let first = rig.stream(
            "A",
            1000,
            1,
            vec![Step::Fault(StreamFault::DeviceLost("x".into()))],
        );
        // 5 秒以上失敗させる: 0.5 秒間隔で 11 回失敗 → Lost。
        let mut results: Vec<Result<FakeStream, String>> =
            (0..11).map(|_| Err("none".into())).collect();
        results.push(Ok(rig.stream("B", 1000, 1, chunks(2, 0.1))));
        let mut opener = rig.opener(results);
        let shared = SourceShared::new(Role::Mic);
        // 途中の状態を観測するため、別スレッドで回さず 1 回目の故障後の状態を確かめる代わりに
        // 結果（最終 ok）と、Lost を経由したこと（時刻が LOST_AFTER を超えた）を検証する。
        run_capture_loop(
            Box::new(first),
            &mut opener,
            &shared,
            &rig.stop,
            &*rig.clock,
            None,
        );
        assert!(rig.clock.now_ms() >= super::super::reconnect::LOST_AFTER_MS);
        let m = shared.meter.into_inner().unwrap();
        assert_eq!(m.health, Health::Ok, "最終的に復帰");
        assert_eq!(m.device, "B");
    }

    #[test]
    fn health_is_lost_while_no_device_for_long() {
        // 開き直しが永遠に失敗する（台本切れで停止）→ 最後の状態は Lost。
        let rig = Rig::new();
        let first = rig.stream(
            "A",
            1000,
            1,
            vec![Step::Fault(StreamFault::DeviceLost("x".into()))],
        );
        let results: Vec<Result<FakeStream, String>> =
            (0..20).map(|_| Err("none".into())).collect();
        let mut opener = rig.opener(results);
        let shared = rig.run(first, &mut opener, None);
        assert_eq!(shared.meter.into_inner().unwrap().health, Health::Lost);
    }

    #[test]
    fn input_stall_is_a_fault() {
        // マイク: 2 秒以上データが来ない → 開き直す。
        let rig = Rig::new();
        let mut steps = chunks(2, 0.1);
        steps.extend((0..25).map(|_| Step::Timeout { ms: 100.0 }));
        let first = rig.stream("Mic", 1000, 1, steps);
        let second = rig.stream("Mic2", 1000, 1, chunks(2, 0.1));
        let mut opener = rig.opener(vec![Ok(second)]);
        let shared = rig.run(first, &mut opener, Some(INPUT_STALL_MS));
        assert_eq!(opener.opened, 1);
        assert_eq!(shared.meter.into_inner().unwrap().device, "Mic2");
    }

    #[test]
    fn loopback_timeouts_are_not_a_fault() {
        // ループバックは無音時にデータが来ないのが正常。stall 判定しない。
        let rig = Rig::new();
        let mut steps = chunks(2, 0.1);
        steps.extend((0..50).map(|_| Step::Timeout { ms: 100.0 }));
        steps.extend(chunks(2, 0.1));
        let first = rig.stream("Spk", 1000, 1, steps);
        let mut opener = rig.opener(vec![]);
        let shared = rig.run(first, &mut opener, None);
        assert_eq!(opener.opened, 0);
        let segs = shared.timeline.into_inner().unwrap().finish();
        assert_eq!(segs.len(), 2, "5 秒の無音はギャップとして挿入される");
    }
}
