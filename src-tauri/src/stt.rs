// 文字起こし(TranscriptionEngine の実装: ローカル whisper.cpp / ADR-0002)。
// 任意の対応音声(mp3/wav/flac/aac/ogg-vorbis 等) → 16kHz mono f32 → テキスト。
// デコードは純Rustの symphonia（外部ffmpeg不要・配布が軽い / S1.6 圧縮音声対応）。
// ただし .opus(Ogg Opus)は symphonia 非対応のため、録音で使う opus+ogg クレートで自前デコードする
// （自分で保存した .opus 録音の再文字起こしを可能に。新規依存なし）。

use std::fs::File;
use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// whisper が要求するサンプルレート。
pub const WHISPER_SR: u32 = 16000;

/// 任意の対応音声ファイルを 16kHz mono f32 にデコードする。
pub fn decode_to_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    // .opus(Ogg Opus)は symphonia0.6 が非対応。録音(save_opus)で使う opus(libopus)+ogg クレートを
    // そのまま流用して自前デコードする（新規依存なし。自分で保存した .opus 録音の再文字起こしを可能に）。
    // 他形式(mp3/wav/flac/aac/ogg-vorbis 等)は従来どおり symphonia。
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("opus"))
    {
        return decode_opus_ogg_to_16k(path);
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    // symphonia0.6: get_probe().probe() は FormatReader を直接返す(fmt/meta opts は値渡し)。
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| crate::errcode::ec(crate::errcode::E_AUDIO_PROBE, e))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or(crate::errcode::E_NO_AUDIO_TRACK)?;
    let track_id = track.id;
    // symphonia0.6: codec_params は Option<CodecParameters> の enum。Audio を取り出す。
    let audio_params = match &track.codec_params {
        Some(CodecParameters::Audio(p)) => p,
        _ => return Err(crate::errcode::E_NO_CODEC_PARAMS.into()),
    };
    let src_rate = audio_params.sample_rate.unwrap_or(WHISPER_SR);
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|e| crate::errcode::ec(crate::errcode::E_DECODER_BUILD, e))?;

    let mut mono: Vec<f32> = Vec::new();
    let mut interleaved: Vec<f32> = Vec::new();

    // symphonia0.6: next_packet() は EOF で Ok(None) を返す。SampleBuffer は廃止され、
    // GenericAudioBufferRef::copy_to_vec_interleaved で f32 インターリーブを取得する。
    while let Some(packet) = format
        .next_packet()
        .map_err(|e| crate::errcode::ec(crate::errcode::E_PACKET_READ, e))?
    {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let channels = decoded.spec().channels().count().max(1);
                interleaved.clear();
                decoded.copy_to_vec_interleaved(&mut interleaved);
                for frame in interleaved.chunks(channels) {
                    let sum: f32 = frame.iter().copied().sum();
                    mono.push(sum / channels as f32);
                }
            }
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(crate::errcode::ec(crate::errcode::E_DECODE, e)),
        }
    }

    Ok(resample_linear(&mono, src_rate, WHISPER_SR))
}

/// 自前録音の Ogg Opus(.opus) を 16kHz mono f32 へデコードする。
/// symphonia は Opus 非対応だが、録音で使う opus(libopus vendored)+ogg クレートをそのまま使う。
/// save_opus と対称: 48kHz mono で復号し、先頭の識別/コメントヘッダ(OpusHead/OpusTags)は
/// 音声でないためスキップ。最後に 48kHz→16kHz へ線形リサンプルする。
fn decode_opus_ogg_to_16k(path: &Path) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut reader = ogg::reading::PacketReader::new(std::io::BufReader::new(file));
    let mut dec = opus::Decoder::new(48_000, opus::Channels::Mono)
        .map_err(|e| crate::errcode::ec(crate::errcode::E_DECODER_BUILD, e))?;
    let mut pcm: Vec<f32> = Vec::new();
    let mut buf = vec![0f32; 5760]; // 120ms @48kHz mono の上限フレーム。
    while let Some(packet) = reader
        .read_packet()
        .map_err(|e| crate::errcode::ec(crate::errcode::E_PACKET_READ, e))?
    {
        // 識別ヘッダ(OpusHead)/コメントヘッダ(OpusTags)は音声パケットではないのでスキップ。
        if packet.data.starts_with(b"OpusHead") || packet.data.starts_with(b"OpusTags") {
            continue;
        }
        match dec.decode_float(&packet.data, &mut buf, false) {
            Ok(n) => pcm.extend_from_slice(&buf[..n]),
            Err(_) => continue, // 壊れた/端数パケットは飛ばす。
        }
    }
    if pcm.is_empty() {
        return Err(crate::errcode::E_NO_CODEC_PARAMS.into());
    }
    Ok(resample_linear(&pcm, 48_000, WHISPER_SR))
}

/// 単純な線形補間リサンプラ（純粋関数・テスト対象 S7.1）。
pub fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = input.len() - 1;
    for i in 0..out_len {
        let src_pos = i as f64 / ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let a = input[idx.min(last)];
        let b = input[(idx + 1).min(last)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// whisperのセグメント時刻(センチ秒=1/100秒)を [HH:MM:SS] 文字列にする（純粋関数・テスト対象）。
pub fn format_timestamp(centiseconds: i64) -> String {
    let total_secs = (centiseconds.max(0) / 100) as u64;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// 長尺音声のチャンク分割パラメータ（#600 末尾欠落の根治）。
/// whisper の窓は30秒。それ未満のチャンクに切って個別デコードすることで、
/// whisper.cpp の sequential seek が長尺で末尾を落とす構造的問題を回避する。
/// overlap は境界で語が切れないための重なり。担当区間は overlap の中点で切って重複排除する。
pub const CHUNK_SECS: f64 = 24.0;
// overlap は境界の両側マージン。担当区間は overlap の中点で切るため、各チャンクは自分の音声末尾から
// overlap/2 だけ手前までしか担当しない＝末尾帯(whisper が単一窓でも稀に落としうる領域)を担当しない。
// 隣接チャンクは overlap/2 だけ内側から担当を始める＝コールドスタート直後の不安定セグメントも避ける。
// 4s(両側2sマージン)で末尾欠落の再発余地を潰す（独立レビュー指摘）。冗長デコードは約17%。
pub const OVERLAP_SECS: f64 = 4.0;

/// 1チャンクの分割仕様（純粋計算 / #600）。時刻はセンチ秒（1/100秒＝whisperのt0単位）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkSpec {
    /// サンプル開始インデックス（含む）。
    pub start: usize,
    /// サンプル終端インデックス（含まず）。
    pub end: usize,
    /// チャンク先頭の絶対時刻（センチ秒）。セグメント時刻のオフセットに使う。
    pub offset_cs: i64,
    /// このチャンクが出力を担当する絶対区間の開始（含む・センチ秒）。
    pub own_start_cs: i64,
    /// 担当区間の終端（含まず）。最終チャンクは i64::MAX。
    pub own_end_cs: i64,
}

/// 音声を `chunk_secs` 長・`overlap_secs` 以上の重なりで分割する計画を返す（純粋関数・テスト対象 / #600）。
/// 各チャンクを個別に whisper へ渡すことで長尺末尾の欠落を防ぐ。全チャンクを `chunk_secs` 長に揃えて
/// 等間隔に置く（短い最終チャンクでの幻覚を防ぐ / #799）。担当区間 `[own_start_cs, own_end_cs)`
/// は隣接チャンクの実際の重なりの中点で境界を引き、overlap 領域の重複出力を決定的に排除する。
/// `total` が `chunk_secs` 以下なら単一チャンク＝従来動作（短尺は無回帰）。
pub fn chunk_plan(total: usize, sr: u32, chunk_secs: f64, overlap_secs: f64) -> Vec<ChunkSpec> {
    if total == 0 {
        return Vec::new();
    }
    let sr_f = sr as f64;
    let chunk_n = ((chunk_secs * sr_f).round() as usize).max(1);
    // overlap は「チャンクの半分」を上限に制限する。stride>=chunk/2 を保証し、病的入力
    // (overlap>=chunk)での stride≒1サンプル→チャンク爆発を防ぐ（レビュー指摘）。overlap>50%は無意味。
    let overlap_n = ((overlap_secs.max(0.0) * sr_f).round() as usize).min(chunk_n / 2);
    let stride_n = (chunk_n - overlap_n).max(1);
    let to_cs = |sample: usize| ((sample as f64 / sr_f) * 100.0).round() as i64;

    if total <= chunk_n {
        return vec![ChunkSpec {
            start: 0,
            end: total,
            offset_cs: 0,
            own_start_cs: 0,
            own_end_cs: i64::MAX,
        }];
    }
    // 必要チャンク数は stride で敷き詰めた場合と同じ。開始位置は [0, total-chunk] に等間隔で配置し、
    // **全チャンクを chunk 長に揃える**（最終チャンクが数秒だけになると、ほぼ無音の短い入力で whisper が
    // 幻覚する / #799）。重なりは overlap 以上になる。
    let span = total - chunk_n;
    let n = span.div_ceil(stride_n) + 1;
    let mut specs: Vec<ChunkSpec> = (0..n)
        .map(|i| {
            let start = ((span as f64) * (i as f64) / ((n - 1) as f64)).round() as usize;
            ChunkSpec {
                start,
                end: start + chunk_n,
                offset_cs: to_cs(start),
                own_start_cs: 0,
                own_end_cs: 0,
            }
        })
        .collect();

    // 担当区間: 隣接チャンクの実際の重なり [次の先頭, 前の末尾] の中点で切る。先頭は0から、最終は無限大まで。
    for i in 0..n {
        specs[i].own_start_cs = if i == 0 {
            0
        } else {
            (specs[i].offset_cs + to_cs(specs[i - 1].end)) / 2
        };
        specs[i].own_end_cs = if i + 1 < n {
            (specs[i + 1].offset_cs + to_cs(specs[i].end)) / 2
        } else {
            i64::MAX
        };
    }
    specs
}

/// セグメントをこのチャンクが出力するか（純粋関数・テスト対象 / #799）。
/// 判定はセグメントの**中点**の絶対時刻が担当区間 `[own_start, own_end)` に入るかで行う。
/// whisper はチャンク先頭セグメントの t0 をチャンク先頭(=overlap 内)で返し、それが十数秒続くことがある。
/// t0 で判定すると overlap 中点より前として捨てられ、前チャンクはその先の音声を持たないため
/// 「誰も出力しない区間」が毎チャンク生じていた（自発発話で本文約3割の欠落）。中点判定でも担当区間は
/// 隣接チャンク間で排他なので二重担当はしない。境界の重なり語は `trim_chunk_overlap` で除く。
pub fn segment_owned(spec: &ChunkSpec, t0_local: i64, t1_local: i64) -> bool {
    let t1_local = t1_local.max(t0_local);
    let mid = spec.offset_cs + t0_local + (t1_local - t0_local) / 2;
    mid >= spec.own_start_cs && mid < spec.own_end_cs
}

/// 前チャンクの出力末尾と、次チャンク最初の採用セグメントの先頭が同じ音声（overlap）を書き起こして
/// いる場合、その重複を次セグメントから除く（純粋関数・テスト対象 / #799）。
/// 前テキスト末尾 `TAIL` 文字と次セグメント先頭 `HEAD` 文字の最長共通部分文字列を取り、
/// 長さが `MIN_MATCH` 以上かつ前テキスト末尾の近く（`SLACK` 文字以内）で終わるときだけ、
/// 次セグメントのその一致の終わりまでを捨てる。認識揺れ（句読点・活用の差）があっても切れる。
pub fn trim_chunk_overlap<'a>(prev: &str, seg: &'a str) -> &'a str {
    const TAIL: usize = 60;
    const HEAD: usize = 60;
    const MIN_MATCH: usize = 4;
    const SLACK: usize = 8;
    // 比較は空白を除き ASCII 小文字化して行う（隣接チャンクで「生成AIは」/「生成 ai は」の揺れがある）。
    let norm = |c: char| c.to_ascii_lowercase();
    let p: Vec<char> = prev.chars().filter(|c| !c.is_whitespace()).map(norm).collect();
    let p = &p[p.len().saturating_sub(TAIL)..];
    // seg 側は元の byte 位置を保持して、切る位置を原文に戻せるようにする。
    let s: Vec<(usize, char)> = seg
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(i, c)| (i + c.len_utf8(), norm(c)))
        .take(HEAD)
        .collect();
    if p.is_empty() || s.is_empty() {
        return seg;
    }
    // 共通部分文字列の DP。採用するのは「前テキスト末尾から SLACK 文字以内で終わる」一致のうち最長のもの
    // （全体の最長一致が末尾から遠い場合でも、末尾近くの重なりを取り逃がさない）。
    let (n, m) = (p.len(), s.len());
    let mut dp = vec![0usize; (n + 1) * (m + 1)];
    let (mut best, mut best_sj) = (0usize, 0usize);
    for i in 1..=n {
        for j in 1..=m {
            if p[i - 1] == s[j - 1].1 {
                let v = dp[(i - 1) * (m + 1) + (j - 1)] + 1;
                dp[i * (m + 1) + j] = v;
                if i + SLACK >= n && v > best {
                    best = v;
                    best_sj = j;
                }
            }
        }
    }
    if best >= MIN_MATCH {
        // 一致の最後の文字の直後（原文の byte 位置）から後ろを残す。
        return &seg[s[best_sj - 1].0..];
    }
    seg
}

