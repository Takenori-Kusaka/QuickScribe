// 別トラック録音（dual）の統合（ADR-0038 決定1・2）。純粋ロジックのみ。
// - マイク区間（常に自分）とシステム区間（相手。話者特定の ID 付き）を時系列の 1 本へ統合する。
// - スピーカー回り込み（エコー）で両トラックに出た同じ発話を、マイク側から取り除く。
// - 無音トラックの判定（whisper の無音幻覚と、無駄なクラウド送信を避ける）。

use crate::diarize::{assign_speaker, SpeakerSegment};
use crate::stt::TimedSegment;

/// エコー判定で区間を前後に広げる幅（センチ秒）。遅延・区間境界の揺れ・トラック間誤差を吸収。
pub const ECHO_TOLERANCE_CS: i64 = 100;
/// エコーとみなす本文類似度（正規化後の文字 bigram Dice 係数）。
pub const ECHO_DICE: f64 = 0.6;
/// マイク区間がシステム区間に「含まれる」とみなす包含率（マイク側 bigram のうちシステム側にある割合）。
pub const ECHO_CONTAINMENT: f64 = 0.8;
/// 包含率を使う最小文字数（短い相づちを誤って消さない）。
pub const ECHO_CONTAINMENT_MIN_CHARS: usize = 8;
/// このピーク未満のトラックは文字起こししない（-50 dBFS）。
pub const SILENT_TRACK_PEAK: f32 = 0.003_162_278;

/// 統合後の 1 行の話者。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    /// マイク＝自分。
    Me,
    /// システム音＝相手（話者特定の ID。特定できなければ None）。
    Other(Option<i32>),
}

/// 統合後の 1 行。
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub start_cs: i64,
    pub end_cs: i64,
    pub speaker: Speaker,
    pub text: String,
}

/// 話者ラベルの文字列（UI 言語に合わせてフロントが渡す / ADR-0038 決定1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackLabels {
    /// 自分（例 "自分"）。
    pub me: String,
    /// 相手が 1 人以下・話者特定なし（例 "相手"）。
    pub other: String,
    /// 相手が 2 人以上のときの接頭辞（例 "相手" → "[相手1]"）。
    pub other_prefix: String,
}

impl Default for TrackLabels {
    fn default() -> Self {
        Self {
            me: "自分".into(),
            other: "相手".into(),
            other_prefix: "相手".into(),
        }
    }
}

