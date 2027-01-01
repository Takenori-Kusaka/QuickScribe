// トラックのタイムライン（ADR-0038 決定4 / ADR-0013 決定4・Phase 1 のドリフト処理）。純粋ロジック。
//
// 各トラックを「録音開始からの壁時計オフセット＋自分の形式を持つセグメント」の列として保持する。
// - チャンク到着時刻とセグメント内の想定時刻の差（lateness）が ±REANCHOR_MS を超え、その状態が
//   CONFIRM_MS 続いたら、その位置でセグメントを分けて壁時計に合わせ直す。
//   ループバックの無音ギャップ（パケットが来ない）を無音で埋め、2 デバイスのクロックドリフトを抑える。
//   一時的な処理遅延の「まとめ届き」（遅れ→すぐ追いつく）は分けない（誤って無音を挟まない）。
// - 再接続（mark_break）や形式変更では新セグメントを始める（形式はセグメントごとに保持）。
// - 停止時に各セグメントを 16kHz mono へ変換してオフセット位置へ置き、隙間は無音、重なりは後勝ち。

use crate::stt::WHISPER_SR;

/// 再アンカーの閾値（ms）。これを超えるずれが続いたら壁時計に合わせ直す＝トラック間の誤差上限の目安。
pub const REANCHOR_MS: f64 = 250.0;
/// ずれが「続いている」と確定するまでの到着時間幅（ms）。まとめ届き（一過性）と区別する。
pub const CONFIRM_MS: f64 = 400.0;

/// 連続音声の区間。`start_ms` は録音開始からの壁時計オフセット。
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start_ms: f64,
    pub sample_rate: u32,
    pub channels: u16,
    /// インターリーブ f32。
    pub samples: Vec<f32>,
}

impl Segment {
    fn ch(&self) -> usize {
        self.channels.max(1) as usize
    }
    /// 区間の終端（録音開始からの ms）。
    pub fn end_ms(&self) -> f64 {
        self.start_ms + self.frames_to_ms(self.frames())
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / self.ch()
    }
    fn frames_to_ms(&self, frames: usize) -> f64 {
        frames as f64 * 1000.0 / self.sample_rate.max(1) as f64
    }
}

/// 確定待ちのずれ（split_frame 以降が lateness 分ずれている疑い）。
#[derive(Debug, Clone, Copy)]
struct Pending {
    split_frame: usize,
    first_arrival_ms: f64,
    /// 観測したずれのうち 0 に最も近い値（遅れなら最小、進みなら最大）。適用量にする。
    extreme: f64,
    late: bool,
}

/// 1 トラック分のタイムライン。
#[derive(Debug, Default)]
pub struct TrackTimeline {
    segments: Vec<Segment>,
    pending: Option<Pending>,
    broken: bool,
}

