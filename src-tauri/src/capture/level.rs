// 録音中のレベル計測と無音判定（ライブ監視 / ADR-0038 決定3）。純粋ロジックのみ。
// キャプチャスレッドが受け取ったチャンクごとに二乗和と最大値を足し込み（録音バッファ全体を
// コピーしない）、監視スレッドが 100ms ごとに取り出して dBFS へ変換・無音判定する。

/// dBFS の下限（無音 0.0 を -inf にせず表示可能な値へ丸める）。
pub const DB_FLOOR: f32 = -100.0;

/// 無音判定のピーク閾値（-70 dBFS）。ミュート/デジタル無音/何も再生されていないを拾う値。
/// 実機（USB コンデンサマイク・静かな部屋, 2026-12-29）で無発話時のピークが -55〜-90 dBFS だったため、
/// -60 dBFS では考え中の沈黙で警告が出すぎる。-70 dBFS にし、それでも出る静かな環境は柔らかい警告として許容する。
pub const SILENCE_PEAK: f32 = 0.000_316_227_8;

/// 無音がこの時間続いたら `silent` を報告する（考え中の沈黙で即警告しないよう 8 秒）。
pub const SILENCE_HOLD_MS: u64 = 8_000;

/// 1 区間（監視の 1 tick）分のレベル。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// 二乗平均平方根（0..1）。
    pub rms: f32,
    /// 絶対値の最大（0..1）。
    pub peak: f32,
}

/// チャンクを足し込んでレベルを求める累積器（インターリーブ済みサンプルをそのまま受ける）。
#[derive(Debug, Default, Clone)]
pub struct LevelAccumulator {
    sum_sq: f64,
    n: u64,
    peak: f32,
}

impl LevelAccumulator {
    /// チャンクを足し込む。O(チャンク長)・追加確保なし。
    pub fn add(&mut self, samples: &[f32]) {
        for &s in samples {
            let a = s.abs();
            if a > self.peak {
                self.peak = a;
            }
            self.sum_sq += f64::from(s) * f64::from(s);
        }
        self.n += samples.len() as u64;
    }

    /// これまでのレベルを返してリセットする（監視 tick ごとに呼ぶ）。サンプル無しは 0。
    pub fn take(&mut self) -> Level {
        let rms = if self.n == 0 {
            0.0
        } else {
            (self.sum_sq / self.n as f64).sqrt() as f32
        };
        let out = Level {
            rms,
            peak: self.peak,
        };
        *self = Self::default();
        out
    }
}

/// 振幅（0..1）を dBFS へ。0 以下は `DB_FLOOR`。
pub fn to_dbfs(x: f32) -> f32 {
    if x <= 0.0 {
        return DB_FLOOR;
    }
    (20.0 * x.log10()).max(DB_FLOOR)
}

/// 無音の継続を判定する状態機械。最後に信号（peak ≥ 閾値）を見た時刻から hold 経過で silent。
/// 開始直後も「開始時刻を最後の信号」とみなし、hold 経過まで silent にしない（起動直後の誤警告防止）。
#[derive(Debug, Clone)]
pub struct SilenceDetector {
    threshold: f32,
    hold_ms: u64,
    last_signal_ms: u64,
}

impl SilenceDetector {
    pub fn new(now_ms: u64, threshold: f32, hold_ms: u64) -> Self {
        Self {
            threshold,
            hold_ms,
            last_signal_ms: now_ms,
        }
    }

    /// 既定値（-70 dBFS / 8 秒）で作る。
    pub fn with_defaults(now_ms: u64) -> Self {
        Self::new(now_ms, SILENCE_PEAK, SILENCE_HOLD_MS)
    }

    /// tick ごとのピークで更新し、無音が続いているかを返す。
    pub fn update(&mut self, now_ms: u64, peak: f32) -> bool {
        if peak >= self.threshold {
            self.last_signal_ms = now_ms;
        }
        now_ms.saturating_sub(self.last_signal_ms) >= self.hold_ms
    }

    /// 計測をやり直す（再接続直後など。新デバイスに hold の猶予を与える）。
    pub fn reset(&mut self, now_ms: u64) {
        self.last_signal_ms = now_ms;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_accumulator_is_zero() {
        let mut a = LevelAccumulator::default();
        assert_eq!(
            a.take(),
            Level {
                rms: 0.0,
                peak: 0.0
            }
        );
    }

    #[test]
    fn rms_and_peak_of_constant_signal() {
        let mut a = LevelAccumulator::default();
        a.add(&[0.5, -0.5, 0.5, -0.5]);
        let l = a.take();
        assert!((l.rms - 0.5).abs() < 1e-6);
        assert!((l.peak - 0.5).abs() < 1e-6);
    }

    #[test]
    fn accumulates_across_chunks_and_resets_on_take() {
        // 2 チャンクに分けても 1 チャンクと同じ結果（増分計算）。take 後は 0 から。
        let mut a = LevelAccumulator::default();
        a.add(&[0.0, 0.0]);
        a.add(&[1.0, -1.0]);
        let l = a.take();
        assert!((l.rms - (0.5f32).sqrt()).abs() < 1e-6);
        assert_eq!(l.peak, 1.0);
        assert_eq!(
            a.take(),
            Level {
                rms: 0.0,
                peak: 0.0
            }
        );
    }

    #[test]
    fn dbfs_conversion() {
        assert!((to_dbfs(1.0) - 0.0).abs() < 1e-4);
        assert!((to_dbfs(0.1) + 20.0).abs() < 1e-4);
        assert!((to_dbfs(SILENCE_PEAK) + 70.0).abs() < 1e-3);
        assert_eq!(to_dbfs(0.0), DB_FLOOR);
        assert_eq!(to_dbfs(1e-9), DB_FLOOR);
    }

    #[test]
    fn silence_detector_not_silent_before_hold() {
        let mut d = SilenceDetector::new(0, 0.001, 8_000);
        assert!(!d.update(100, 0.0));
        assert!(!d.update(7_999, 0.0));
    }

    #[test]
    fn silence_detector_silent_after_hold_without_signal() {
        let mut d = SilenceDetector::new(0, 0.001, 8_000);
        assert!(d.update(8_000, 0.0));
        assert!(d.update(9_000, 0.0009), "閾値未満は信号とみなさない");
    }

    #[test]
    fn silence_detector_signal_clears_and_restarts_hold() {
        let mut d = SilenceDetector::new(0, 0.001, 8_000);
        assert!(d.update(10_000, 0.0));
        assert!(!d.update(10_100, 0.2), "信号で即解除");
        assert!(!d.update(18_000, 0.0));
        assert!(
            d.update(18_100, 0.0),
            "最後の信号から hold 経過で再び silent"
        );
    }

    #[test]
    fn silence_detector_reset_gives_new_grace() {
        let mut d = SilenceDetector::new(0, 0.001, 8_000);
        assert!(d.update(9_000, 0.0));
        d.reset(9_000);
        assert!(!d.update(9_100, 0.0));
    }
}