/// whisper.cpp モデルで文字起こしする（進捗0-100%と確定セグメントを逐次通知）。
/// 進捗UX(プログレス/逐次表示)を可能にしつつ、全CPUコアで高速化する。
/// `timestamps` が true のとき、各セグメント行頭に [HH:MM:SS] を付与する
/// （整形AIが発話の時間関係を解釈できるようにする / whisper-metadata 調査）。
// 話者区間(S2.5)を含め引数が8個になるが、whisper呼び出しの完全な文脈（モデル/音声/言語/
// タイムスタンプ/GPU/話者/2コールバック）で意味的にまとまっており、構造体化は可読性を下げる。
#[allow(clippy::too_many_arguments)]
pub fn transcribe_with<P, S>(
    model_path: &Path,
    audio: &[f32],
    lang: Option<&str>,
    timestamps: bool,
    use_gpu: bool,
    speaker_turns: &[crate::diarize::SpeakerSegment],
    on_progress: P,
    on_segment: S,
) -> Result<String, String>
where
    P: FnMut(i32) + Send + 'static,
    S: FnMut(String) + Send + 'static,
{
    let model = model_path.to_str().ok_or(crate::errcode::E_STT_MODEL_PATH)?;
    // #600 根治: 長尺を chunk_secs 未満に分割し個別デコードする。whisper.cpp の sequential seek が
    // 長尺で末尾を落とす構造的問題を回避する（短尺は単一チャンク＝従来動作で無回帰）。
    let chunks = chunk_plan(audio.len(), WHISPER_SR, CHUNK_SECS, OVERLAP_SECS);
    if chunks.is_empty() {
        return Ok(String::new());
    }
    let n_chunks = chunks.len();
    let threads = num_cpus::get_physical().max(1) as i32;
    // 進捗はチャンクをまたいで 0-100 に正規化して通知する（複数の full() 呼び出しを1本の進捗に集約）。
    let progress = std::sync::Arc::new(std::sync::Mutex::new(on_progress));
    let mut on_seg = on_segment;

    // GPU(Vulkan変種)は設定・実行環境判定に従う(ADR-0028)。GPUの失敗は「ctx初期化」だけでなく
    // 「チャンク実行時(create_state/full)のVRAM不足等」が現実的な失敗面（レビュー指摘）のため、
    // どちらでも CPU で全体を再試行し「速度は落ちても文字起こしは必ず完了する」を保証する。
    // 注: GPU試行で一部チャンクが成功していた場合、プレビューsegmentは再試行で重複しうるが、
    // 最終テキスト(戻り値)は再試行分のみ＝正しい（取りこぼさない方を優先）。
    let gpu_attempts: &[bool] = if use_gpu { &[true, false] } else { &[false] };
    let n_attempts = gpu_attempts.len();
    for (attempt, &gpu) in gpu_attempts.iter().enumerate() {
        let has_fallback = attempt + 1 < n_attempts;
        crate::diag_log::log(
            "stt",
            &format!(
                "loading whisper model: {} (gpu={gpu}, attempt={attempt})",
                model
            ),
        );
        // モデル(ctx)は試行ごとに1回ロードし、各チャンクは state を都度作って回す（再ロード回避）。
        let mut ctx_params = WhisperContextParameters::default();
        ctx_params.use_gpu(gpu);
        let ctx = match WhisperContext::new_with_params(model, ctx_params) {
            Ok(c) => {
                crate::diag_log::log("stt", "whisper model loaded successfully");
                c
            }
            Err(e) if has_fallback => {
                crate::diag_log::log(
                    "stt",
                    &format!("GPU init failed, falling back to CPU: {e}"),
                );
                eprintln!("[stt] GPU init failed, falling back to CPU: {e}");
                continue;
            }
            Err(e) => {
                crate::diag_log::log("stt", &format!("whisper model load failed: {e}"));
                return Err(crate::errcode::ec(crate::errcode::E_STT_MODEL_LOAD, e));
            }
        };
        let mut text = String::new();
        // 採用済みセグメント本文の連結（タイムスタンプ/話者ラベルを含まない）。チャンク境界の重複除去用。
        let mut plain = String::new();
        // 1チャンクのデコード失敗で全体(=他チャンクの成功分)を捨てないための直近エラー保持。
        // 全チャンク失敗で結果が空のときだけ最終的に Err を返す（Ok("")で握り潰さない）。
        let mut last_err: Option<String> = None;

        for (idx, spec) in chunks.iter().enumerate() {
            let mut state = match ctx.create_state() {
                Ok(s) => s,
                Err(e) => {
                    last_err = Some(e.to_string());
                    continue;
                }
            };
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            if let Some(l) = lang {
                params.set_language(Some(l));
            }
            // 物理コア数でスレッド設定（論理コア全指定はメモリ帯域律速で逆効果になりうる）。
            params.set_n_threads(threads);
            params.set_print_progress(false);
            params.set_print_special(false);
            params.set_print_realtime(false);
            // ハルシネーション/反復ループ抑制(#600)。前文脈を使うと末尾無音等での反復ループが固定され
            // 末尾が失われるため、前文脈を使わない。チャンク化と併せ末尾欠落を根治する。温度フォールバック・
            // entropy/logprob 閾値は whisper.cpp 既定のループ回復が有効。効果は日本語CERベンチ(ADR-0024)で監視。
            params.set_no_context(true);

            // チャンク内進捗(0-100)を全体の [idx/n, (idx+1)/n] 区間へ写像して通知する。
            let pshare = progress.clone();
            let base = idx as f32 / n_chunks as f32;
            let span = 1.0 / n_chunks as f32;
            params.set_progress_callback_safe(move |p: i32| {
                let global = (((base + span * (p.clamp(0, 100) as f32 / 100.0)) * 100.0) as i32).clamp(0, 100);
                if let Ok(mut f) = pshare.lock() {
                    f(global);
                }
            });

            let chunk = &audio[spec.start..spec.end];
            // チャンク単位で失敗を隔離: このチャンクだけ飛ばし、成功した他チャンクの文字起こしは残す。
            // 隣接チャンクの overlap が失われた区間の一部を補う。長尺で1チャンクの一過性失敗が全体を潰さない。
            if let Err(e) = state.full(params, chunk) {
                eprintln!("[stt] chunk {idx} full() failed, skipped: {e}");
                last_err = Some(e.to_string());
                continue;
            }

            // セグメントを絶対時刻へオフセットし、担当区間 [own_start, own_end) の分だけ採用（重複排除）。
            let n_seg = match state.full_n_segments() {
                Ok(n) => n,
                Err(e) => {
                    last_err = Some(e.to_string());
                    continue;
                }
            };
            // このチャンクで最初に採用するセグメントだけ、前チャンク末尾との重複を除く(#799)。
            let mut first_kept = true;
            for i in 0..n_seg {
                // 稀にチャンク境界の途切れトークンで UTF-8 が壊れ Err になることがある。
                // その1セグメントだけスキップし、全体の文字起こしは捨てない（堅牢性 / #600）。
                // 静かなデータ欠落を残さないよう stderr に痕跡を残す（レビュー指摘: 可視性）。
                let seg = match state.full_get_segment_text(i) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("[stt] chunk {idx} segment {i} text decode failed, skipped: {e}");
                        continue;
                    }
                };
                let seg = seg.trim();
                if seg.is_empty() {
                    continue;
                }
                let t0_local = state.full_get_segment_t0(i).unwrap_or(0);
                let t1_local = state.full_get_segment_t1(i).unwrap_or(t0_local);
                let abs_t0 = spec.offset_cs + t0_local;
                // 担当区間外（中点で判定 / #799）のセグメントは隣接チャンクが出すのでスキップ。
                if !segment_owned(spec, t0_local, t1_local) {
                    continue;
                }
                let seg = if first_kept && idx > 0 {
                    trim_chunk_overlap(&plain, seg).trim()
                } else {
                    seg
                };
                first_kept = false;
                if seg.is_empty() {
                    continue;
                }
                plain.push_str(seg);
                // 話者ラベル（diarization 有効時のみ / S2.5）。turns 空＝OFF は完全に従来動作（無回帰）。
                let label = if speaker_turns.is_empty() {
                    String::new()
                } else {
                    let abs_t1 = spec.offset_cs + t1_local;
                    crate::diarize::assign_speaker(abs_t0, abs_t1, speaker_turns)
                        .map(crate::diarize::speaker_label)
                        .unwrap_or_default()
                };
                // 確定セグメントの逐次通知（プレビュー用）。担当分のみ＝重複プレビューを出さない。
                on_seg(if label.is_empty() {
                    seg.to_string()
                } else {
                    format!("{label} {seg}")
                });
                match (timestamps, label.is_empty()) {
                    // 絶対時刻を行頭に付与。AI整形が時間関係を解釈できる。
                    (true, true) => text.push_str(&format!("[{}] {}\n", format_timestamp(abs_t0), seg)),
                    (true, false) => {
                        text.push_str(&format!("[{}]{} {}\n", format_timestamp(abs_t0), label, seg))
                    }
                    (false, true) => text.push_str(seg),
                    (false, false) => text.push_str(&format!("{label} {seg}\n")),
                }
            }
        }

        // GPU試行で失敗チャンクがあれば、CPUで全体を再試行する（部分欠落を黙って返さない）。
        if last_err.is_some() && has_fallback {
            eprintln!("[stt] chunk failure(s) on GPU attempt, retrying whole transcription on CPU");
            continue;
        }
        if let Ok(mut f) = progress.lock() {
            f(100);
        }
        let out = text.trim().to_string();
        // 結果が空でどこかのチャンクが失敗していたら、その失敗を返す。発話が無く自然に空なら Ok("")。
        if out.is_empty() {
            if let Some(e) = last_err {
                return Err(e);
            }
        }
        return Ok(out);
    }
    unreachable!("gpu_attempts は常に1要素以上")
}