impl TrackTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    /// テスト/偽キャプチャ用: 既存の音声を 1 セグメント（開始 0ms）として持つ。
    pub fn from_samples(samples: Vec<f32>, sample_rate: u32, channels: u16) -> Self {
        let mut t = Self::new();
        if !samples.is_empty() {
            t.segments.push(Segment {
                start_ms: 0.0,
                sample_rate,
                channels,
                samples,
            });
        }
        t
    }

    /// 既存のセグメント列から作る（テスト/偽キャプチャ用）。
    pub fn from_segments(segments: Vec<Segment>) -> Self {
        Self {
            segments,
            ..Self::default()
        }
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// チャンクを追加する。`arrival_ms` は受け取った時刻（録音開始からの ms）＝チャンク末尾の時刻とみなす。
    pub fn push(&mut self, arrival_ms: f64, data: &[f32], sample_rate: u32, channels: u16) {
        let ch = channels.max(1) as usize;
        let frames = data.len() / ch;
        if frames == 0 || sample_rate == 0 {
            return;
        }
        let chunk_ms = frames as f64 * 1000.0 / sample_rate as f64;
        let format_changed = self
            .segments
            .last()
            .is_none_or(|s| s.sample_rate != sample_rate || s.channels != channels);
        if self.broken || format_changed {
            self.apply_pending();
            self.segments.push(Segment {
                start_ms: (arrival_ms - chunk_ms).max(0.0),
                sample_rate,
                channels,
                samples: data[..frames * ch].to_vec(),
            });
            self.broken = false;
            return;
        }

        let seg = self.segments.last_mut().expect("checked above");
        let frames_before = seg.frames();
        let expected_end = seg.start_ms + seg.frames_to_ms(frames_before + frames);
        let lateness = arrival_ms - expected_end;
        seg.samples.extend_from_slice(&data[..frames * ch]);

        let exceeds = |l: f64, late: bool| {
            if late {
                l > REANCHOR_MS
            } else {
                l < -REANCHOR_MS
            }
        };
        match self.pending {
            Some(mut p) if exceeds(lateness, p.late) => {
                p.extreme = if p.late {
                    p.extreme.min(lateness)
                } else {
                    p.extreme.max(lateness)
                };
                self.pending = Some(p);
                if arrival_ms - p.first_arrival_ms >= CONFIRM_MS {
                    self.apply_pending();
                }
            }
            Some(_) => {
                // 一過性（まとめ届きで追いついた等）。確定せず破棄する。
                self.pending = None;
            }
            None => {
                if lateness.abs() > REANCHOR_MS {
                    self.pending = Some(Pending {
                        split_frame: frames_before,
                        first_arrival_ms: arrival_ms,
                        extreme: lateness,
                        late: lateness > 0.0,
                    });
                }
            }
        }
    }

    /// 再接続などでストリームが途切れたことを記録する。次の push は新セグメントになる。
    pub fn mark_break(&mut self) {
        self.apply_pending();
        self.broken = true;
    }

    /// 確定待ちのずれを適用して、全セグメントを返す（停止時）。
    pub fn finish(mut self) -> Vec<Segment> {
        self.apply_pending();
        self.segments
    }

    /// 確定待ちのずれを適用する: split_frame でセグメントを分け、後半を extreme だけずらす。
    fn apply_pending(&mut self) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let Some(seg) = self.segments.last_mut() else {
            return;
        };
        if p.split_frame == 0 {
            seg.start_ms = (seg.start_ms + p.extreme).max(0.0);
            return;
        }
        let tail = seg.samples.split_off(p.split_frame * seg.ch());
        let new_start = (seg.start_ms + seg.frames_to_ms(p.split_frame) + p.extreme).max(0.0);
        let (sample_rate, channels) = (seg.sample_rate, seg.channels);
        self.segments.push(Segment {
            start_ms: new_start,
            sample_rate,
            channels,
            samples: tail,
        });
    }
}

/// 16kHz の ms→サンプル位置。
fn ms_to_16k(ms: f64) -> usize {
    (ms.max(0.0) * WHISPER_SR as f64 / 1000.0).round() as usize
}

/// セグメント列を 16kHz mono の 1 本へ描画する（隙間は無音、重なりは後勝ち）。
/// 位置は録音開始（0ms）基準＝別トラックどうしで同じ時間軸になる。
pub fn render_mono_16k(segments: &[Segment]) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    for seg in segments {
        let mono = crate::record::to_mono_16k(&seg.samples, seg.sample_rate, seg.channels);
        let off = ms_to_16k(seg.start_ms);
        let end = off + mono.len();
        if out.len() < end {
            out.resize(end, 0.0);
        }
        out[off..end].copy_from_slice(&mono);
    }
    out
}

