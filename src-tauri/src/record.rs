// 録音(AudioCaptureService の実装 / S1.1・S1.3・ADR-0038)。
// 各ソース（マイク=cpal / システム音=Windows wasapi ループバック）を専用スレッドでキャプチャし
// （capture::device の共通ループ）、壁時計基準のタイムラインへ置く。故障（デバイスの切替・抜き差し）
// では開き直して録音を続ける。録音中は capture::monitor が 100ms ごとにレベル・状態を通知する。
// 停止時に各トラックを 16kHz mono へ変換して whisper(stt) へ渡す。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use cpal::traits::HostTrait;

use crate::capture::device::{self, Clock, RealClock, Role, SourceShared, StreamOpener};
use crate::capture::monitor::{self, MonitorSink};
use crate::capture::timeline::{self, Segment};
use crate::stt::{resample_linear, WHISPER_SR};

/// 単一ソースのキャプチャ（停止フラグ・共有状態・キャプチャスレッド）。
struct Capture {
    stop: Arc<AtomicBool>,
    shared: Arc<SourceShared>,
    join: JoinHandle<()>,
}

impl Capture {
    /// 停止してスレッドを join し、タイムラインのセグメント列を返す。
    fn finish(self) -> Result<Vec<Segment>, String> {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.join.join();
        let tl = std::mem::take(
            &mut *self
                .shared
                .timeline
                .lock()
                .map_err(|_| crate::errcode::E_REC_BUFFER.to_string())?,
        );
        Ok(tl.finish())
    }

    /// 開始失敗時の後始末（既に開いた他ソースを止める）。
    #[cfg_attr(not(windows), allow(dead_code))]
    fn abort(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.join.join();
    }
}

/// 録音の組み立て方（停止時の出力形を決める）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 1 ソース（マイク or ループバック）。
    Single,
    /// マイク＋システム音を 1 本に合成（S1.3 Phase1）。
    Mix,
    /// マイク＋システム音を 2 本の別トラックで返す（ADR-0038 決定1）。captures[0]=マイク, [1]=システム音。
    Dual,
}

/// 録音中のハンドル。1ソース（マイク/ループバック）または複数ソース（ミックス/別トラック）を保持する。
pub struct Recording {
    mode: Mode,
    captures: Vec<Capture>,
    /// ライブ監視スレッド（停止フラグ・スレッド）。監視先が無い（テスト等）なら None。
    monitor: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

/// Tauri 管理状態。録音は単一インスタンスのみ保持する。
#[derive(Default)]
pub struct RecorderState {
    pub current: Mutex<Option<Recording>>,
}

/// 保存用の原音を保持するか（#663）。原音は 16k mono の約6倍のRAMを占めるため、
/// 音声保存OFF（既定）では誰も読まないまま抱え込まないよう、停止時点で切り捨てる。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeepRaw {
    Yes,
    No,
}

/// 保存用の原音（インターリーブ f32）。
#[derive(Debug, Clone, PartialEq)]
pub struct RawAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
}

/// 別トラック録音の停止後データ（ADR-0038）。2 本は同じ時間軸（録音開始=0）の 16k mono。
pub struct DualRecorded {
    pub mic16k: Vec<f32>,
    pub system16k: Vec<f32>,
    /// 保存用の原音（`KeepRaw::No` なら None）。
    pub mic_raw: Option<RawAudio>,
    pub system_raw: Option<RawAudio>,
}

/// 録音停止後の音声データ。文字起こし用(16kHz mono)と保存用(原音)を併せ持つ。
pub struct Recorded {
    /// 文字起こし用に 16kHz mono へ変換済みの音声。
    pub mono16k: Vec<f32>,
    /// 保存用の原音（インターリーブ f32・原サンプルレート/チャンネル）。
    /// `KeepRaw::No` なら `None`（保存しないので保持しない）。
    pub raw: Option<Vec<f32>>,
    pub sample_rate: u32,
    pub channels: u16,
    /// 別トラック録音（dual）のときだけ Some。このとき `mono16k`/`raw` は空（合成音は作らない）。
    pub dual: Option<DualRecorded>,
}