/// エコー判定用の正規化: 小文字化・全角英数記号→半角・空白/句読点/記号の除去。
/// 認識結果の表記ゆれ（句読点の有無・全角/半角）で類似度が下がらないようにする。
pub fn normalize_text(s: &str) -> Vec<char> {
    s.chars()
        .map(|c| match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// 文字 bigram の多重集合（出現数つき）。
fn bigrams(s: &[char]) -> std::collections::HashMap<(char, char), usize> {
    let mut m = std::collections::HashMap::new();
    for w in s.windows(2) {
        *m.entry((w[0], w[1])).or_insert(0) += 1;
    }
    m
}

/// 多重集合の共通部分の大きさ。
fn common(
    a: &std::collections::HashMap<(char, char), usize>,
    b: &std::collections::HashMap<(char, char), usize>,
) -> usize {
    a.iter().map(|(k, &n)| n.min(*b.get(k).unwrap_or(&0))).sum()
}

/// 正規化済み文字列の bigram Dice 係数（0..1）。1 文字の文字列は完全一致のみ 1。空は 0。
pub fn bigram_dice(a: &[char], b: &[char]) -> f64 {
    if a.len() < 2 || b.len() < 2 {
        return if !a.is_empty() && a == b { 1.0 } else { 0.0 };
    }
    let (ba, bb) = (bigrams(a), bigrams(b));
    2.0 * common(&ba, &bb) as f64 / ((a.len() - 1) + (b.len() - 1)) as f64
}

/// `a` の bigram のうち `b` に含まれる割合（0..1）。方向あり（`a` が `b` の一部なら 1）。
pub fn containment(a: &[char], b: &[char]) -> f64 {
    if a.len() < 2 {
        return 0.0;
    }
    common(&bigrams(a), &bigrams(b)) as f64 / (a.len() - 1) as f64
}

/// マイク区間 `mic` がシステム区間 `sys` のエコーか。
/// 時間が（許容幅込みで）重なり、本文が十分に似ている（Dice、または長めのマイク区間の包含）とき。
/// マイク側の方が長い場合は包含率を使わない（自分の発話を失わない）。
pub fn is_echo(mic: &TimedSegment, sys: &TimedSegment) -> bool {
    let overlaps = mic.start_cs.max(sys.start_cs) < mic.end_cs.min(sys.end_cs) + ECHO_TOLERANCE_CS;
    if !overlaps {
        return false;
    }
    let (a, b) = (normalize_text(&mic.text), normalize_text(&sys.text));
    if a.is_empty() {
        return false;
    }
    if bigram_dice(&a, &b) >= ECHO_DICE {
        return true;
    }
    a.len() >= ECHO_CONTAINMENT_MIN_CHARS
        && a.len() <= b.len()
        && containment(&a, &b) >= ECHO_CONTAINMENT
}

/// マイク区間からエコーを取り除く（システム側を残す / ADR-0038 決定2）。
pub fn dedupe_echo(mic: Vec<TimedSegment>, sys: &[TimedSegment]) -> Vec<TimedSegment> {
    mic.into_iter()
        .filter(|m| !sys.iter().any(|s| is_echo(m, s)))
        .collect()
}

/// マイク区間（自分）とシステム区間（相手・話者 ID 付き）を時系列に統合する。
/// 開始時刻順。同時刻は自分→相手（決定的）。
pub fn merge(mic: Vec<TimedSegment>, sys: Vec<(TimedSegment, Option<i32>)>) -> Vec<Line> {
    let mut lines: Vec<Line> = mic
        .into_iter()
        .map(|s| Line {
            start_cs: s.start_cs,
            end_cs: s.end_cs,
            speaker: Speaker::Me,
            text: s.text,
        })
        .chain(sys.into_iter().map(|(s, spk)| Line {
            start_cs: s.start_cs,
            end_cs: s.end_cs,
            speaker: Speaker::Other(spk),
            text: s.text,
        }))
        .collect();
    let rank = |s: Speaker| match s {
        Speaker::Me => 0,
        Speaker::Other(_) => 1,
    };
    lines.sort_by_key(|l| (l.start_cs, rank(l.speaker)));
    lines
}

/// 統合結果を本文にする。相手が 2 人以上なら初登場順に `[相手1]` `[相手2]`…、それ以外は `[相手]`。
/// `timestamps` なら行頭に `[HH:MM:SS]`（既存の `[時刻][話者N]` と同じ体裁）。
pub fn format_lines(lines: &[Line], labels: &TrackLabels, timestamps: bool) -> String {
    let mut order: Vec<i32> = Vec::new();
    for l in lines {
        if let Speaker::Other(Some(id)) = l.speaker {
            if !order.contains(&id) {
                order.push(id);
            }
        }
    }
    let numbered = order.len() >= 2;
    lines
        .iter()
        .map(|l| {
            let label = match l.speaker {
                Speaker::Me => labels.me.clone(),
                Speaker::Other(Some(id)) if numbered => {
                    let k = order.iter().position(|&x| x == id).unwrap_or(0) + 1;
                    format!("{}{k}", labels.other_prefix)
                }
                Speaker::Other(_) => labels.other.clone(),
            };
            if timestamps {
                format!(
                    "[{}][{label}] {}",
                    crate::stt::format_timestamp(l.start_cs),
                    l.text
                )
            } else {
                format!("[{label}] {}", l.text)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// トラック全体が実質無音か（ピーク < -50 dBFS）。無音トラックは文字起こししない
/// （whisper は無音から定型句を幻覚する / 相手のいない録音で空のクラウド送信をしない）。
pub fn is_effectively_silent(audio: &[f32]) -> bool {
    !audio.iter().any(|s| s.abs() >= SILENT_TRACK_PEAK)
}

/// 文字起こしに失敗したトラック。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedTrack {
    Mic,
    System,
}

/// 2 トラックをまとめた結果。片方だけ失敗したときは `failed` にその側とエラーを持つ。
#[derive(Debug, Clone, PartialEq)]
pub struct Combined {
    pub lines: Vec<Line>,
    pub failed: Option<(FailedTrack, String)>,
}

/// トラックごとの文字起こし結果を 1 本にまとめる（ADR-0038 決定1・2 / Decider 2026-12-30）。
///
/// - `mic` / `system`: `None` は無音で文字起こししなかったトラック。
/// - `diarize`: 「話者を区別する」がオンのときだけ `Some`。システム側に発話があるときだけ呼ぶ
///   （オフなら呼ばない＝話者特定データのダウンロードも起きず、相手はすべて `[相手]`）。
/// - 片方だけ失敗したら、成功した側で結果を作り `failed` で知らせる。成功した側が無ければ失敗
///   （両方失敗ならマイク側のエラー）。エコー除去は両方成功したときだけ行う。
pub fn combine<F>(
    mic: Option<Result<Vec<TimedSegment>, String>>,
    system: Option<Result<Vec<TimedSegment>, String>>,
    diarize: Option<F>,
) -> Result<Combined, String>
where
    F: FnOnce() -> Vec<SpeakerSegment>,
{
    let failed = match (&mic, &system) {
        // 失敗した側があり、もう片方も成功していない（失敗/無音で未送信）→ 何も得られないので失敗。
        (Some(Err(m)), other) if !matches!(other, Some(Ok(_))) => return Err(m.clone()),
        (other, Some(Err(s))) if !matches!(other, Some(Ok(_))) => return Err(s.clone()),
        (Some(Err(m)), _) => Some((FailedTrack::Mic, m.clone())),
        (_, Some(Err(s))) => Some((FailedTrack::System, s.clone())),
        _ => None,
    };
    let ok = |r: Option<Result<Vec<TimedSegment>, String>>| r.and_then(Result::ok);
    let (mic_segs, sys_segs) = (ok(mic), ok(system));
    let sys_segs = sys_segs.unwrap_or_default();
    let mic_segs = dedupe_echo(mic_segs.unwrap_or_default(), &sys_segs);
    let turns = match diarize {
        Some(f) if !sys_segs.is_empty() => f(),
        _ => Vec::new(),
    };
    let sys_labeled = sys_segs
        .into_iter()
        .map(|s| {
            let spk = assign_speaker(s.start_cs, s.end_cs, &turns);
            (s, spk)
        })
        .collect();
    Ok(Combined {
        lines: merge(mic_segs, sys_labeled),
        failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_cs: i64, end_cs: i64, text: &str) -> TimedSegment {
        TimedSegment {
            start_cs,
            end_cs,
            text: text.into(),
        }
    }

    fn n(s: &str) -> Vec<char> {
        normalize_text(s)
    }

    #[test]
    fn normalize_strips_punct_space_and_folds_width_and_case() {
        assert_eq!(n("ＡＢＣ　ｄｅｆ、テスト。"), n("abcdefテスト"));
        assert_eq!(n("Hello, World!"), "helloworld".chars().collect::<Vec<_>>());
        assert_eq!(n("１２３"), "123".chars().collect::<Vec<_>>());
        assert!(n("、。！？ …").is_empty());
    }

    #[test]
    fn dice_identical_and_disjoint() {
        assert_eq!(
            bigram_dice(&n("資料を共有します"), &n("資料を共有します")),
            1.0
        );
        assert_eq!(bigram_dice(&n("おはよう"), &n("こんばんは")), 0.0);
    }

    #[test]
    fn dice_tolerates_recognition_errors() {
        // 劣化音声側で 1〜2 文字違っても 0.6 以上に残る。
        let clean = n("では資料を画面で共有しますね");
        let noisy = n("では資料が画面で共有しますね");
        assert!(bigram_dice(&clean, &noisy) >= ECHO_DICE);
        let noisier = n("じゃ資料を画面で共有しますね");
        assert!(bigram_dice(&clean, &noisier) >= ECHO_DICE);
    }

    #[test]
    fn dice_of_unrelated_sentences_is_low() {
        let a = n("今日はよろしくお願いします");
        let b = n("こちらこそ資料ありがとうございます");
        assert!(bigram_dice(&a, &b) < 0.3);
    }

    #[test]
    fn dice_single_char_texts() {
        assert_eq!(bigram_dice(&n("え"), &n("え")), 1.0);
        assert_eq!(bigram_dice(&n("え"), &n("あ")), 0.0);
        assert_eq!(
            bigram_dice(&n(""), &n("")),
            0.0,
            "空どうしはエコー扱いしない"
        );
    }

    #[test]
    fn containment_is_directional() {
        let short = n("資料を共有します");
        let long = n("それでは資料を共有しますので見てください");
        assert_eq!(containment(&short, &long), 1.0);
        assert!(containment(&long, &short) < 0.5);
    }

    #[test]
    fn dedupe_removes_overlapping_similar_mic_segment() {
        let sys = vec![seg(1000, 1300, "では資料を画面で共有しますね")];
        let mic = vec![
            seg(1020, 1330, "では資料が画面で共有しますね"),
            seg(2000, 2200, "はいお願いします"),
        ];
        let out = dedupe_echo(mic, &sys);
        assert_eq!(out, vec![seg(2000, 2200, "はいお願いします")]);
    }

    #[test]
    fn dedupe_tolerates_echo_delay_within_tolerance() {
        // マイク側が 0.8 秒遅れて始まり、区間がわずかにずれても（許容 1.0 秒）重なりとみなす。
        let sys = vec![seg(1000, 1200, "明日の予定を確認させてください")];
        let mic = vec![seg(1280, 1450, "明日の予定を確認させてください")];
        assert!(dedupe_echo(mic, &sys).is_empty());
    }

    #[test]
    fn dedupe_removes_short_mic_part_of_long_system_segment() {
        // whisper の区間の切り方が違い、マイク側が相手の長い発話の一部になった（包含）。
        let sys = vec![seg(
            1000,
            1800,
            "それでは資料を共有しますので画面を見てください",
        )];
        let mic = vec![seg(1100, 1400, "資料を共有しますので")];
        assert!(dedupe_echo(mic, &sys).is_empty());
    }

    #[test]
    fn dedupe_keeps_dissimilar_overlapping_speech() {
        // 同時に話した（かぶった）だけで内容が違う → 両方残す。
        let sys = vec![seg(1000, 1300, "来週の会議の件ですが")];
        let mic = vec![seg(1050, 1250, "すみません聞こえますか")];
        assert_eq!(dedupe_echo(mic.clone(), &sys), mic);
    }

    #[test]
    fn dedupe_keeps_same_text_far_apart_in_time() {
        // 同じ言葉でも時間が離れていればエコーではない（復唱など）。
        let sys = vec![seg(1000, 1200, "了解しました")];
        let mic = vec![seg(5000, 5200, "了解しました")];
        assert_eq!(dedupe_echo(mic.clone(), &sys), mic);
    }

    #[test]
    fn dedupe_keeps_longer_mic_segment_with_extra_own_speech() {
        // マイク側が「自分の発話＋エコー」で長い → 包含率では消さない（自分の発話を失わない）。
        let sys = vec![seg(1000, 1200, "資料を共有します")];
        let mic = vec![seg(
            900,
            1600,
            "資料を共有しますありがとうございます助かります",
        )];
        assert_eq!(dedupe_echo(mic.clone(), &sys), mic);
    }

    #[test]
    fn dedupe_keeps_short_backchannel_unless_identical() {
        // 8 文字未満は包含率を使わない: 相手の長い発話中の自分の「はい」は消さない。
        let sys = vec![seg(1000, 1600, "はいそれでははじめましょうか")];
        let mic = vec![seg(1100, 1150, "はい")];
        assert_eq!(dedupe_echo(mic.clone(), &sys), mic);
    }

    #[test]
    fn merge_orders_chronologically_with_me_first_on_ties() {
        let mic = vec![
            seg(0, 200, "今日はよろしくお願いします"),
            seg(500, 600, "はい"),
        ];
        let sys = vec![
            (seg(200, 400, "こちらこそ"), None),
            (seg(500, 700, "では始めます"), None),
        ];
        let lines = merge(mic, sys);
        let order: Vec<(&str, Speaker)> =
            lines.iter().map(|l| (l.text.as_str(), l.speaker)).collect();
        assert_eq!(
            order,
            vec![
                ("今日はよろしくお願いします", Speaker::Me),
                ("こちらこそ", Speaker::Other(None)),
                ("はい", Speaker::Me),
                ("では始めます", Speaker::Other(None)),
            ]
        );
    }

    #[test]
    fn format_single_remote_uses_plain_other_label() {
        let lines = vec![
            Line {
                start_cs: 0,
                end_cs: 100,
                speaker: Speaker::Me,
                text: "こんにちは".into(),
            },
            Line {
                start_cs: 200,
                end_cs: 300,
                speaker: Speaker::Other(Some(0)),
                text: "どうも".into(),
            },
            Line {
                start_cs: 400,
                end_cs: 500,
                speaker: Speaker::Other(Some(0)),
                text: "では".into(),
            },
        ];
        let out = format_lines(&lines, &TrackLabels::default(), false);
        assert_eq!(out, "[自分] こんにちは\n[相手] どうも\n[相手] では");
    }

    #[test]
    fn merge_labels_multiple_remote_speakers() {
        // 相手が 2 人以上 → 初登場順に 相手1, 相手2（話者特定 ID の値ではなく登場順）。
        let lines = vec![
            Line {
                start_cs: 0,
                end_cs: 100,
                speaker: Speaker::Other(Some(3)),
                text: "A".into(),
            },
            Line {
                start_cs: 100,
                end_cs: 200,
                speaker: Speaker::Other(Some(1)),
                text: "B".into(),
            },
            Line {
                start_cs: 200,
                end_cs: 300,
                speaker: Speaker::Other(Some(3)),
                text: "C".into(),
            },
            Line {
                start_cs: 300,
                end_cs: 400,
                speaker: Speaker::Me,
                text: "D".into(),
            },
        ];
        let out = format_lines(&lines, &TrackLabels::default(), false);
        assert_eq!(out, "[相手1] A\n[相手2] B\n[相手1] C\n[自分] D");
    }

    #[test]
    fn format_without_diarization_is_plain_other() {
        let lines = vec![Line {
            start_cs: 0,
            end_cs: 100,
            speaker: Speaker::Other(None),
            text: "x".into(),
        }];
        assert_eq!(
            format_lines(&lines, &TrackLabels::default(), false),
            "[相手] x"
        );
    }

    #[test]
    fn format_with_timestamps() {
        let lines = vec![
            Line {
                start_cs: 6_150,
                end_cs: 6_300,
                speaker: Speaker::Me,
                text: "a".into(),
            },
            Line {
                start_cs: 366_000,
                end_cs: 366_100,
                speaker: Speaker::Other(None),
                text: "b".into(),
            },
        ];
        let out = format_lines(&lines, &TrackLabels::default(), true);
        assert_eq!(out, "[00:01:01][自分] a\n[01:01:00][相手] b");
    }

    #[test]
    fn labels_use_given_strings() {
        let labels = TrackLabels {
            me: "Me".into(),
            other: "Other".into(),
            other_prefix: "Other ".into(),
        };
        let lines = vec![
            Line {
                start_cs: 0,
                end_cs: 1,
                speaker: Speaker::Me,
                text: "hi".into(),
            },
            Line {
                start_cs: 1,
                end_cs: 2,
                speaker: Speaker::Other(Some(0)),
                text: "yo".into(),
            },
            Line {
                start_cs: 2,
                end_cs: 3,
                speaker: Speaker::Other(Some(1)),
                text: "hey".into(),
            },
        ];
        assert_eq!(
            format_lines(&lines, &labels, false),
            "[Me] hi\n[Other 1] yo\n[Other 2] hey"
        );
    }

    #[test]
    fn silent_track_detection() {
        assert!(is_effectively_silent(&[]));
        assert!(is_effectively_silent(&[0.0; 1600]));
        assert!(is_effectively_silent(&[0.001, -0.002, 0.003]));
        assert!(!is_effectively_silent(&[0.0, 0.01, 0.0]));
    }

    // ─── combine（トラックの結果をまとめる / Decider 2026-12-30）───

    fn turn(start_cs: i64, end_cs: i64, speaker: i32) -> SpeakerSegment {
        SpeakerSegment {
            start_cs,
            end_cs,
            speaker,
        }
    }

    fn no_diarize() -> Option<fn() -> Vec<SpeakerSegment>> {
        None
    }

    #[test]
    fn combine_without_diarization_labels_all_system_speech_as_one_other() {
        // 「話者を区別する」がオフ → 話者特定を呼ばない（モデル DL も起きない）。相手は 1 種。
        let out = combine(
            Some(Ok(vec![seg(0, 100, "はじめまして")])),
            Some(Ok(vec![seg(200, 300, "よろしく"), seg(400, 500, "どうも")])),
            no_diarize(),
        )
        .unwrap();
        assert_eq!(out.failed, None);
        let spk: Vec<Speaker> = out.lines.iter().map(|l| l.speaker).collect();
        assert_eq!(
            spk,
            vec![Speaker::Me, Speaker::Other(None), Speaker::Other(None)]
        );
    }

    #[test]
    fn combine_with_diarization_assigns_system_speakers() {
        let out = combine(
            None,
            Some(Ok(vec![seg(0, 100, "a"), seg(200, 300, "b")])),
            Some(|| vec![turn(0, 150, 0), turn(150, 400, 1)]),
        )
        .unwrap();
        let spk: Vec<Speaker> = out.lines.iter().map(|l| l.speaker).collect();
        assert_eq!(spk, vec![Speaker::Other(Some(0)), Speaker::Other(Some(1))]);
    }

    #[test]
    fn combine_does_not_diarize_when_system_has_no_speech() {
        let out = combine(
            Some(Ok(vec![seg(0, 100, "ひとりごと")])),
            None,
            Some(|| -> Vec<SpeakerSegment> {
                panic!("システム側に発話が無いなら話者特定しない")
            }),
        )
        .unwrap();
        assert_eq!(out.lines.len(), 1);
    }

    #[test]
    fn combine_keeps_mic_result_when_system_fails() {
        // 片方が失敗 → 成功した側で結果を作り、失敗した側を知らせる。エコー除去の相手が無いのでマイクは全部残す。
        let out = combine(
            Some(Ok(vec![seg(0, 100, "資料を共有しますね")])),
            Some(Err("E_GEMINI_HTTP|500".into())),
            Some(|| -> Vec<SpeakerSegment> { panic!("失敗した側は話者特定しない") }),
        )
        .unwrap();
        assert_eq!(
            out.failed,
            Some((FailedTrack::System, "E_GEMINI_HTTP|500".to_string()))
        );
        assert_eq!(out.lines.len(), 1);
        assert_eq!(out.lines[0].speaker, Speaker::Me);
    }

    #[test]
    fn combine_keeps_system_result_when_mic_fails() {
        let out = combine(
            Some(Err("boom".into())),
            Some(Ok(vec![seg(0, 100, "どうも")])),
            no_diarize(),
        )
        .unwrap();
        assert_eq!(out.failed, Some((FailedTrack::Mic, "boom".to_string())));
        assert_eq!(out.lines[0].speaker, Speaker::Other(None));
    }

    #[test]
    fn combine_fails_only_when_no_track_succeeds() {
        // 両方失敗 → ジョブ失敗（マイク側のエラーを返す）。
        let err = combine(
            Some(Err("mic".into())),
            Some(Err("sys".into())),
            no_diarize(),
        )
        .unwrap_err();
        assert_eq!(err, "mic");
        // 片方失敗・もう片方は無音で送っていない → 何も得られないので失敗。
        let err = combine(None, Some(Err("sys".into())), no_diarize()).unwrap_err();
        assert_eq!(err, "sys");
        // どちらも無音 → 空の結果（失敗ではない）。
        let out = combine(None, None, no_diarize()).unwrap();
        assert!(out.lines.is_empty() && out.failed.is_none());
    }
}
