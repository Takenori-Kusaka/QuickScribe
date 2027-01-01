// デバイス再接続の状態機械（ADR-0038 決定4）。純粋ロジック（時刻は引数で受ける）。
// 失敗中は RETRY_FAST_MS ごとに再試行し、LOST_AFTER_MS 続いたら Lost（以後 RETRY_SLOW_MS ごと）。
// 録音そのものは止めない（もう一方のトラックは録り続け、戻ればこのトラックも再開する）。

/// 失敗直後の再試行間隔（ms）。
pub const RETRY_FAST_MS: f64 = 500.0;
/// この時間失敗が続いたら Lost と報告する（ms）。
pub const LOST_AFTER_MS: f64 = 5_000.0;
/// Lost 後の再試行間隔（ms）。
pub const RETRY_SLOW_MS: f64 = 2_000.0;

/// ソースの接続状態（UI の ok/reconnecting/lost に対応。silent は監視側で重ねる）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    Reconnecting,
    Lost,
}

#[derive(Debug, Default, Clone)]
pub struct ReconnectPolicy {
    lost_at: Option<f64>,
    next_attempt_ms: f64,
}

impl ReconnectPolicy {
    /// ストリームを失った。最初の再試行は即時（既定デバイス変更なら新デバイスへすぐ移る）。
    pub fn on_lost(&mut self, now_ms: f64) {
        if self.lost_at.is_none() {
            self.lost_at = Some(now_ms);
        }
        self.next_attempt_ms = now_ms;
    }

    /// 今、開き直しを試みるべきか。
    pub fn should_attempt(&self, now_ms: f64) -> bool {
        self.lost_at.is_some() && now_ms >= self.next_attempt_ms
    }

    /// 開き直しに失敗した。次の試行時刻を決める。
    pub fn on_attempt_failed(&mut self, now_ms: f64) {
        let lost_for = self.lost_at.map_or(0.0, |t| now_ms - t);
        let interval = if lost_for >= LOST_AFTER_MS {
            RETRY_SLOW_MS
        } else {
            RETRY_FAST_MS
        };
        self.next_attempt_ms = now_ms + interval;
    }

    /// 開き直しに成功した。
    pub fn on_reconnected(&mut self) {
        self.lost_at = None;
    }

    pub fn health(&self, now_ms: f64) -> Health {
        match self.lost_at {
            None => Health::Ok,
            Some(t) if now_ms - t >= LOST_AFTER_MS => Health::Lost,
            Some(_) => Health::Reconnecting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_by_default_and_no_attempts() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.health(0.0), Health::Ok);
        assert!(!p.should_attempt(1e9));
    }

    #[test]
    fn first_attempt_is_immediate_after_loss() {
        let mut p = ReconnectPolicy::default();
        p.on_lost(1000.0);
        assert!(p.should_attempt(1000.0));
        assert_eq!(p.health(1000.0), Health::Reconnecting);
    }

    #[test]
    fn retries_fast_then_reports_lost_and_retries_slowly() {
        let mut p = ReconnectPolicy::default();
        p.on_lost(0.0);
        p.on_attempt_failed(0.0);
        assert!(!p.should_attempt(499.0));
        assert!(p.should_attempt(500.0));
        assert_eq!(p.health(4_999.0), Health::Reconnecting);
        assert_eq!(p.health(5_000.0), Health::Lost);
        p.on_attempt_failed(5_000.0);
        assert!(!p.should_attempt(6_999.0), "Lost 後はゆっくり再試行");
        assert!(p.should_attempt(7_000.0));
    }

    #[test]
    fn reconnect_restores_ok() {
        let mut p = ReconnectPolicy::default();
        p.on_lost(0.0);
        p.on_attempt_failed(0.0);
        p.on_reconnected();
        assert_eq!(p.health(10_000.0), Health::Ok);
        assert!(!p.should_attempt(10_000.0));
    }

    #[test]
    fn repeated_loss_keeps_original_loss_time() {
        // 再試行中にさらに on_lost が来ても、Lost 判定の起点は最初の喪失時刻。
        let mut p = ReconnectPolicy::default();
        p.on_lost(0.0);
        p.on_lost(3_000.0);
        assert_eq!(p.health(5_000.0), Health::Lost);
    }
}