/// 1 トラックのセグメント列から、文字起こし用 16k mono と（必要なら）保存用の原音を作る。
/// 原音は形式が 1 種類ならその形式（隙間は無音）、再接続で形式が混在したら 16k mono（ADR-0038 決定5）。
fn render_track(segments: Vec<Segment>, keep: KeepRaw) -> Recorded {
    let mono16k = timeline::render_mono_16k(&segments);
    let (sr0, ch0) = segments
        .first()
        .map_or((WHISPER_SR, 1), |s| (s.sample_rate, s.channels));
    match keep {
        KeepRaw::No => Recorded {
            mono16k,
            raw: None,
            sample_rate: sr0,
            channels: ch0,
            dual: None,
        },
        KeepRaw::Yes => match timeline::into_native(segments) {
            Ok((raw, sample_rate, channels)) => Recorded {
                mono16k,
                raw: Some(raw),
                sample_rate,
                channels,
                dual: None,
            },
            Err(_) => Recorded {
                raw: Some(mono16k.clone()),
                mono16k,
                sample_rate: WHISPER_SR,
                channels: 1,
                dual: None,
            },
        },
    }
}

impl Recording {
    fn stop_monitor(&mut self) {
        if let Some((stop, join)) = self.monitor.take() {
            stop.store(true, Ordering::Relaxed);
            let _ = join.join();
        }
    }

    /// 録音を停止し、文字起こし用(16kHz mono)と保存用(原音)の音声を返す。
    /// 複数ソース（ミックス）の場合は各々を同じ時間軸の16k monoへ変換してから加算合成する（S1.3 Phase1）。
    /// `keep` が `KeepRaw::No` なら保存用の原音は返さず、この関数を抜けた時点で解放する。
    pub fn finish(mut self, keep: KeepRaw) -> Result<Recorded, String> {
        self.stop_monitor();
        // 全ソースに先に停止を伝えてから join する（順に止めると後のソースだけ長く録れてしまう）。
        for cap in &self.captures {
            cap.stop.store(true, Ordering::Relaxed);
        }
        let mut tracks: Vec<Vec<Segment>> = Vec::new();
        for cap in std::mem::take(&mut self.captures) {
            tracks.push(cap.finish()?);
        }
        // 単一ソース: 従来どおり原音を保存用に保持（回帰不変・R5）。
        if self.mode == Mode::Single || tracks.len() == 1 {
            return Ok(render_track(tracks.pop().unwrap_or_default(), keep));
        }
        // 別トラック: 合成せず 2 本を返す（ADR-0038 決定1・5）。
        if self.mode == Mode::Dual {
            let system = tracks.pop().unwrap_or_default();
            let mic = tracks.pop().unwrap_or_default();
            // 2 本を録音開始=0・同じ長さにそろえる（保存した 2 ファイルを重ねて聞ける／再文字起こしできる）。
            let total_ms = [&mic, &system]
                .iter()
                .flat_map(|t| t.iter().map(Segment::end_ms))
                .fold(0.0f64, f64::max);
            let total16k = (total_ms * WHISPER_SR as f64 / 1000.0).round() as usize;
            let (mic16k, mic_raw) = aligned_track(mic, keep, total_ms, total16k);
            let (system16k, system_raw) = aligned_track(system, keep, total_ms, total16k);
            return Ok(Recorded {
                mono16k: Vec::new(),
                raw: None,
                sample_rate: WHISPER_SR,
                channels: 1,
                dual: Some(DualRecorded {
                    mic16k,
                    system16k,
                    mic_raw,
                    system_raw,
                }),
            });
        }
        // ミックス: 各ソースを同じ時間軸の16k monoへ描画し加算合成（R2）。保存用も合成後の16k mono。
        let mono_parts: Vec<Vec<f32>> = tracks
            .iter()
            .map(|segs| timeline::render_mono_16k(segs))
            .collect();
        drop(tracks);
        let mono16k = mix_16k(&mono_parts);
        Ok(Recorded {
            raw: match keep {
                KeepRaw::Yes => Some(mono16k.clone()),
                KeepRaw::No => None,
            },
            mono16k,
            sample_rate: WHISPER_SR,
            channels: 1,
            dual: None,
        })
    }
}