/// コールバックなしの簡易版（統合テスト等で使用）。話者特定なし（turns 空）。
pub fn transcribe(model_path: &Path, audio: &[f32], lang: Option<&str>) -> Result<String, String> {
    transcribe_with(model_path, audio, lang, false, true, &[], |_| {}, |_| {})
}

/// 文字起こしエンジンの抽象（S2.3 / Strategy・DIP 境界）。
/// ローカル whisper.cpp とクラウドSTT(S2.4)を同一インターフェイスで差し替え可能にする。
/// 進捗(0-100)と確定セグメントは所有クロージャ(whisperのコールバック制約=Send+'static)で受ける。
pub trait TranscriptionEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        lang: Option<&str>,
        timestamps: bool,
        on_progress: Box<dyn FnMut(i32) + Send>,
        on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String>;
}

/// 16kHz mono f32 を WAV(PCM16) バイト列へエンコードする（クラウドSTT送信用 / S2.4）。
/// 全クラウドプロバイダが受け付ける最小形式。16k mono16bit ≈ 1.9MB/分。
pub fn encode_wav_16k_mono(samples: &[f32]) -> Result<Vec<u8>, String> {
    use std::io::Cursor;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: WHISPER_SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::<u8>::new());
    {
        let mut writer =
            hound::WavWriter::new(&mut cursor, spec).map_err(|e| crate::errcode::ec(crate::errcode::E_WAV_BUILD, e))?;
        for &s in samples {
            let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            writer
                .write_sample(v)
                .map_err(|e| crate::errcode::ec(crate::errcode::E_WAV_WRITE, e))?;
        }
        writer.finalize().map_err(|e| crate::errcode::ec(crate::errcode::E_WAV_FINALIZE, e))?;
    }
    Ok(cursor.into_inner())
}

/// multipart/form-data 本文を組み立てる（ureqに組込multipartが無いため最小実装 / S2.4）。
/// fields=テキスト項目、末尾にファイル項目を1つ付す。戻り値=(Content-Type, body)。
fn build_multipart(
    fields: &[(&str, &str)],
    file_field: &str,
    filename: &str,
    file_ct: &str,
    file_bytes: &[u8],
) -> (String, Vec<u8>) {
    let boundary = "----QuickScribeFormBoundary8x2Lq9Zk1Wp0Vn";
    let mut body = Vec::new();
    for (k, v) in fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{file_field}\"; filename=\"{filename}\"\r\nContent-Type: {file_ct}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// OpenAI互換の文字起こしAPI（Groq / OpenAI / ADR-0016 Phase A）。
/// `POST {base_url}/audio/transcriptions`・Bearer認証・multipart(file+model)・本文は `.text`。
/// クラウドは逐次セグメント通知を持たないため進捗は段階的、本文は一括（timestamps は未対応）。
pub struct OpenAiCompatibleSttEngine {
    /// 例: https://api.groq.com/openai/v1 / https://api.openai.com/v1
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

impl TranscriptionEngine for OpenAiCompatibleSttEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        lang: Option<&str>,
        _timestamps: bool,
        mut on_progress: Box<dyn FnMut(i32) + Send>,
        mut on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String> {
        if self.api_key.trim().is_empty() {
            return Err(crate::errcode::E_CLOUD_STT_NO_KEY.into());
        }
        on_progress(5);
        let wav = encode_wav_16k_mono(audio)?;
        let url = format!("{}/audio/transcriptions", self.base_url.trim_end_matches('/'));
        let mut fields: Vec<(&str, &str)> = vec![("model", self.model.as_str())];
        if let Some(l) = lang {
            fields.push(("language", l));
        }
        fields.push(("response_format", "json"));
        let (content_type, body) = build_multipart(&fields, "file", "audio.wav", "audio/wav", &wav);
        on_progress(30);
        let agent = crate::proxy::build_agent_for_url(&url);
        let json = read_json_response(
            agent
                .post(&url)
                .config()
                .http_status_as_error(false)
                .build()
                .header("Authorization", &format!("Bearer {}", self.api_key))
                .header("Content-Type", &content_type)
                .send(&body[..]),
        )?;
        let text = json
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        on_progress(100);
        if !text.is_empty() {
            on_segment(text.clone());
        }
        Ok(text)
    }
}

/// ureq3のPOST応答をJSONにし、非2xxは状態と短い詳細でErrにする共通処理。
/// ureq3 は既定で非2xxを Err(StatusCode) にして本文を捨てるため、呼び出し側は
/// `.config().http_status_as_error(false).build()` で 4xx/5xx も Ok として渡すこと。
fn read_json_response(
    result: Result<http::Response<ureq::Body>, ureq::Error>,
) -> Result<serde_json::Value, String> {
    let mut r = result.map_err(|e| crate::errcode::ec(crate::errcode::E_CLOUD_STT_HTTP, e))?;
    let code = r.status().as_u16();
    if !(200..300).contains(&code) {
        let detail: String = r
            .body_mut()
            .read_to_string()
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect();
        return Err(crate::errcode::ec(crate::errcode::E_CLOUD_STT_STATUS, format!("{code}: {detail}")));
    }
    r.body_mut()
        .read_json()
        .map_err(|e| crate::errcode::ec(crate::errcode::E_CLOUD_STT_PARSE, e))
}

/// Deepgram 文字起こし（pre-recorded / ADR-0016 Phase B）。
/// `POST api.deepgram.com/v1/listen?model=..&language=ja`・`Token`認証・生WAV本文。
/// 既定でモデル学習に使われないが、防御的に `mip_opt_out=true` を付す。
/// 本文は `results.channels[0].alternatives[0].transcript`。
pub struct DeepgramSttEngine {
    pub model: String,
    pub api_key: String,
}

impl TranscriptionEngine for DeepgramSttEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        lang: Option<&str>,
        _timestamps: bool,
        mut on_progress: Box<dyn FnMut(i32) + Send>,
        mut on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String> {
        if self.api_key.trim().is_empty() {
            return Err(crate::errcode::E_CLOUD_STT_NO_KEY.into());
        }
        on_progress(5);
        let wav = encode_wav_16k_mono(audio)?;
        let lang = lang.unwrap_or("ja");
        let url = format!(
            "{}/v1/listen?model={}&language={}&smart_format=true&mip_opt_out=true",
            crate::api_base("https://api.deepgram.com", "QS_TEST_DEEPGRAM_BASE"),
            self.model,
            lang
        );
        on_progress(30);
        let agent = crate::proxy::build_agent_for_url(&url);
        let json = read_json_response(
            agent
                .post(&url)
                .config()
                .http_status_as_error(false)
                .build()
                .header("Authorization", &format!("Token {}", self.api_key))
                .header("Content-Type", "audio/wav")
                .send(&wav[..]),
        )?;
        let text = json
            .pointer("/results/channels/0/alternatives/0/transcript")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        on_progress(100);
        if !text.is_empty() {
            on_segment(text.clone());
        }
        Ok(text)
    }
}

