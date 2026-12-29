// 録音中のライブ監視（ADR-0038 決定3）。100ms ごとに各ソースのレベル・デバイス名・状態を集計し、
// 呼び出し側（lib.rs が Tauri イベント `rec-monitor` へ送る）へ渡す。
// データ到着に依存せず時間で回す（ループバックは無音時にパケットが来ないため）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use super::device::{Clock, SourceShared};
use super::level::{to_dbfs, SilenceDetector};
use super::reconnect::Health;

/// 監視の間隔（ms）。約 10Hz。
pub const MONITOR_INTERVAL_MS: u64 = 100;

/// 1 ソース分の監視値（フロントは camelCase で受ける）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceMonitor {
    /// "mic" | "system"。
    pub role: &'static str,
    pub device: String,
    /// "ok" | "silent" | "reconnecting" | "lost"。
    pub status: &'static str,
    pub rms_db: f32,
    pub peak_db: f32,
}

/// 1 tick 分の監視値（全ソース）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MonitorSnapshot {
    pub sources: Vec<SourceMonitor>,
}

/// 監視値の送り先。
pub type MonitorSink = Arc<dyn Fn(MonitorSnapshot) + Send + Sync>;

/// tick ごとの集計状態（ソースごとの無音判定）。純粋に近い（共有状態を読むだけ）。
pub struct MonitorTicker {
    detectors: Vec<(SilenceDetector, u32)>,
}

impl MonitorTicker {
    pub fn new(now_ms: u64, n_sources: usize) -> Self {
        Self {
            detectors: (0..n_sources)
                .map(|_| (SilenceDetector::with_defaults(now_ms), 0))
                .collect(),
        }
    }

    /// 各ソースのレベルを取り出し（累積器はリセット）、状態を決めて返す。
    pub fn tick(&mut self, now_ms: u64, sources: &[Arc<SourceShared>]) -> MonitorSnapshot {
        let mut out = Vec::with_capacity(sources.len());
        for (i, src) in sources.iter().enumerate() {
            let (level, device, health, generation) = match src.meter.lock() {
                Ok(mut m) => (m.acc.take(), m.device.clone(), m.health, m.generation),
                Err(_) => continue,
            };
            let (det, seen_gen) = &mut self.detectors[i];
            if *seen_gen != generation {
                // 開き直した直後: 新デバイスに無音判定の猶予を与える。
                det.reset(now_ms);
                *seen_gen = generation;
            }
            let silent = det.update(now_ms, level.peak);
            let status = match health {
                Health::Reconnecting => "reconnecting",
                Health::Lost => "lost",
                Health::Ok if silent => "silent",
                Health::Ok => "ok",
            };
            if health != Health::Ok {
                det.reset(now_ms);
            }
            out.push(SourceMonitor {
                role: src.role.as_str(),
                device,
                status,
                rms_db: to_dbfs(level.rms),
                peak_db: to_dbfs(level.peak),
            });
        }
        MonitorSnapshot { sources: out }
    }
}