/// テスト専用: 偽キャプチャから Recording を組み立てる（実デバイス不要で finish/停止経路を検証）。
/// 各要素は開始 0ms の 1 セグメント。先頭=マイク、2 番目以降=システム音。
/// cfg(test) 限定のため公開挙動は不変。
#[cfg(test)]
pub(crate) fn test_recording(parts: Vec<(Vec<f32>, u32, u16)>) -> Recording {
    Recording {
        mode: if parts.len() == 1 { Mode::Single } else { Mode::Mix },
        captures: parts
            .into_iter()
            .enumerate()
            .map(|(i, (data, sample_rate, channels))| Capture {
                stop: Arc::new(AtomicBool::new(false)),
                shared: Arc::new(SourceShared::with_timeline(
                    if i == 0 { Role::Mic } else { Role::System },
                    crate::capture::timeline::TrackTimeline::from_samples(data, sample_rate, channels),
                )),
                join: std::thread::spawn(|| {}),
            })
            .collect(),
        monitor: None,
    }
}

/// テスト専用: 別トラック録音（マイク・システム音のセグメント列）を組み立てる。
#[cfg(test)]
pub(crate) fn test_recording_dual(mic: Vec<Segment>, system: Vec<Segment>) -> Recording {
    let cap = |role, segs| Capture {
        stop: Arc::new(AtomicBool::new(false)),
        shared: Arc::new(SourceShared::with_timeline(
            role,
            crate::capture::timeline::TrackTimeline::from_segments(segs),
        )),
        join: std::thread::spawn(|| {}),
    };
    Recording {
        mode: Mode::Dual,
        captures: vec![cap(Role::Mic, mic), cap(Role::System, system)],
        monitor: None,
    }
}

/// 別トラック録音の 1 本を、録音開始=0・長さ `total_ms` の 16k mono と保存用の原音にする（ADR-0038 決定5）。
/// 原音は先頭（最初のパケットまで）と末尾を無音で埋める。空のトラック（何も再生されずループバックに
/// パケットが来なかった等）は原音を持たない＝保存は 16k mono の無音にフォールバックする。
fn aligned_track(
    segments: Vec<Segment>,
    keep: KeepRaw,
    total_ms: f64,
    total16k: usize,
) -> (Vec<f32>, Option<RawAudio>) {
    let mut mono = timeline::render_mono_16k(&segments);
    mono.resize(total16k, 0.0);
    if keep == KeepRaw::No || segments.is_empty() {
        return (mono, None);
    }
    let start_ms = segments[0].start_ms;
    let raw = match timeline::into_native(segments) {
        Ok((mut samples, sample_rate, channels)) => {
            let ch = channels.max(1) as usize;
            let frames = |ms: f64| (ms * sample_rate as f64 / 1000.0).round() as usize;
            let mut out = vec![0.0f32; frames(start_ms) * ch];
            out.append(&mut samples);
            out.resize(frames(total_ms).max(out.len() / ch) * ch, 0.0);
            RawAudio {
                samples: out,
                sample_rate,
                channels,
            }
        }
        // 途中で形式が変わった（デバイス切替）→ 16k mono で保存（既に録音開始=0・同じ長さ）。
        Err(_) => RawAudio {
            samples: mono.clone(),
            sample_rate: WHISPER_SR,
            channels: 1,
        },
    };
    (mono, Some(raw))
}

/// 複数の 16kHz mono ストリームを加算合成し [-1,1] にクリップする（S1.3 Phase1 / 純粋）。
/// 長さは最長に合わせ、短いストリームは無音として扱う（片側欠損でも他方は残る・R3）。
fn mix_16k(parts: &[Vec<f32>]) -> Vec<f32> {
    let len = parts.iter().map(|p| p.len()).max().unwrap_or(0);
    let mut out = vec![0.0f32; len];
    for p in parts {
        for (i, &s) in p.iter().enumerate() {
            out[i] += s;
        }
    }
    for s in out.iter_mut() {
        *s = s.clamp(-1.0, 1.0);
    }
    out
}

/// 録音ソース(マイク入力 / 出力デバイスのループバック)の記述子(S1.3 / ADR-0013)。
/// フロントの統一デバイス選択UIへ種別ラベル付きで一列に並べる。
#[derive(serde::Serialize, Clone)]
pub struct AudioSource {
    /// 入力=デバイス名、ループバック=レンダーデバイスID。空文字は「OS既定」を意味する。
    pub id: String,
    /// 表示名。
    pub label: String,
    /// "input"(マイク) | "loopback"(システム音)。
    pub kind: String,
}