/// Azure AI Speech Fast Transcription（同期 / ADR-0016 Phase B）。
/// `POST {resource}.cognitiveservices.azure.com/speechtotext/transcriptions:transcribe`・
/// `Ocp-Apim-Subscription-Key`認証・multipart(audio＋definition JSON)。本文は `combinedPhrases[0].text`。
pub struct AzureSttEngine {
    /// リソース名（例: myres → host myres.cognitiveservices.azure.com）。
    pub resource: String,
    pub api_key: String,
    /// BCP-47 ロケール（例: ja-JP）。
    pub locale: String,
}

impl TranscriptionEngine for AzureSttEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        _lang: Option<&str>,
        _timestamps: bool,
        mut on_progress: Box<dyn FnMut(i32) + Send>,
        mut on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String> {
        if self.api_key.trim().is_empty() {
            return Err(crate::errcode::E_CLOUD_STT_NO_KEY.into());
        }
        if self.resource.trim().is_empty() {
            return Err(crate::errcode::E_AZURE_NO_RESOURCE.into());
        }
        on_progress(5);
        let wav = encode_wav_16k_mono(audio)?;
        let url = format!(
            "{}/speechtotext/transcriptions:transcribe?api-version=2025-10-15",
            crate::api_base(
                &format!("https://{}.cognitiveservices.azure.com", self.resource.trim()),
                "QS_TEST_AZURE_BASE"
            )
        );
        let definition = format!("{{\"locales\":[\"{}\"]}}", self.locale);
        let (content_type, body) =
            build_multipart(&[("definition", &definition)], "audio", "audio.wav", "audio/wav", &wav);
        on_progress(30);
        let agent = crate::proxy::build_agent_for_url(&url);
        let json = read_json_response(
            agent
                .post(&url)
                .config()
                .http_status_as_error(false)
                .build()
                .header("Ocp-Apim-Subscription-Key", self.api_key.trim())
                .header("Content-Type", &content_type)
                .send(&body[..]),
        )?;
        let text = json
            .pointer("/combinedPhrases/0/text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        on_progress(100);
        if !text.is_empty() {
            on_segment(text.clone());
        }
        Ok(text)
    }
}

/// Gemini Transcribe（`gemini-transcribe-1` / ADR-0036 = ADR-0016 Phase C）。
/// `POST generativelanguage.googleapis.com/v1beta/models/{model}:generateContent`・`x-goog-api-key`認証。
/// 音声は Ogg Opus(24kbps) を inlineData で同梱（WAV比 ~1/10。inline 上限 100MB で約 6 時間まで一括）。
/// `mode=VERBATIM` 固定: フィラー・言い淀みを残す（コア価値＝ニュアンス保持 / SMART は削除するため使わない）。
/// 本文は `candidates[0].content.parts[].audioTranscription.text`（parts は区切り無しで並ぶため改行で連結）。
pub struct GeminiSttEngine {
    pub model: String,
    pub api_key: String,
}

/// inlineData のリクエスト上限（公式: 100MB/リクエスト）。base64 後の本文がこれを超えるなら送らない。
const GEMINI_INLINE_LIMIT: usize = 100 * 1024 * 1024;

/// 標準 base64（RFC 4648・パディングあり）。依存追加を避けるための最小実装。
pub(crate) fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// アプリの言語コードを BCP-47 に寄せる。ja は公式設定例どおり ja-JP、他は素通し（素の言語タグも有効）。
pub(crate) fn gemini_language_code(lang: &str) -> String {
    match lang.trim().to_ascii_lowercase().as_str() {
        "ja" => "ja-JP".into(),
        _ => lang.trim().to_string(),
    }
}

/// generateContent のリクエスト本文（音声は base64 済みで受け取る）。
pub(crate) fn gemini_request_body(audio_b64: &str, mime: &str, lang: Option<&str>, timestamps: bool) -> serde_json::Value {
    let mut cfg = serde_json::json!({ "mode": "VERBATIM" });
    if let Some(l) = lang.filter(|l| !l.trim().is_empty()) {
        cfg["languageCodes"] = serde_json::json!([gemini_language_code(l)]);
    }
    if timestamps {
        cfg["wordTimestamp"] = serde_json::json!(true);
    }
    serde_json::json!({
        "contents": [{ "role": "user", "parts": [{ "inlineData": { "mimeType": mime, "data": audio_b64 } }] }],
        "generationConfig": { "audioTranscriptionConfig": cfg },
    })
}

/// "12.340s" 形式のオフセットを秒へ。
fn parse_offset_secs(s: &str) -> Option<f64> {
    s.trim().trim_end_matches('s').parse::<f64>().ok()
}

fn hms(secs: f64) -> String {
    let t = secs.max(0.0) as u64;
    format!("[{:02}:{:02}:{:02}]", t / 3600, (t / 60) % 60, t % 60)
}

/// 応答から本文を組み立てる。timestamps=false: part の text を改行連結。
/// timestamps=true: 単語タイムスタンプから文末（。？！?!）単位で行を切り、行頭に [HH:MM:SS] を付す
/// （ローカル whisper の `-t` 出力と同じ体裁）。単語が無い part は text をそのまま 1 行にする。
pub(crate) fn gemini_response_text(v: &serde_json::Value, timestamps: bool) -> String {
    let parts = v
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    for part in &parts {
        let at = part.get("audioTranscription");
        let text = at
            .and_then(|a| a.get("text"))
            .or_else(|| part.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let words = at.and_then(|a| a.get("words")).and_then(|w| w.as_array());
        match (timestamps, words) {
            (true, Some(ws)) if !ws.is_empty() => {
                let mut cur = String::new();
                let mut start: Option<f64> = None;
                for w in ws {
                    let word = w.get("word").and_then(|x| x.as_str()).unwrap_or("");
                    if word.is_empty() {
                        continue;
                    }
                    if start.is_none() {
                        start = w.get("startOffset").and_then(|x| x.as_str()).and_then(parse_offset_secs);
                    }
                    // 英数字どうしの境界だけ空白を入れる（日本語は詰める）。
                    if cur.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
                        && word.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                    {
                        cur.push(' ');
                    }
                    cur.push_str(word);
                    if word.ends_with(['。', '？', '！', '?', '!']) {
                        lines.push(format!("{} {}", hms(start.unwrap_or(0.0)), cur.trim()));
                        cur.clear();
                        start = None;
                    }
                }
                if !cur.trim().is_empty() {
                    lines.push(format!("{} {}", hms(start.unwrap_or(0.0)), cur.trim()));
                }
            }
            _ => {
                if !text.is_empty() {
                    lines.push(text);
                }
            }
        }
    }
    lines.join("\n")
}

impl TranscriptionEngine for GeminiSttEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        lang: Option<&str>,
        timestamps: bool,
        mut on_progress: Box<dyn FnMut(i32) + Send>,
        mut on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String> {
        if self.api_key.trim().is_empty() {
            return Err(crate::errcode::E_CLOUD_STT_NO_KEY.into());
        }
        on_progress(5);
        let opus = crate::audio_save::encode_opus_bytes(audio, 16_000, 1)?;
        let b64 = base64_encode(&opus);
        if b64.len() > GEMINI_INLINE_LIMIT {
            return Err(crate::errcode::ec(
                crate::errcode::E_CLOUD_STT_TOO_LARGE,
                format!("{} MB > 100 MB", b64.len() / (1024 * 1024)),
            ));
        }
        let body = gemini_request_body(&b64, "audio/ogg", lang, timestamps);
        drop(b64);
        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            crate::api_base("https://generativelanguage.googleapis.com", "QS_TEST_GEMINI_STT_BASE"),
            self.model.trim()
        );
        on_progress(30);
        let payload = serde_json::to_vec(&body).map_err(|e| crate::errcode::ec(crate::errcode::E_CLOUD_STT_PARSE, e))?;
        let agent = crate::proxy::build_agent_for_url(&url);
        let json = read_json_response(
            agent
                .post(&url)
                .config()
                .http_status_as_error(false)
                .build()
                .header("x-goog-api-key", self.api_key.trim())
                .header("Content-Type", "application/json")
                .send(&payload[..]),
        )?;
        let text = gemini_response_text(&json, timestamps);
        on_progress(100);
        if !text.is_empty() {
            on_segment(text.clone());
        }
        Ok(text)
    }
}