/// 監視スレッドを起動する。`stop` が立つまで MONITOR_INTERVAL_MS ごとに sink へ送る。
pub fn spawn_monitor(
    sources: Vec<Arc<SourceShared>>,
    stop: Arc<AtomicBool>,
    clock: Arc<dyn Clock>,
    sink: MonitorSink,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut ticker = MonitorTicker::new(clock.now_ms() as u64, sources.len());
        while !stop.load(Ordering::Relaxed) {
            clock.sleep_ms(MONITOR_INTERVAL_MS);
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let snap = ticker.tick(clock.now_ms() as u64, &sources);
            sink(snap);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::device::Role;
    use super::super::level::{DB_FLOOR, SILENCE_HOLD_MS};
    use super::*;

    fn src(role: Role, device: &str) -> Arc<SourceShared> {
        let s = SourceShared::new(role);
        s.meter.lock().unwrap().device = device.into();
        Arc::new(s)
    }

    #[test]
    fn tick_reports_each_source() {
        let mic = src(Role::Mic, "USB Mic");
        let sys = src(Role::System, "Speakers");
        mic.meter.lock().unwrap().acc.add(&[0.1, -0.1]);
        let mut t = MonitorTicker::new(0, 2);
        let snap = t.tick(100, &[mic.clone(), sys.clone()]);
        assert_eq!(snap.sources.len(), 2);
        let m = &snap.sources[0];
        assert_eq!(
            (m.role, m.device.as_str(), m.status),
            ("mic", "USB Mic", "ok")
        );
        assert!((m.peak_db + 20.0).abs() < 1e-3);
        assert!((m.rms_db + 20.0).abs() < 1e-3);
        let s = &snap.sources[1];
        assert_eq!((s.role, s.status), ("system", "ok"));
        assert_eq!(s.peak_db, DB_FLOOR);
        // 累積器は tick ごとにリセットされる。
        assert_eq!(t.tick(200, &[mic, sys]).sources[0].peak_db, DB_FLOOR);
    }

    #[test]
    fn tick_marks_silent_after_hold() {
        let mic = src(Role::Mic, "Mic");
        let mut t = MonitorTicker::new(0, 1);
        assert_eq!(
            t.tick(SILENCE_HOLD_MS - 100, std::slice::from_ref(&mic))
                .sources[0]
                .status,
            "ok"
        );
        assert_eq!(
            t.tick(SILENCE_HOLD_MS, std::slice::from_ref(&mic)).sources[0].status,
            "silent"
        );
        mic.meter.lock().unwrap().acc.add(&[0.3]);
        assert_eq!(
            t.tick(SILENCE_HOLD_MS + 100, &[mic]).sources[0].status,
            "ok"
        );
    }

    #[test]
    fn tick_reports_reconnecting_and_lost_over_silent() {
        let sys = src(Role::System, "Spk");
        let mut t = MonitorTicker::new(0, 1);
        sys.meter.lock().unwrap().health = Health::Reconnecting;
        assert_eq!(
            t.tick(SILENCE_HOLD_MS * 2, std::slice::from_ref(&sys))
                .sources[0]
                .status,
            "reconnecting"
        );
        sys.meter.lock().unwrap().health = Health::Lost;
        assert_eq!(
            t.tick(SILENCE_HOLD_MS * 3, std::slice::from_ref(&sys))
                .sources[0]
                .status,
            "lost"
        );
    }

    #[test]
    fn reconnect_generation_resets_silence_grace() {
        let sys = src(Role::System, "Spk");
        let mut t = MonitorTicker::new(0, 1);
        assert_eq!(
            t.tick(SILENCE_HOLD_MS, std::slice::from_ref(&sys)).sources[0].status,
            "silent"
        );
        {
            let mut m = sys.meter.lock().unwrap();
            m.generation += 1;
            m.device = "Headphones".into();
        }
        let snap = t.tick(SILENCE_HOLD_MS + 100, &[sys]);
        assert_eq!(snap.sources[0].status, "ok", "新デバイスには猶予を与える");
        assert_eq!(snap.sources[0].device, "Headphones");
    }

    #[test]
    fn spawned_monitor_emits_until_stopped() {
        use super::super::device::fakes::FakeClock;
        let clock: Arc<FakeClock> = Arc::new(FakeClock::default());
        let stop = Arc::new(AtomicBool::new(false));
        let got = Arc::new(std::sync::Mutex::new(0usize));
        let got_s = got.clone();
        let stop_s = stop.clone();
        let sink: MonitorSink = Arc::new(move |snap: MonitorSnapshot| {
            assert_eq!(snap.sources.len(), 1);
            let mut g = got_s.lock().unwrap();
            *g += 1;
            if *g >= 3 {
                stop_s.store(true, Ordering::Relaxed);
            }
        });
        let h = spawn_monitor(vec![src(Role::Mic, "Mic")], stop, clock, sink);
        h.join().unwrap();
        assert_eq!(*got.lock().unwrap(), 3);
    }
}