/// 録音ソースを列挙する(S1.2/S1.3)。マイク入力＋(Windowsのみ)出力デバイスのループバック。
pub fn list_audio_sources() -> Result<Vec<AudioSource>, String> {
    let mut out: Vec<AudioSource> = Vec::new();
    let host = cpal::default_host();
    if let Ok(devices) = host.input_devices() {
        let mut seen: Vec<String> = Vec::new();
        for d in devices {
            // cpal0.18: DeviceTrait::name() は廃止、Display で名前を得る。
            let name = d.to_string();
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            out.push(AudioSource {
                id: name.clone(),
                label: name,
                kind: "input".into(),
            });
        }
    }
    #[cfg(windows)]
    out.extend(list_loopback_sources());
    Ok(out)
}

/// Windows: 出力(レンダー)デバイスをループバック録音ソースとして列挙する。
/// COMアパートメントを確定させるため専用スレッド(MTA)で実行する
/// (Tauriワーカースレッドはアパートメント未確定のことがあるため)。
#[cfg(windows)]
fn list_loopback_sources() -> Vec<AudioSource> {
    std::thread::spawn(|| {
        use wasapi::{Direction, DeviceEnumerator};
        let mut out = Vec::new();
        let _ = wasapi::initialize_mta().ok();
        let enumerator = match DeviceEnumerator::new() {
            Ok(e) => e,
            Err(_) => return out,
        };
        let collection = match enumerator.get_device_collection(Direction::Render) {
            Ok(c) => c,
            Err(_) => return out,
        };
        let n = collection.get_nbr_devices().unwrap_or(0);
        for i in 0..n {
            if let Ok(dev) = collection.get_device_at_index(i) {
                let id = dev.get_id().unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                let name = dev
                    .get_friendlyname()
                    .unwrap_or_else(|_| "出力デバイス".into());
                out.push(AudioSource {
                    id,
                    label: format!("システム音: {name}"),
                    kind: "loopback".into(),
                });
            }
        }
        out
    })
    .join()
    .unwrap_or_default()
}

/// 録音を開始する。kind により録音ソースを切り替える:
/// "loopback"=出力デバイスのループバック(Windows) / "mix"=既定マイク＋システム音 同時取得(Windows) /
/// それ以外=マイク入力。device は入力=デバイス名 / ループバック=レンダーデバイスID（空=OS既定に追従）。
/// `sink` があれば録音中のライブ監視（レベル・デバイス名・状態）を約100msごとに送る（ADR-0038）。
pub fn start(
    device: Option<String>,
    kind: Option<String>,
    sink: Option<MonitorSink>,
) -> Result<Recording, String> {
    // 同じ録音の全トラックで 1 つの時計を共有する（時間軸を揃える）。
    let clock: Arc<dyn Clock> = Arc::new(RealClock::new());
    let (mode, captures) = match kind.as_deref() {
        Some("loopback") => (Mode::Single, vec![start_loopback(device, clock.clone())?]),
        Some("mix") => (
            Mode::Mix,
            start_mic_and_system(device, clock.clone(), crate::errcode::E_MIXED_UNSUPPORTED)?,
        ),
        // 別トラック（ADR-0038）: 取得は mix と同じ 2 ソース。停止時に合成せず 2 本で返す。
        Some("dual") => (
            Mode::Dual,
            start_mic_and_system(device, clock.clone(), crate::errcode::E_DUAL_UNSUPPORTED)?,
        ),
        _ => (Mode::Single, vec![start_mic(device, clock.clone())?]),
    };
    let monitor = sink.map(|sink| {
        let stop = Arc::new(AtomicBool::new(false));
        let sources = captures.iter().map(|c| c.shared.clone()).collect();
        let join = monitor::spawn_monitor(sources, stop.clone(), clock, sink);
        (stop, join)
    });
    Ok(Recording {
        mode,
        captures,
        monitor,
    })
}