/// ローカル whisper.cpp 実装（既定エンジン / ADR-0002）。
pub struct LocalWhisperEngine {
    pub model_path: std::path::PathBuf,
    /// GPUで実行するか（Vulkan変種のみ実効。CPUビルドでは無視される / ADR-0028）。
    pub use_gpu: bool,
    /// 話者区間（S2.5）。空＝話者特定OFF＝従来動作（無回帰）。事前に diarizer で解決して渡す。
    pub speaker_turns: Vec<crate::diarize::SpeakerSegment>,
}

impl TranscriptionEngine for LocalWhisperEngine {
    fn transcribe(
        &self,
        audio: &[f32],
        lang: Option<&str>,
        timestamps: bool,
        on_progress: Box<dyn FnMut(i32) + Send>,
        on_segment: Box<dyn FnMut(String) + Send>,
    ) -> Result<String, String> {
        transcribe_with(
            &self.model_path,
            audio,
            lang,
            timestamps,
            self.use_gpu,
            &self.speaker_turns,
            on_progress,
            on_segment,
        )
    }
}

/// STT解決の設定（S2.3/S2.4）。provider と鍵/モデル、ローカル用モデルパスを束ねる。
pub struct SttConfig {
    /// "local"(既定) / "groq" / "openai" / "deepgram" / "azure" / "gemini"。
    pub provider: String,
    /// クラウドのモデルID（空ならプロバイダ既定）。
    pub model: String,
    /// クラウドのAPIキー（ローカルでは未使用）。
    pub api_key: String,
    /// Azure のリソース名（azure のときのみ使用）。
    pub azure_resource: String,
    /// ローカル whisper のモデルファイルパス。
    pub model_path: std::path::PathBuf,
    /// ローカル whisper をGPUで実行するか（ADR-0027。クラウド/CPUビルドでは未使用）。
    pub use_gpu: bool,
    /// 話者区間（S2.5）。空＝話者特定OFF。ローカル whisper のみ使用（クラウドは無視）。
    pub speaker_turns: Vec<crate::diarize::SpeakerSegment>,
}

/// 文字起こしプロバイダ（S2.3/S2.4）。別名解釈・クラウド判定・既定モデル・エンジン生成を
/// 単一ソースに集約する（refine.rs の `RefineProvider` と対称 / #392 の横展開 = #581）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttProvider {
    /// ローカル whisper（既定・フォールバック先）。
    Local,
    Groq,
    OpenAi,
    Deepgram,
    Azure,
    /// Gemini Transcribe（ADR-0036）。
    Gemini,
}

impl SttProvider {
    /// フロントから渡る文字列を解釈する。空/未知/"local"/"whisper" は Local（プライバシー既定）。
    pub fn parse(provider: &str) -> Self {
        match provider.trim().to_ascii_lowercase().as_str() {
            "groq" => Self::Groq,
            "openai" => Self::OpenAi,
            "deepgram" => Self::Deepgram,
            "azure" => Self::Azure,
            "gemini" => Self::Gemini,
            _ => Self::Local,
        }
    }

    /// クラウド（端末外送信）か。Local だけが false。
    pub fn is_cloud(self) -> bool {
        !matches!(self, Self::Local)
    }

    /// クラウドの既定モデルID（未指定時のフォールバック）。Azure はロケール指定・Local はローカル
    /// モデルパスを使い、いずれもモデルIDを使わないため空。
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Groq => "whisper-large-v3-turbo",
            Self::OpenAi => "gpt-4o-transcribe",
            Self::Deepgram => "nova-3",
            Self::Gemini => "gemini-transcribe-1",
            Self::Azure | Self::Local => "",
        }
    }

    /// 設定から対応する文字起こしエンジンを生成する（Strategy の差し替え = DIP 境界）。
    pub fn make_engine(self, cfg: SttConfig) -> Box<dyn TranscriptionEngine> {
        // クラウドのモデルは未指定なら既定へフォールバックする。
        let model = |default: &str| {
            if cfg.model.trim().is_empty() {
                default.to_string()
            } else {
                cfg.model.clone()
            }
        };
        match self {
            Self::Groq => Box::new(OpenAiCompatibleSttEngine {
                base_url: "https://api.groq.com/openai/v1".into(),
                model: model(self.default_model()),
                api_key: cfg.api_key,
            }),
            Self::OpenAi => Box::new(OpenAiCompatibleSttEngine {
                base_url: "https://api.openai.com/v1".into(),
                model: model(self.default_model()),
                api_key: cfg.api_key,
            }),
            Self::Deepgram => Box::new(DeepgramSttEngine {
                model: model(self.default_model()),
                api_key: cfg.api_key,
            }),
            Self::Gemini => Box::new(GeminiSttEngine {
                model: model(self.default_model()),
                api_key: cfg.api_key,
            }),
            Self::Azure => Box::new(AzureSttEngine {
                resource: cfg.azure_resource,
                api_key: cfg.api_key,
                locale: "ja-JP".into(),
            }),
            Self::Local => Box::new(LocalWhisperEngine {
                model_path: cfg.model_path,
                use_gpu: cfg.use_gpu,
                speaker_turns: cfg.speaker_turns,
            }),
        }
    }
}

/// STT設定からエンジンを解決する（S2.3抽象 / S2.4でクラウド追加 / ADR-0016）。
/// 空/未知/"local"/"whisper" はローカル whisper にフォールバック（プライバシー既定）。
pub fn engine_for(cfg: SttConfig) -> Box<dyn TranscriptionEngine> {
    SttProvider::parse(&cfg.provider).make_engine(cfg)
}