/// 保存用の原音を作る。全セグメントが同一形式ならその形式で（最初のセグメント開始を 0 とし、
/// 隙間は無音・重なりは後勝ち）返す。1 セグメントならコピーせずそのまま返す。
/// 形式が混在する（再接続でサンプルレート等が変わった）場合は `Err` でセグメントを返す。
pub fn into_native(mut segments: Vec<Segment>) -> Result<(Vec<f32>, u32, u16), Vec<Segment>> {
    let Some(first) = segments.first() else {
        return Ok((Vec::new(), WHISPER_SR, 1));
    };
    let (sr, ch, base) = (first.sample_rate, first.channels, first.start_ms);
    if segments
        .iter()
        .any(|s| s.sample_rate != sr || s.channels != ch)
    {
        return Err(segments);
    }
    if segments.len() == 1 {
        let s = segments.pop().expect("len 1");
        return Ok((s.samples, sr, ch));
    }
    let chn = ch.max(1) as usize;
    let mut out: Vec<f32> = Vec::new();
    for seg in segments {
        let off_frames = ((seg.start_ms - base).max(0.0) * sr as f64 / 1000.0).round() as usize;
        let off = off_frames * chn;
        let end = off + seg.samples.len();
        if out.len() < end {
            out.resize(end, 0.0);
        }
        out[off..end].copy_from_slice(&seg.samples);
    }
    Ok((out, sr, ch))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 1000; // 1 フレーム = 1ms で計算を読みやすくする。

    /// 10ms ごとに 10 フレームのチャンクが到着する理想的な流れを作る。
    fn steady(t: &mut TrackTimeline, from_ms: f64, chunks: usize, value: f32) -> f64 {
        let mut now = from_ms;
        for _ in 0..chunks {
            now += 10.0;
            t.push(now, &[value; 10], SR, 1);
        }
        now
    }

    #[test]
    fn first_chunk_is_anchored_at_arrival_minus_duration() {
        let mut t = TrackTimeline::new();
        t.push(110.0, &[0.1; 10], SR, 1);
        assert_eq!(t.segments().len(), 1);
        assert!((t.segments()[0].start_ms - 100.0).abs() < 1e-9);
    }

    #[test]
    fn steady_stream_stays_one_segment() {
        let mut t = TrackTimeline::new();
        steady(&mut t, 0.0, 100, 0.1);
        let segs = t.finish();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].frames(), 1000);
    }

    #[test]
    fn small_jitter_is_absorbed() {
        // ±100ms 程度の到着ゆらぎ（< REANCHOR_MS）は分けない。
        let mut t = TrackTimeline::new();
        let mut now = 0.0;
        for i in 0..100 {
            now += 10.0;
            let jitter = if i % 7 == 0 { 100.0 } else { 0.0 };
            t.push(now + jitter, &[0.1; 10], SR, 1);
        }
        assert_eq!(t.finish().len(), 1);
    }

    #[test]
    fn sustained_lateness_inserts_a_gap() {
        // 1 秒間パケットが来ない（ループバックの無音）→ 再開後は 1 秒後ろに置かれる。
        let mut t = TrackTimeline::new();
        let now = steady(&mut t, 0.0, 10, 0.1); // 0..100ms
        steady(&mut t, now + 1000.0, 60, 0.2); // 1100ms から再開
        let segs = t.finish();
        assert_eq!(segs.len(), 2, "{segs:?}");
        assert!((segs[0].start_ms - 0.0).abs() < 1e-9);
        assert_eq!(segs[0].frames(), 100);
        assert!(
            (segs[1].start_ms - 1100.0).abs() < 1.0,
            "{}",
            segs[1].start_ms
        );
        assert_eq!(segs[1].frames(), 600);
    }

    #[test]
    fn transient_stall_then_burst_is_not_a_gap() {
        // 処理が 400ms 止まり、溜まった 400ms 分がまとめて届く（音は連続）→ 無音を挟まない。
        let mut t = TrackTimeline::new();
        let now = steady(&mut t, 0.0, 20, 0.1); // 〜200ms
        let stalled = now + 400.0;
        for _ in 0..40 {
            t.push(stalled, &[0.1; 10], SR, 1); // 同時刻に 40 チャンク
        }
        steady(&mut t, stalled, 50, 0.1);
        let segs = t.finish();
        assert_eq!(segs.len(), 1, "{segs:?}");
        assert_eq!(segs[0].frames(), 200 + 400 + 500);
    }

    #[test]
    fn sustained_lead_reanchors_earlier() {
        // デバイスのクロックが速く、壁時計より 300ms 先行した状態が続く → 早い側へ合わせ直す。
        let mut t = TrackTimeline::new();
        let mut now = 0.0;
        for _ in 0..10 {
            now += 10.0;
            t.push(now, &[0.1; 10], SR, 1);
        }
        // 300 フレーム分が一気に増え（時刻は進まない）、以降は通常ペース。
        t.push(now, &[0.1; 300], SR, 1);
        for _ in 0..60 {
            now += 10.0;
            t.push(now, &[0.1; 10], SR, 1);
        }
        let segs = t.finish();
        assert_eq!(segs.len(), 2, "{segs:?}");
        // 2 本目は 1 本目の想定位置より前（重なり）に置かれる。
        let first_end = segs[0].start_ms + segs[0].frames() as f64;
        assert!(
            segs[1].start_ms < first_end,
            "{} < {}",
            segs[1].start_ms,
            first_end
        );
    }

    #[test]
    fn format_change_starts_new_segment() {
        let mut t = TrackTimeline::new();
        t.push(10.0, &[0.1; 10], SR, 1);
        t.push(20.0, &[0.1; 20], 2000, 1);
        let segs = t.finish();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].sample_rate, 2000);
        assert!((segs[1].start_ms - 10.0).abs() < 1e-9);
    }

    #[test]
    fn mark_break_starts_new_segment_at_wall_clock() {
        let mut t = TrackTimeline::new();
        steady(&mut t, 0.0, 10, 0.1); // 0..100
        t.mark_break();
        t.push(2010.0, &[0.2; 10], SR, 1);
        let segs = t.finish();
        assert_eq!(segs.len(), 2);
        assert!((segs[1].start_ms - 2000.0).abs() < 1e-9);
    }

    #[test]
    fn stereo_chunk_frames_are_counted_per_channel() {
        let mut t = TrackTimeline::new();
        t.push(10.0, &[0.1; 20], SR, 2); // 10 フレーム
        assert!((t.segments()[0].start_ms - 0.0).abs() < 1e-9);
        assert_eq!(t.segments()[0].frames(), 10);
    }

    fn seg(start_ms: f64, sr: u32, ch: u16, samples: Vec<f32>) -> Segment {
        Segment {
            start_ms,
            sample_rate: sr,
            channels: ch,
            samples,
        }
    }

    #[test]
    fn render_fills_gaps_with_silence() {
        // 16kHz mono: 0ms に 160 サンプル(10ms)、20ms に 160 サンプル → 間の 10ms は無音。
        let segs = vec![
            seg(0.0, WHISPER_SR, 1, vec![0.5; 160]),
            seg(20.0, WHISPER_SR, 1, vec![0.25; 160]),
        ];
        let out = render_mono_16k(&segs);
        assert_eq!(out.len(), 480);
        assert_eq!(out[100], 0.5);
        assert_eq!(out[200], 0.0, "ギャップは無音");
        assert_eq!(out[400], 0.25);
    }

    #[test]
    fn render_converts_each_segment_format() {
        // 32kHz ステレオ 10ms と 16kHz mono 10ms を同じ時間軸に置く。
        let segs = vec![
            seg(0.0, 32_000, 2, vec![0.5; 640]),
            seg(10.0, WHISPER_SR, 1, vec![0.25; 160]),
        ];
        let out = render_mono_16k(&segs);
        assert!((out.len() as i32 - 320).abs() <= 1);
        assert!((out[50] - 0.5).abs() < 1e-6);
        assert!((out[250] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn render_later_segment_overwrites_overlap() {
        let segs = vec![
            seg(0.0, WHISPER_SR, 1, vec![0.5; 320]),
            seg(10.0, WHISPER_SR, 1, vec![0.25; 160]),
        ];
        let out = render_mono_16k(&segs);
        assert_eq!(out.len(), 320);
        assert_eq!(out[100], 0.5);
        assert_eq!(out[200], 0.25, "重なりは後勝ち");
    }

    #[test]
    fn render_respects_absolute_offset_from_recording_start() {
        // 2 トラックを同じ時間軸に揃えるため、先頭の空きも無音で表す。
        let out = render_mono_16k(&[seg(100.0, WHISPER_SR, 1, vec![0.5; 16])]);
        assert_eq!(out.len(), 1600 + 16);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1600], 0.5);
    }

    #[test]
    fn native_single_segment_is_moved_as_is() {
        let raw: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let (out, sr, ch) = into_native(vec![seg(37.0, 48_000, 2, raw.clone())]).unwrap();
        assert_eq!((out, sr, ch), (raw, 48_000, 2));
    }

    #[test]
    fn native_uniform_segments_are_joined_with_gap() {
        // 1kHz ステレオ: 0ms に 2 フレーム、5ms に 1 フレーム → 3ms 分（6 サンプル）の無音。
        let segs = vec![
            seg(10.0, SR, 2, vec![1.0; 4]),
            seg(15.0, SR, 2, vec![2.0; 2]),
        ];
        let (out, sr, ch) = into_native(segs).unwrap();
        assert_eq!((sr, ch), (SR, 2));
        assert_eq!(
            out,
            vec![1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 2.0]
        );
    }

    #[test]
    fn native_mixed_formats_are_rejected() {
        let segs = vec![
            seg(0.0, SR, 1, vec![1.0; 4]),
            seg(5.0, 2000, 1, vec![2.0; 2]),
        ];
        assert_eq!(into_native(segs).unwrap_err().len(), 2);
    }

    #[test]
    fn native_empty_is_empty() {
        let (out, _, _) = into_native(Vec::new()).unwrap();
        assert!(out.is_empty());
    }
}