/// 既定マイク＋指定/既定の出力デバイスを同時に開く（S1.3 Phase1）。片方が失敗したら他方を止める。
/// Windows 以外は `unsupported`（mix / dual で別コード）を返す。
fn start_mic_and_system(
    device: Option<String>,
    clock: Arc<dyn Clock>,
    unsupported: &'static str,
) -> Result<Vec<Capture>, String> {
    #[cfg(windows)]
    {
        let _ = unsupported;
        let mic = start_mic(None, clock.clone())?;
        match start_loopback(device, clock) {
            Ok(sys) => Ok(vec![mic, sys]),
            Err(e) => {
                mic.abort();
                Err(e)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (device, clock);
        Err(unsupported.into())
    }
}

/// マイク入力のキャプチャを開始する。device_name 指定時はその入力デバイス(無ければ既定にフォールバック)。
/// マイクは無音でもデータが来続けるため、来なくなったら止まったとみなして開き直す（ADR-0038 決定4）。
fn start_mic(device_name: Option<String>, clock: Arc<dyn Clock>) -> Result<Capture, String> {
    spawn_capture(
        Role::Mic,
        crate::capture::cpal_input::CpalInputOpener { device_name },
        clock,
        Some(device::INPUT_STALL_MS),
        crate::errcode::E_REC_THREAD_INIT,
    )
}

/// Windows: 選択した出力デバイスをループバック録音する(S1.3 / ADR-0013)。
/// 無音時はパケットが来ないのが正常なので停止判定はしない（生存確認はストリーム側で行う）。
fn start_loopback(device_id: Option<String>, clock: Arc<dyn Clock>) -> Result<Capture, String> {
    #[cfg(windows)]
    {
        spawn_capture(
            Role::System,
            crate::capture::loopback::LoopbackOpener { device_id },
            clock,
            None,
            crate::errcode::E_LOOPBACK_THREAD_INIT,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (device_id, clock);
        Err(crate::errcode::E_LOOPBACK_UNSUPPORTED.into())
    }
}

/// キャプチャスレッドを起動する。最初のオープンの成否を待って返す（失敗は従来どおり録音開始エラー）。
/// 以後の故障は capture::device::run_capture_loop が開き直す。
fn spawn_capture<O: StreamOpener + Send + 'static>(
    role: Role,
    mut opener: O,
    clock: Arc<dyn Clock>,
    stall_ms: Option<f64>,
    thread_init_err: &'static str,
) -> Result<Capture, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(SourceShared::new(role));
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let stop_t = stop.clone();
    let shared_t = shared.clone();
    let join = std::thread::spawn(move || {
        let first = match opener.open() {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        if let Ok(mut m) = shared_t.meter.lock() {
            m.device = first.device_name();
        }
        let _ = tx.send(Ok(()));
        device::run_capture_loop(first, &mut opener, &shared_t, &stop_t, &*clock, stall_ms);
    });
    match rx.recv() {
        Ok(Ok(())) => Ok(Capture { stop, shared, join }),
        Ok(Err(e)) => {
            let _ = join.join();
            Err(e)
        }
        Err(_) => Err(thread_init_err.into()),
    }
}

/// インターリーブ済み f32 をモノラル化し 16kHz へリサンプルする（純粋関数・テスト対象 S7.1）。
pub fn to_mono_16k(interleaved: &[f32], sample_rate: u32, channels: u16) -> Vec<f32> {
    let ch = channels.max(1) as usize;
    let mono: Vec<f32> = if ch <= 1 {
        interleaved.to_vec()
    } else {
        interleaved
            .chunks(ch)
            .map(|frame| frame.iter().copied().sum::<f32>() / ch as f32)
            .collect()
    };
    resample_linear(&mono, sample_rate, WHISPER_SR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_16k_passthrough_when_already_16k_mono() {
        let v = vec![0.1, 0.2, 0.3];
        assert_eq!(to_mono_16k(&v, WHISPER_SR, 1), v);
    }

    #[test]
    fn stereo_is_averaged_to_mono() {
        // L=0.0,R=1.0 が交互 → モノは 0.5 が並ぶ（16kならリサンプル無し）。
        let interleaved = vec![0.0, 1.0, 0.0, 1.0];
        let out = to_mono_16k(&interleaved, WHISPER_SR, 2);
        assert_eq!(out, vec![0.5, 0.5]);
    }

    #[test]
    fn downsample_halves_stereo_length() {
        // 32kHz ステレオ 100フレーム(200サンプル) → 16kモノは約50。
        let interleaved: Vec<f32> = (0..200).map(|i| i as f32).collect();
        let out = to_mono_16k(&interleaved, 32000, 2);
        assert!((out.len() as i32 - 50).abs() <= 1);
    }

    // 浮動小数点の近似一致を検証する（加算で末尾ビットがずれるため厳密等価は使わない）。
    fn assert_close(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len(), "長さ不一致");
        for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!((a - e).abs() < 1e-6, "index {i}: {a} != {e}");
        }
    }

    #[test]
    fn mix_sums_same_length_streams() {
        let a = vec![0.1, 0.2, -0.3];
        let b = vec![0.2, 0.2, 0.1];
        assert_close(&mix_16k(&[a, b]), &[0.3, 0.4, -0.2]);
    }

    #[test]
    fn mix_pads_shorter_stream_with_silence() {
        // 長さ違いは最長に合わせ、短い側は無音(0)として扱う（三角測量・R3）。
        let a = vec![0.5, 0.5, 0.5];
        let b = vec![0.1];
        assert_close(&mix_16k(&[a, b]), &[0.6, 0.5, 0.5]);
    }

    #[test]
    fn mix_clips_to_unit_range() {
        let a = vec![0.8, -0.8];
        let b = vec![0.5, -0.5];
        assert_close(&mix_16k(&[a, b]), &[1.0, -1.0]);
    }

    #[test]
    fn mix_single_stream_is_identity() {
        let a = vec![0.1, -0.2, 0.3];
        assert_close(&mix_16k(&[a.clone()]), &a);
    }

    #[test]
    fn finish_single_capture_keeps_raw_and_converts_mono16k() {
        // 32kHz ステレオの原音を保持しつつ、16k mono へ変換する（保存用と文字起こし用の分離）。
        let raw: Vec<f32> = (0..200).map(|i| (i % 7) as f32 / 10.0).collect();
        let rec = test_recording(vec![(raw.clone(), 32000, 2)]);
        let out = rec.finish(KeepRaw::Yes).unwrap();
        assert_eq!(out.raw.as_deref(), Some(&raw[..]), "原音は無変換で保持");
        assert_eq!(out.sample_rate, 32000);
        assert_eq!(out.channels, 2);
        assert!((out.mono16k.len() as i32 - 50).abs() <= 1, "16k mono へ変換");
    }

    #[test]
    fn finish_multi_capture_mixes_to_16k_mono() {
        // ミックス（マイク＋システム音）は各々16k monoへ変換後に加算合成し、保存用も合成音。
        let a = vec![0.25; 160]; // 16kHz mono
        let b = vec![0.25; 320]; // 32kHz mono → 16k で 160
        let rec = test_recording(vec![(a, WHISPER_SR, 1), (b, 32000, 1)]);
        let out = rec.finish(KeepRaw::Yes).unwrap();
        assert_eq!(out.sample_rate, WHISPER_SR);
        assert_eq!(out.channels, 1);
        assert_eq!(
            out.raw.as_deref(),
            Some(&out.mono16k[..]),
            "ミックス時は保存用も合成後16k mono"
        );
        assert!((out.mono16k.len() as i32 - 160).abs() <= 1);
        assert!((out.mono16k[10] - 0.5).abs() < 1e-3, "加算合成されている");
    }

    #[test]
    fn finish_single_capture_drops_raw_when_not_kept() {
        // 音声保存OFF（既定）では原音は誰も使わない。保持せず即座に解放する
        // （録音長に比例した無駄なRSSを避ける / #663）。文字起こし用は変わらず得られる。
        let raw: Vec<f32> = (0..200).map(|i| (i % 7) as f32 / 10.0).collect();
        let rec = test_recording(vec![(raw, 32000, 2)]);
        let out = rec.finish(KeepRaw::No).unwrap();
        assert!(out.raw.is_none(), "保存しないなら原音は保持しない");
        assert!(
            (out.mono16k.len() as i32 - 50).abs() <= 1,
            "文字起こし用は従来どおり得られる"
        );
        // 保存経路が使うメタは、保持有無に関わらず正しく返す（呼び出し側の分岐を単純に保つ）。
        assert_eq!(out.sample_rate, 32000);
        assert_eq!(out.channels, 2);
    }

    #[test]
    fn finish_multi_capture_drops_raw_when_not_kept() {
        // ミックス経路の保存用は合成後 16k mono の clone。保存しないなら clone 自体を行わない。
        let a = vec![0.25; 160];
        let b = vec![0.25; 320];
        let rec = test_recording(vec![(a, WHISPER_SR, 1), (b, 32000, 1)]);
        let out = rec.finish(KeepRaw::No).unwrap();
        assert!(out.raw.is_none(), "保存しないなら合成音のcloneも作らない");
        assert!((out.mono16k.len() as i32 - 160).abs() <= 1);
        assert!((out.mono16k[10] - 0.5).abs() < 1e-3, "合成結果は不変");
    }

    /// cpal(ALSA) はヘッドレスCIで segfault しうるため、実オーディオスタックを持つ
    /// Windows でのみ実行する（Linuxカバレッジからは除外）。
    #[cfg(windows)]
    #[test]
    fn list_audio_sources_does_not_panic() {
        // デバイス構成に依らず総当たりで列挙できる。
        let sources = list_audio_sources().unwrap();
        for s in &sources {
            assert!(!s.label.is_empty());
            assert!(s.kind == "input" || s.kind == "loopback");
        }
    }

    #[test]
    fn finish_dual_returns_two_aligned_tracks() {
        // 別トラック（ADR-0038 決定1）: 合成せず 2 本の 16k mono を同じ時間軸（録音開始=0）で返す。
        use crate::capture::timeline::Segment;
        let mic = vec![Segment { start_ms: 0.0, sample_rate: 32_000, channels: 2, samples: vec![0.25; 640] }];
        let sys = vec![Segment { start_ms: 500.0, sample_rate: WHISPER_SR, channels: 1, samples: vec![0.5; 160] }];
        let rec = test_recording_dual(mic, sys);
        let out = rec.finish(KeepRaw::Yes).unwrap();
        let d = out.dual.expect("dual");
        // 2 本は同じ長さ（短い方は末尾を無音で埋める）。
        assert_eq!(d.mic16k.len(), 8000 + 160);
        assert_eq!(d.system16k.len(), 8000 + 160, "システム側は 500ms 後ろに置かれる");
        assert_eq!(d.system16k[100], 0.0);
        assert_eq!(d.system16k[8050], 0.5);
        assert_eq!(d.mic16k[100], 0.25);
        assert_eq!(d.mic16k[8050], 0.0);
        // 保存用の原音も録音開始=0・同じ長さ（510ms）にそろえる（再文字起こしで重ねられるように）。
        let mic_raw = d.mic_raw.expect("保存用の原音（マイク）");
        assert_eq!((mic_raw.sample_rate, mic_raw.channels, mic_raw.samples.len()), (32_000, 2, 16_320 * 2));
        assert_eq!(mic_raw.samples[0], 0.25);
        let sys_raw = d.system_raw.expect("保存用の原音（システム）");
        assert_eq!((sys_raw.sample_rate, sys_raw.channels, sys_raw.samples.len()), (WHISPER_SR, 1, 8160));
        assert_eq!(sys_raw.samples[7999], 0.0, "先頭の 500ms は無音");
        assert_eq!(sys_raw.samples[8000], 0.5);
        assert!(out.mono16k.is_empty(), "dual は合成音を作らない（メモリ節約）");
    }

    #[test]
    fn finish_dual_fills_empty_track_with_silence() {
        // 何も再生されていないとループバックはパケットが来ず空になる → マイクと同じ長さの無音にし、
        // 原音は持たない（保存は 16k mono の無音 WAV にフォールバック＝空ファイルを作らない）。
        use crate::capture::timeline::Segment;
        let mic = vec![Segment { start_ms: 0.0, sample_rate: WHISPER_SR, channels: 1, samples: vec![0.1; 320] }];
        let d = test_recording_dual(mic, Vec::new()).finish(KeepRaw::Yes).unwrap().dual.unwrap();
        assert_eq!(d.system16k, vec![0.0; 320]);
        assert!(d.system_raw.is_none());
        assert_eq!(d.mic_raw.unwrap().samples.len(), 320);
    }

    #[test]
    fn finish_dual_drops_raw_when_not_kept() {
        use crate::capture::timeline::Segment;
        let seg = |v: f32| vec![Segment { start_ms: 0.0, sample_rate: WHISPER_SR, channels: 1, samples: vec![v; 160] }];
        let out = test_recording_dual(seg(0.1), seg(0.2)).finish(KeepRaw::No).unwrap();
        let d = out.dual.unwrap();
        assert!(d.mic_raw.is_none() && d.system_raw.is_none());
        assert_eq!(d.mic16k.len(), 160);
    }

    /// 実デバイスのスモークテスト（手動・Windows）: 既定マイク＋既定出力のループバックを数秒録り、
    /// ライブ監視が流れ、2 トラックが同じ時間軸で取れることを確かめる。
    /// 実行: `cargo test --lib -- --ignored real_device_smoke --nocapture`（録音中に音を再生すると良い）。
    #[cfg(windows)]
    #[test]
    #[ignore = "実デバイスが要る（手動）"]
    fn real_device_smoke_mix() {
        use crate::capture::monitor::MonitorSnapshot;
        let snaps: Arc<Mutex<Vec<MonitorSnapshot>>> = Arc::new(Mutex::new(Vec::new()));
        let s2 = snaps.clone();
        let sink: MonitorSink = Arc::new(move |snap| s2.lock().unwrap().push(snap));
        let secs = std::env::var("QS_SMOKE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(6u64);
        let rec = start(None, Some("mix".into()), Some(sink)).expect("start mix");
        std::thread::sleep(std::time::Duration::from_secs(secs));
        let out = rec.finish(KeepRaw::No).expect("finish");
        let snaps = snaps.lock().unwrap();
        for snap in snaps.iter().step_by(10) {
            let line: Vec<String> = snap
                .sources
                .iter()
                .map(|s| format!("{}={} [{}] peak {:.1} dBFS rms {:.1}", s.role, s.device, s.status, s.peak_db, s.rms_db))
                .collect();
            println!("{}", line.join(" | "));
        }
        let got = out.mono16k.len() as f64 / WHISPER_SR as f64;
        println!("snapshots={} mixed16k={:.2}s", snaps.len(), got);
        assert!(snaps.len() as u64 >= secs * 10 - 10, "約10Hzで監視が流れる");
        assert!(snaps.iter().all(|s| s.sources.len() == 2));
        assert!((got - secs as f64).abs() < 1.0, "録音長が壁時計に揃う: {got}");
    }

    /// 実デバイスのスモークテスト（手動・Windows）: 別トラック録音で 2 本が同じ時間軸・同じ長さで取れる。
    /// 実行: `cargo test --lib -- --ignored real_device_smoke_dual --nocapture`。
    #[cfg(windows)]
    #[test]
    #[ignore = "実デバイスが要る（手動）"]
    fn real_device_smoke_dual() {
        let secs = std::env::var("QS_SMOKE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(6u64);
        let rec = start(None, Some("dual".into()), None).expect("start dual");
        std::thread::sleep(std::time::Duration::from_secs(secs));
        let out = rec.finish(KeepRaw::Yes).expect("finish");
        let d = out.dual.expect("dual");
        let peak = |v: &[f32]| v.iter().fold(0f32, |m, s| m.max(s.abs()));
        let (ml, sl) = (d.mic16k.len() as f64 / 16000.0, d.system16k.len() as f64 / 16000.0);
        println!(
            "mic16k={ml:.2}s peak={:.3} raw={:?} | system16k={sl:.2}s peak={:.3} raw={:?}",
            peak(&d.mic16k),
            d.mic_raw.as_ref().map(|r| (r.sample_rate, r.channels)),
            peak(&d.system16k),
            d.system_raw.as_ref().map(|r| (r.sample_rate, r.channels)),
        );
        assert!((ml - secs as f64).abs() < 1.0, "マイクの長さが壁時計に揃う: {ml}");
        // システム音は末尾の無音でパケットが来ないと短くなりうる（末尾の無音は文字起こしに影響しない）。
        assert!(sl <= secs as f64 + 1.0);
    }

    #[cfg(not(windows))]
    #[test]
    fn loopback_and_mix_are_unsupported_off_windows() {
        assert_eq!(
            start(None, Some("loopback".into()), None).err().unwrap(),
            crate::errcode::E_LOOPBACK_UNSUPPORTED
        );
        assert_eq!(
            start(None, Some("mix".into()), None).err().unwrap(),
            crate::errcode::E_MIXED_UNSUPPORTED
        );
        assert_eq!(
            start(None, Some("dual".into()), None).err().unwrap(),
            crate::errcode::E_DUAL_UNSUPPORTED
        );
    }

    /// cpal(ALSA) はヘッドレスCIで segfault しうるため、Windows でのみ実行する。
    #[cfg(windows)]
    #[test]
    fn start_input_falls_back_or_fails_cleanly() {
        // 存在しないデバイス名は既定へフォールバック。デバイスが無い環境（CI）は
        // 安定コードのエラーになる。いずれもパニックせず、成功時は即停止できる。
        match start(Some("qs-no-such-device".into()), None, None) {
            Ok(rec) => {
                let _ = rec.finish(KeepRaw::No);
            }
            Err(e) => assert!(!e.is_empty(), "エラーは安定コードを持つ: {e}"),
        }
    }
}