/// プロバイダがクラウド（端末外送信）かを返す。lib側でモデルDL要否やUX分岐に使う。
pub fn is_cloud_provider(provider: &str) -> bool {
    SttProvider::parse(provider).is_cloud()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_same_rate_is_identity() {
        let v = vec![0.1, 0.2, 0.3];
        assert_eq!(resample_linear(&v, 16000, 16000), v);
    }

    // ─── #600 チャンク分割計画 ───

    #[test]
    fn chunk_plan_empty_audio_is_empty() {
        assert!(chunk_plan(0, 16000, 24.0, 2.0).is_empty());
    }

    #[test]
    fn chunk_plan_short_audio_is_single_chunk_owning_all() {
        // 24秒以下は単一チャンク＝従来動作（短尺は無回帰）。
        let total = 16000 * 10; // 10秒
        let specs = chunk_plan(total, 16000, 24.0, 2.0);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].start, 0);
        assert_eq!(specs[0].end, total);
        assert_eq!(specs[0].own_start_cs, 0);
        assert_eq!(specs[0].own_end_cs, i64::MAX);
    }

    #[test]
    fn chunk_plan_long_audio_splits_with_stride_and_overlap() {
        // 60秒 / chunk=24s overlap=2s → 必要数 ceil((60-24)/22)+1=3。開始は等間隔: 0, 18, 36。
        // 全チャンクが chunk 長(24s)＝最終チャンクも十分な文脈を持つ(#799: 短い末尾チャンクの幻覚防止)。
        let sr = 16000;
        let total = sr as usize * 60;
        let specs = chunk_plan(total, sr, 24.0, 2.0);
        assert_eq!(specs.len(), 3, "0-24 / 18-42 / 36-60 の3チャンク");
        assert_eq!(specs[0].start, 0);
        assert_eq!(specs[1].start, sr as usize * 18);
        assert_eq!(specs[2].start, sr as usize * 36);
        for s in &specs {
            assert_eq!(s.end - s.start, sr as usize * 24, "全チャンクが chunk 長");
        }
        assert_eq!(specs[2].end, total, "最終チャンクは末尾まで（末尾を落とさない）");
    }

    #[test]
    fn chunk_plan_ownership_windows_are_contiguous_and_cover_all() {
        // 担当区間は隙間なく連続し、[0, MAX) を覆う（重複も欠落もしない）。
        let sr = 16000;
        let specs = chunk_plan(sr as usize * 60, sr, 24.0, 2.0);
        assert_eq!(specs[0].own_start_cs, 0);
        for w in specs.windows(2) {
            assert_eq!(
                w[0].own_end_cs, w[1].own_start_cs,
                "隣接担当区間は境界を共有（重複/欠落なし）"
            );
        }
        assert_eq!(specs.last().unwrap().own_end_cs, i64::MAX);
        // 実際の重なり [18s, 24s) の中点 21s から chunk1 が担当する。
        assert_eq!(specs[1].own_start_cs, 2100);
    }

    #[test]
    fn chunk_plan_pathological_overlap_does_not_explode() {
        // overlap>=chunk の病的入力でも、overlap は chunk/2 に制限され stride>=chunk/2 を保つ。
        // チャンク数は ~2*total/chunk 程度に収まり、爆発しない（レビュー指摘 Finding3）。
        let sr = 16000;
        let total = sr as usize * 120; // 120秒
        let specs = chunk_plan(total, sr, 24.0, 30.0); // overlap>chunk
        assert!(
            specs.len() <= 12,
            "stride>=chunk/2(12s) に制限され爆発しない: {} chunks",
            specs.len()
        );
        // 担当区間は依然として連続（重複/欠落なし）。
        for w in specs.windows(2) {
            assert_eq!(w[0].own_end_cs, w[1].own_start_cs);
        }
        assert_eq!(specs.last().unwrap().own_end_cs, i64::MAX);
    }

    #[test]
    fn chunk_plan_owned_region_ends_before_chunk_audio_tail() {
        // 各チャンクの担当終端は、自分の音声末尾から overlap/2 以上手前にある
        // （末尾帯を担当しない＝whisperの末尾ドロップに強い / レビュー指摘 Finding1）。
        let sr = 16000;
        let specs = chunk_plan(sr as usize * 120, sr, 24.0, 4.0);
        let half_overlap_cs = 200; // overlap4s/2=2s=200cs
        for spec in specs.iter().take(specs.len() - 1) {
            let audio_end_cs = ((spec.end as f64 / sr as f64) * 100.0).round() as i64;
            assert!(
                spec.own_end_cs <= audio_end_cs - half_overlap_cs,
                "担当終端 {} は音声末尾 {} より overlap/2({}) 以上手前",
                spec.own_end_cs,
                audio_end_cs,
                half_overlap_cs
            );
        }
    }

    #[test]
    fn chunk_plan_boundaries_lie_inside_actual_overlap() {
        // 担当境界は隣接チャンクの実際の重なり [次の先頭, 前の末尾] の中点にある。
        let sr = 16000;
        for (secs, ov) in [(50usize, 0.0), (61, 4.0), (300, 4.0)] {
            let specs = chunk_plan(sr as usize * secs, sr, 24.0, ov);
            for w in specs.windows(2) {
                let next_start_cs = w[1].offset_cs;
                let prev_end_cs = ((w[0].end as f64 / sr as f64) * 100.0).round() as i64;
                assert!(next_start_cs <= w[0].own_end_cs && w[0].own_end_cs <= prev_end_cs);
                assert_eq!(w[0].own_end_cs, (next_start_cs + prev_end_cs) / 2);
            }
        }
    }

    #[test]
    fn chunk_plan_tiny_tail_does_not_create_short_last_chunk() {
        // 実測(#799): 24.48s の音声で末尾 4.48s だけのチャンクができ、ほぼ無音の短いチャンクで
        // whisper が「ご視聴ありがとうございました」を幻覚した。最終チャンクも chunk 長を保つ。
        let sr = 16000;
        let total = (sr as f64 * 24.48) as usize;
        let specs = chunk_plan(total, sr, 24.0, 4.0);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[1].end, total);
        assert_eq!(specs[1].end - specs[1].start, sr as usize * 24, "最終チャンクも 24s");
    }

    // ─── #799 チャンク先頭セグメントの欠落 ───

    fn spec_at(offset_s: i64, own_start_s: i64, own_end_s: i64) -> ChunkSpec {
        ChunkSpec {
            start: 0,
            end: 0,
            offset_cs: offset_s * 100,
            own_start_cs: own_start_s * 100,
            own_end_cs: own_end_s * 100,
        }
    }

    #[test]
    fn long_first_segment_starting_in_overlap_is_owned() {
        // 実測(#799): whisper はチャンク先頭セグメントの t0 を 0(=チャンク先頭)で返し、
        // それが 14 秒続くことがある。t0 で担当判定すると overlap 中点(+2s)より前なので捨てられ、
        // 前チャンクは +4s までしか音声を持たない＝+4s〜+14s が誰にも出力されず欠落する。
        let spec = spec_at(120, 122, 142);
        assert!(segment_owned(&spec, 0, 1400), "120s-134s の長いセグメントは担当");
    }

    #[test]
    fn short_segment_inside_leading_overlap_is_not_owned() {
        // overlap 内に収まる短いセグメントは前チャンクが出すので担当しない（重複防止）。
        let spec = spec_at(120, 122, 142);
        assert!(!segment_owned(&spec, 0, 150), "120s-121.5s は前チャンクの担当");
    }

    #[test]
    fn segment_crossing_own_end_is_owned_by_midpoint() {
        let spec = spec_at(120, 122, 142);
        // 138s-144s: 中点 141s は担当内。
        assert!(segment_owned(&spec, 1800, 2400));
        // 141s-145s: 中点 143s は次チャンク担当。
        assert!(!segment_owned(&spec, 2100, 2500));
    }

    #[test]
    fn ownership_is_exclusive_between_adjacent_chunks() {
        // 同一の絶対区間は隣接チャンクのどちらか一方だけが担当する（二重出力しない）。
        let specs = chunk_plan(16000 * 120, 16000, CHUNK_SECS, OVERLAP_SECS);
        let (a, b) = (&specs[0], &specs[1]);
        for t0_abs in (1500..2600).step_by(50) {
            for len in [100i64, 400, 1000] {
                let t1_abs = t0_abs + len;
                let in_a = segment_owned(a, t0_abs - a.offset_cs, t1_abs - a.offset_cs);
                let in_b = segment_owned(b, t0_abs - b.offset_cs, t1_abs - b.offset_cs);
                assert!(!(in_a && in_b), "二重担当: {t0_abs}-{t1_abs}");
            }
        }
    }

    #[test]
    fn trim_chunk_overlap_removes_repeated_head() {
        // 隣接チャンクの重なり音声を両方が書き起こした分（前の末尾＝次の先頭）を除く。
        let prev = "今日はプロジェクトの進め方について考えていました";
        let seg = "考えていました。で、次はレビューの話です";
        assert_eq!(trim_chunk_overlap(prev, seg), "。で、次はレビューの話です");
    }

    #[test]
    fn trim_chunk_overlap_tolerates_small_recognition_differences() {
        // 重なり部分の認識が句読点や1文字だけ違っても、末尾近くの一致で切る。
        let prev = "それでいいかなと思っています。";
        let seg = "いいかなと思ってます。次に";
        assert_eq!(trim_chunk_overlap(prev, seg), "ます。次に");
    }

    #[test]
    fn trim_chunk_overlap_keeps_text_without_overlap() {
        let prev = "最初の話題はここまでです";
        let seg = "全く別の内容が始まります";
        assert_eq!(trim_chunk_overlap(prev, seg), seg);
        // 先頭以外の偶然一致（前文の末尾から遠い）は切らない。
        let prev2 = "これはテストですが、続きがかなり長く続いていきます";
        let seg2 = "これはテストの続きです";
        assert_eq!(trim_chunk_overlap(prev2, seg2), seg2);
    }

    #[test]
    fn trim_chunk_overlap_ignores_whitespace_and_ascii_case() {
        // 実測(#799): 同じ音声でも隣接チャンクで「生成AIは」「生成 ai は」、「ようにして きたり」
        // のように空白・大小文字が揺れる。比較では無視して重なりを検出する。
        let prev = "いちいち生成相手に言わなくてもいいし逆に生成AIはそのデータを毎日";
        let seg = "に言わなくてもいいし逆に生成 ai はそのデータを毎回読んでくれる";
        assert_eq!(trim_chunk_overlap(prev, seg), "回読んでくれる");
    }

    #[test]
    fn trim_chunk_overlap_prefers_match_near_prev_end() {
        // 最長一致が前テキスト末尾から遠く、末尾近くに短い一致がある場合は末尾近くの一致で切る。
        let prev = "コンパクトにあの決断ができるようにして きたりとかいろんな形で再産性向上";
        let seg = "あの決断ができるようにしてきたりとかいろんな形で生産性向上っていう";
        assert_eq!(trim_chunk_overlap(prev, seg), "生産性向上っていう");
    }

    #[test]
    fn trim_chunk_overlap_short_match_is_ignored() {
        // 3文字以下の一致（「です」等）は偶然の可能性が高いので切らない。
        assert_eq!(trim_chunk_overlap("それはです", "です。次"), "です。次");
    }

    /// symphonia デコード経路の実行時検証(#467 symphonia0.6 移行の回帰ガード)。
    /// 48kHz ステレオ WAV を書き出し → 16k mono へデコード。ダウンミックス・リサンプル・
    /// copy_to_vec_interleaved が機能し、期待長の非空サンプルが得られることを確認する。
    #[test]
    fn decodes_wav_to_16k_mono() {
        let path = std::env::temp_dir().join("qs_symphonia_decode_test.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            // 0.1秒ぶんのステレオ(4800フレーム)。L/Rに同値の単純波形。
            for i in 0..4800i32 {
                let v = ((i as f32 * 0.05).sin() * 8000.0) as i16;
                w.write_sample(v).unwrap();
                w.write_sample(v).unwrap();
            }
            w.finalize().unwrap();
        }
        let out = decode_to_16k_mono(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        // 48k→16k で約1/3。0.1秒 ≈ 1600 サンプル前後(境界の丸め許容)。
        assert!(!out.is_empty(), "デコード結果が空");
        assert!(
            (1200..2200).contains(&out.len()),
            "想定外のサンプル長: {}",
            out.len()
        );
    }

    fn cfg(provider: &str) -> SttConfig {
        SttConfig {
            provider: provider.into(),
            model: String::new(),
            api_key: "k".into(),
            azure_resource: "res".into(),
            model_path: std::path::PathBuf::from("dummy.bin"),
            use_gpu: false,
            speaker_turns: Vec::new(),
        }
    }

    #[test]
    fn engine_for_is_total_and_returns_engine() {
        // どのプロバイダ名でもパニックせずエンジンを返す。
        for p in ["", "local", "whisper", "groq", "openai", "deepgram", "azure", "unknown"] {
            let _engine: Box<dyn TranscriptionEngine> = engine_for(cfg(p));
        }
    }

    #[test]
    fn is_cloud_provider_classifies() {
        assert!(is_cloud_provider("groq"));
        assert!(is_cloud_provider("openai"));
        assert!(is_cloud_provider("OpenAI"));
        assert!(is_cloud_provider("deepgram"));
        assert!(is_cloud_provider("azure"));
        assert!(is_cloud_provider("gemini"));
        assert!(is_cloud_provider("Gemini"));
        assert!(!is_cloud_provider("local"));
        assert!(!is_cloud_provider(""));
    }

    #[test]
    fn stt_provider_parses_aliases_and_defaults_local() {
        assert_eq!(SttProvider::parse("groq"), SttProvider::Groq);
        assert_eq!(SttProvider::parse("OpenAI"), SttProvider::OpenAi);
        assert_eq!(SttProvider::parse("deepgram"), SttProvider::Deepgram);
        assert_eq!(SttProvider::parse("azure"), SttProvider::Azure);
        // 空/未知/local/whisper はローカル（プライバシー既定）へフォールバック。
        assert_eq!(SttProvider::parse(""), SttProvider::Local);
        assert_eq!(SttProvider::parse("local"), SttProvider::Local);
        assert_eq!(SttProvider::parse("whisper"), SttProvider::Local);
        assert_eq!(SttProvider::parse("unknown"), SttProvider::Local);
    }

    #[test]
    fn stt_provider_is_cloud_true_except_local() {
        assert!(!SttProvider::Local.is_cloud());
        for p in [
            SttProvider::Groq,
            SttProvider::OpenAi,
            SttProvider::Deepgram,
            SttProvider::Azure,
        ] {
            assert!(p.is_cloud());
        }
    }

    #[test]
    fn stt_provider_default_models() {
        assert_eq!(SttProvider::Groq.default_model(), "whisper-large-v3-turbo");
        assert_eq!(SttProvider::OpenAi.default_model(), "gpt-4o-transcribe");
        assert_eq!(SttProvider::Deepgram.default_model(), "nova-3");
        assert_eq!(SttProvider::Azure.default_model(), "");
        assert_eq!(SttProvider::Local.default_model(), "");
    }

    #[test]
    fn wav_encode_has_riff_header_and_grows_with_samples() {
        // WAVは "RIFF"/"WAVE" ヘッダを持ち、44byteヘッダ＋PCM16(2byte/sample)。
        let wav = encode_wav_16k_mono(&[0.0, 0.5, -0.5, 1.0]).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 4 * 2, "44byteヘッダ＋4サンプル×2byte");
    }

    #[test]
    fn resample_downsample_halves_length() {
        let v: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let out = resample_linear(&v, 32000, 16000);
        assert!((out.len() as i32 - 50).abs() <= 1);
    }

    #[test]
    fn resample_empty_is_empty() {
        assert!(resample_linear(&[], 44100, 16000).is_empty());
    }

    #[test]
    fn timestamp_formats_hms() {
        assert_eq!(format_timestamp(0), "00:00:00");
        assert_eq!(format_timestamp(100), "00:00:01"); // 100センチ秒=1秒
        assert_eq!(format_timestamp(6125), "00:01:01"); // 61.25秒
        assert_eq!(format_timestamp(366000), "01:01:00"); // 3660秒
    }

    #[test]
    fn timestamp_clamps_negative() {
        assert_eq!(format_timestamp(-50), "00:00:00");
    }

    // ─── ここから クラウドSTT/デコードの経路テスト（ローカルテストサーバ / 監査項目12） ───
    use crate::testhttp::{serve, set_envs, Route};
    use std::sync::{Arc, Mutex};

    /// エンジンを呼び、(結果, 進捗履歴, セグメント履歴) を返す。
    fn run_engine(
        engine: &dyn TranscriptionEngine,
        audio: &[f32],
    ) -> (Result<String, String>, Vec<i32>, Vec<String>) {
        let progress = Arc::new(Mutex::new(Vec::new()));
        let segments = Arc::new(Mutex::new(Vec::new()));
        let (p, s) = (progress.clone(), segments.clone());
        let r = engine.transcribe(
            audio,
            Some("ja"),
            false,
            Box::new(move |pct| p.lock().unwrap().push(pct)),
            Box::new(move |seg| s.lock().unwrap().push(seg)),
        );
        let progress = progress.lock().unwrap().clone();
        let segments = segments.lock().unwrap().clone();
        (r, progress, segments)
    }

    #[test]
    fn openai_compatible_engine_http_paths() {
        // 鍵なしは即エラー。
        let engine = OpenAiCompatibleSttEngine {
            base_url: "http://127.0.0.1:9".into(),
            model: "m".into(),
            api_key: " ".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 160]);
        assert_eq!(r.unwrap_err(), crate::errcode::E_CLOUD_STT_NO_KEY);
        // 成功: multipart POST → {text} 抽出。進捗は 5→30→100、本文はセグメント通知。
        let (base, seen) = serve(vec![Route::json(
            "/audio/transcriptions",
            200,
            r#"{"text":" こんにちは "}"#,
        )]);
        let engine = OpenAiCompatibleSttEngine {
            base_url: base.clone(),
            model: "whisper-x".into(),
            api_key: "gk".into(),
        };
        let (r, progress, segments) = run_engine(&engine, &[0.1; 160]);
        assert_eq!(r.unwrap(), "こんにちは");
        assert_eq!(progress, vec![5, 30, 100]);
        assert_eq!(segments, vec!["こんにちは".to_string()]);
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.to_ascii_lowercase().contains("authorization: bearer gk"), "{req}");
        assert!(req.contains("name=\"model\"") && req.contains("whisper-x"), "モデルをmultipartで送る");
        assert!(req.contains("name=\"language\"") && req.contains("ja"), "言語を送る");
        // 非2xxは E_CLOUD_STT_STATUS（本文の先頭を詳細に含む）。
        let (base2, _) = serve(vec![Route::json("/audio/transcriptions", 401, r#"{"error":"bad key"}"#)]);
        let engine = OpenAiCompatibleSttEngine {
            base_url: base2,
            model: "m".into(),
            api_key: "k".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        let err = r.unwrap_err();
        assert!(err.starts_with(crate::errcode::E_CLOUD_STT_STATUS), "{err}");
        assert!(err.contains("401") && err.contains("bad key"), "{err}");
        // 200 かつ 非JSONは E_CLOUD_STT_PARSE。
        let (base3, _) = serve(vec![Route::json("/audio/transcriptions", 200, "not-json")]);
        let engine = OpenAiCompatibleSttEngine {
            base_url: base3,
            model: "m".into(),
            api_key: "k".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        let err = r.unwrap_err();
        assert!(err.starts_with(crate::errcode::E_CLOUD_STT_PARSE), "{err}");
        // 接続不能は E_CLOUD_STT_HTTP。
        let engine = OpenAiCompatibleSttEngine {
            base_url: "http://127.0.0.1:9".into(),
            model: "m".into(),
            api_key: "k".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        let err = r.unwrap_err();
        assert!(err.starts_with(crate::errcode::E_CLOUD_STT_HTTP), "{err}");
    }

    #[test]
    fn deepgram_engine_http_paths() {
        let engine = DeepgramSttEngine {
            model: "nova-3".into(),
            api_key: "".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        assert_eq!(r.unwrap_err(), crate::errcode::E_CLOUD_STT_NO_KEY);
        // 成功: Token 認証・生WAV本文・results からの抽出。
        let (base, seen) = serve(vec![Route::json(
            "/v1/listen",
            200,
            r#"{"results":{"channels":[{"alternatives":[{"transcript":"深層の本文"}]}]}}"#,
        )]);
        {
            let _g = set_envs(&[("QS_TEST_DEEPGRAM_BASE", &base)]);
            let engine = DeepgramSttEngine {
                model: "nova-3".into(),
                api_key: "dk".into(),
            };
            let (r, progress, segments) = run_engine(&engine, &[0.1; 160]);
            assert_eq!(r.unwrap(), "深層の本文");
            assert_eq!(progress, vec![5, 30, 100]);
            assert_eq!(segments, vec!["深層の本文".to_string()]);
            let req = seen.lock().unwrap()[0].clone();
            assert!(req.to_ascii_lowercase().contains("authorization: token dk"), "{req}");
            assert!(req.contains("mip_opt_out=true"), "学習利用オプトアウトを付す: {req}");
            assert!(req.contains("language=ja"), "{req}");
        }
        // transcript 空は空文字を返しセグメント通知しない。
        let (base2, _) = serve(vec![Route::json("/v1/listen", 200, r#"{"results":{}}"#)]);
        {
            let _g = set_envs(&[("QS_TEST_DEEPGRAM_BASE", &base2)]);
            let engine = DeepgramSttEngine {
                model: "nova-3".into(),
                api_key: "dk".into(),
            };
            let (r, _, segments) = run_engine(&engine, &[0.0; 16]);
            assert_eq!(r.unwrap(), "");
            assert!(segments.is_empty());
        }
    }

    #[test]
    fn gemini_engine_http_paths() {
        // 成功: x-goog-api-key 認証・モデル名入りパス・Ogg Opus を inlineData・VERBATIM 指定。
        let (base, seen) = serve(vec![Route::json(
            "gemini-transcribe-1:generateContent",
            200,
            r#"{"candidates":[{"content":{"parts":[{"audioTranscription":{"text":"えっと、ジェミニの本文"}}]}}]}"#,
        )]);
        {
            let _g = set_envs(&[("QS_TEST_GEMINI_STT_BASE", &base)]);
            let engine = GeminiSttEngine {
                model: "gemini-transcribe-1".into(),
                api_key: "gk".into(),
            };
            let (r, progress, segments) = run_engine(&engine, &[0.1; 1600]);
            assert_eq!(r.unwrap(), "えっと、ジェミニの本文");
            assert_eq!(progress, vec![5, 30, 100]);
            assert_eq!(segments, vec!["えっと、ジェミニの本文".to_string()]);
            let req = seen.lock().unwrap()[0].clone();
            assert!(req.contains("/v1beta/models/gemini-transcribe-1:generateContent"), "{req}");
            assert!(req.to_ascii_lowercase().contains("x-goog-api-key: gk"), "{req}");
            assert!(req.contains("\"mimeType\":\"audio/ogg\""), "Opus で送る: {req}");
            assert!(req.contains("\"mode\":\"VERBATIM\""), "逐語固定: {req}");
            assert!(req.contains("ja-JP"), "{req}");
        }
        // HTTP エラーは状態と短い詳細で surface（R6）。
        let (base2, _) = serve(vec![Route::json("generateContent", 402, r#"{"error":{"message":"credits depleted"}}"#)]);
        {
            let _g = set_envs(&[("QS_TEST_GEMINI_STT_BASE", &base2)]);
            let engine = GeminiSttEngine {
                model: "gemini-transcribe-1".into(),
                api_key: "gk".into(),
            };
            let (r, _, segments) = run_engine(&engine, &[0.1; 1600]);
            let e = r.unwrap_err();
            assert!(e.contains("402") && e.contains("credits depleted"), "{e}");
            assert!(segments.is_empty());
        }
    }

    /// 実 API での疎通（手動）。`QS_GEMINI_LIVE_KEY` と `QS_GEMINI_LIVE_AUDIO` を与えたときだけ走る。
    #[test]
    #[ignore = "実キーと音声が必要（手動検証用）"]
    fn gemini_engine_live() {
        let (Ok(key), Ok(audio)) = (std::env::var("QS_GEMINI_LIVE_KEY"), std::env::var("QS_GEMINI_LIVE_AUDIO")) else {
            return;
        };
        let samples = decode_to_16k_mono(Path::new(&audio)).unwrap();
        let engine = GeminiSttEngine { model: "gemini-transcribe-1".into(), api_key: key };
        let t = engine
            .transcribe(&samples, Some("ja"), std::env::var("QS_TIMESTAMPS").is_ok(), Box::new(|_| {}), Box::new(|_| {}))
            .unwrap();
        eprintln!("{t}");
        assert!(!t.trim().is_empty());
    }

    #[test]
    fn azure_engine_http_paths() {
        let engine = AzureSttEngine {
            resource: "res".into(),
            api_key: "".into(),
            locale: "ja-JP".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        assert_eq!(r.unwrap_err(), crate::errcode::E_CLOUD_STT_NO_KEY);
        // リソース名なしは安定コード。
        let engine = AzureSttEngine {
            resource: " ".into(),
            api_key: "ak".into(),
            locale: "ja-JP".into(),
        };
        let (r, _, _) = run_engine(&engine, &[0.0; 16]);
        assert_eq!(r.unwrap_err(), crate::errcode::E_AZURE_NO_RESOURCE);
        // 成功: Ocp-Apim-Subscription-Key 認証・definition(locale) を multipart で送る。
        let (base, seen) = serve(vec![Route::json(
            "transcriptions:transcribe",
            200,
            r#"{"combinedPhrases":[{"text":"アジュールの本文"}]}"#,
        )]);
        {
            let _g = set_envs(&[("QS_TEST_AZURE_BASE", &base)]);
            let engine = AzureSttEngine {
                resource: "myres".into(),
                api_key: "ak".into(),
                locale: "ja-JP".into(),
            };
            let (r, progress, segments) = run_engine(&engine, &[0.1; 160]);
            assert_eq!(r.unwrap(), "アジュールの本文");
            assert_eq!(progress, vec![5, 30, 100]);
            assert_eq!(segments, vec!["アジュールの本文".to_string()]);
            let req = seen.lock().unwrap()[0].clone();
            assert!(req.to_ascii_lowercase().contains("ocp-apim-subscription-key: ak"), "{req}");
            assert!(req.contains("ja-JP"), "locale を definition で送る: {req}");
        }
    }

    #[test]
    fn build_multipart_layout() {
        let (ct, body) = build_multipart(&[("model", "m1")], "file", "audio.wav", "audio/wav", b"AB");
        assert!(ct.starts_with("multipart/form-data; boundary="));
        let s = String::from_utf8_lossy(&body);
        assert!(s.contains("name=\"model\"") && s.contains("m1"));
        assert!(s.contains("filename=\"audio.wav\"") && s.contains("Content-Type: audio/wav"));
        assert!(s.contains("AB"));
        assert!(s.trim_end().ends_with("--"), "終端バウンダリで閉じる");
    }

    #[test]
    fn decode_missing_file_errors() {
        assert!(decode_to_16k_mono(Path::new("no-such-file.mp3")).is_err());
        assert!(decode_to_16k_mono(Path::new("no-such-file.opus")).is_err());
    }

    #[test]
    fn decode_garbage_file_reports_probe_error() {
        let path = std::env::temp_dir().join(format!("qs_garbage_{}.mp3", std::process::id()));
        std::fs::write(&path, b"this is not audio at all").unwrap();
        let err = decode_to_16k_mono(&path).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(err.starts_with(crate::errcode::E_AUDIO_PROBE), "{err}");
    }

    /// Opus 保存(save_opus) → .opus 自前デコードの往復（S1.6 / #560 回帰ガード）。
    #[test]
    fn opus_roundtrip_decodes_saved_recording() {
        let dir = std::env::temp_dir().join(format!("qs_opus_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // 0.5秒 48kHz mono の 440Hz 正弦波。
        let pcm: Vec<f32> = (0..24_000)
            .map(|i| (i as f32 * 440.0 * 2.0 * std::f32::consts::PI / 48_000.0).sin() * 0.5)
            .collect();
        let path = crate::audio_save::save_opus(&pcm, 48_000, 1, &dir, "rt").unwrap();
        let out = decode_to_16k_mono(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // 48k→16k で約1/3（プリスキップ等の誤差は許容）。
        assert!((6000..10000).contains(&out.len()), "想定外の長さ: {}", out.len());
        assert!(out.iter().any(|&s| s.abs() > 0.05), "無音でない");
    }

    // ─── Gemini Transcribe（ADR-0036） ───

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn gemini_provider_parse_default_model_and_cloud() {
        assert_eq!(SttProvider::parse("gemini"), SttProvider::Gemini);
        assert!(SttProvider::Gemini.is_cloud());
        assert_eq!(SttProvider::Gemini.default_model(), "gemini-transcribe-1");
    }

    #[test]
    fn gemini_request_is_verbatim_with_bcp47_language() {
        let b = gemini_request_body("QUJD", "audio/ogg", Some("ja"), false);
        assert_eq!(b.pointer("/contents/0/parts/0/inlineData/mimeType").unwrap(), "audio/ogg");
        assert_eq!(b.pointer("/contents/0/parts/0/inlineData/data").unwrap(), "QUJD");
        let cfg = b.pointer("/generationConfig/audioTranscriptionConfig").unwrap();
        // フィラー保持のため逐語固定（SMART は言い淀みを削除する）。
        assert_eq!(cfg["mode"], "VERBATIM");
        assert_eq!(cfg["languageCodes"], serde_json::json!(["ja-JP"]));
        assert!(cfg.get("wordTimestamp").is_none());
    }

    #[test]
    fn gemini_request_auto_language_and_timestamps() {
        let b = gemini_request_body("", "audio/ogg", None, true);
        let cfg = b.pointer("/generationConfig/audioTranscriptionConfig").unwrap();
        assert!(cfg.get("languageCodes").is_none(), "未指定は自動判定");
        assert_eq!(cfg["wordTimestamp"], true);
        assert_eq!(gemini_language_code("en"), "en");
    }

    #[test]
    fn gemini_response_joins_parts_with_newline() {
        let v = serde_json::json!({"candidates":[{"content":{"parts":[
            {"text":"えっと、今日は","audioTranscription":{"text":"えっと、今日は"}},
            {"audioTranscription":{"text":"晴れでした。"}}
        ]}}]});
        assert_eq!(gemini_response_text(&v, false), "えっと、今日は\n晴れでした。");
        assert_eq!(gemini_response_text(&serde_json::json!({}), false), "");
    }

    #[test]
    fn gemini_response_timestamps_split_by_sentence() {
        let v = serde_json::json!({"candidates":[{"content":{"parts":[
            {"audioTranscription":{"text":"はい。SaaS API です。","words":[
                {"word":"は","startOffset":"1.5s"},{"word":"い。","startOffset":"1.7s"},
                {"word":"SaaS","startOffset":"65.0s"},{"word":"API","startOffset":"65.4s"},
                {"word":"です。","startOffset":"65.9s"}
            ]}}
        ]}}]});
        assert_eq!(
            gemini_response_text(&v, true),
            "[00:00:01] はい。\n[00:01:05] SaaS APIです。"
        );
    }

    #[test]
    fn gemini_without_key_errors_before_sending() {
        let e = GeminiSttEngine { model: "gemini-transcribe-1".into(), api_key: " ".into() }
            .transcribe(&[0.0; 1600], Some("ja"), false, Box::new(|_| {}), Box::new(|_| {}))
            .unwrap_err();
        assert_eq!(e, crate::errcode::E_CLOUD_STT_NO_KEY);
    }
}
