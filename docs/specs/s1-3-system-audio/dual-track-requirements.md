# S1.3 Phase 1b 別トラック同時録音・ライブ監視・デバイス切替追従 — requirements

> Status: Accepted (2026-12-29) / [ADR-0038](../../adr/0038-dual-track-recording-and-resilient-capture.md)（[ADR-0013](../../adr/0013-system-audio-loopback-and-source-unification.md) Phase 1 の具体化）
> 記法: EARS ＋ 軽量BDD。各受入基準の右に、それを固定する自動テスト名を記す（実行可能な受入基準）。
> 前提: [phase1-mix-requirements.md](phase1-mix-requirements.md)（mix＝1 本に合成）は維持する。

## ユビキタス言語

- **トラック**: 1 つの録音ソース（マイク or システム音）から得た、時刻つきの音声。
- **別トラック録音（dual）**: マイクとシステム音を 2 本のトラックとして同時に録り、別々に文字起こしして 1 本の時系列トランスクリプトに統合する録音ソース種別。
- **セグメント（タイムライン区間）**: トラックを構成する連続音声。録音開始からの壁時計オフセットと、自分の形式（サンプルレート・チャンネル数）を持つ。
- **自分 / 相手**: マイクトラックの話者は常に「自分」。システムトラックの話者は「相手」（話者特定で 2 人以上なら「相手1」「相手2」…）。
- **エコー**: スピーカーから出た相手の声がマイクに入り、両トラックに同じ発話が現れること。
- **ソース状態**: `ok`（取得中）/ `silent`（信号なしが続いている）/ `reconnecting`（デバイスを開き直し中）/ `lost`（開き直しが長く失敗中。再試行は継続）。

## ユーザーストーリー

- When 通話・会議を録音する時、I want to 自分の発言と相手の発言を区別したトランスクリプトがほしい、so I can 対話を「誰が何を言ったか」込みで振り返り、自分の考えを整理できる。
- When 録音している間、I want to 本当に音が入っているかをその場で確かめたい、so I can テスト録音をせずに安心して話せる。
- When 録音中に出力（ヘッドホン⇔スピーカー）やマイクを切り替えた時、I want to 録音がそのまま続いてほしい、so I can 後半が丸ごと抜け落ちる事故を防げる。

## 受入基準

### A. タイムライン（全モード共通）

| ID | 種別 | 基準 | テスト |
|---|---|---|---|
| A1 | ubiquitous | The system shall place each captured chunk at its wall-clock offset from the recording start, so that two tracks share one time axis. | `capture::timeline::tests::first_chunk_is_anchored_at_arrival_minus_duration` |
| A2 | event | When no data arrives for a while and then resumes (loopback silence), the system shall insert silence for the gap. | `timeline::tests::sustained_lateness_inserts_a_gap` / `render_fills_gaps_with_silence` |
| A3 | unwanted | If chunks arrive late only transiently (a stall followed by a burst), then the system shall not insert silence. | `timeline::tests::transient_stall_then_burst_is_not_a_gap` |
| A4 | state | While the device clock runs faster than wall-clock by more than 250 ms, the system shall re-anchor the track (later data wins on overlap). | `timeline::tests::sustained_lead_reanchors_earlier` / `render_later_segment_overwrites_overlap` |
| A5 | event | When the device format changes (reconnect), the system shall start a new segment and convert each segment to 16 kHz mono with its own format. | `timeline::tests::format_change_starts_new_segment` / `render_converts_each_segment_format` |
| A6 | ubiquitous | Single-source recording without interruptions shall keep the original raw audio for saving (regression-free). | `record::tests::finish_single_capture_keeps_raw_and_converts_mono16k` |

### B. ライブ監視

| ID | 種別 | 基準 | テスト |
|---|---|---|---|
| B1 | ubiquitous | The system shall compute RMS and peak per source incrementally from captured chunks (no whole-buffer copy). | `capture::level::tests::*` |
| B2 | ubiquitous | The system shall emit a `rec-monitor` event about every 100 ms with, per source, role, device name, status, RMS dBFS and peak dBFS. | `capture::monitor::tests::tick_reports_each_source` |
| B3 | event | When a source's peak stays below -70 dBFS for 8 s, the system shall report `silent`; when a signal returns it shall report `ok`. | `level::tests::silence_detector_*` / `monitor::tests::tick_marks_silent_after_hold` |
| B4 | ubiquitous | The recording view shall show a meter, the device name and the status for each source, with a visible warning for `silent` / `reconnecting` / `lost`. | `src/lib/RecordingMonitor.svelte.test.ts` |

### C. デバイス切替・抜き差し

| ID | 種別 | 基準 | テスト |
|---|---|---|---|
| C1 | event | When the capture stream reports a fault (device invalidated / removed / default changed / stalled), the system shall report `reconnecting`, re-open on the (new) default device and report `ok` with the new device name. | `capture::device::tests::fault_reconnects_to_new_device_and_reports_name` |
| C2 | state | While re-opening keeps failing, the system shall retry every 0.5 s and report `lost` after 5 s, and continue retrying every 2 s without stopping the recording. | `capture::reconnect::tests::*` / `device::tests::persistent_failure_reports_lost_then_recovers` |
| C3 | ubiquitous | The gap while reconnecting shall be silence on the timeline, and the other track shall keep recording. | `device::tests::reconnect_gap_is_silence_on_timeline` |
| C4 | event | When the selected output is the OS default and the default output device changes, the loopback shall follow the new default within about 1 s (Windows). | 実機（PR チェックリスト） |
| C5 | event | When a mic stream yields no data for 2 s, the system shall treat it as a fault. | `capture::device::tests::input_stall_is_a_fault` |

### D. 別トラック録音（dual）

| ID | 種別 | 基準 | テスト |
|---|---|---|---|
| D1 | event | When the user selects "マイク＋システム音（別トラック）" and records, the system shall capture the default mic and the default/selected output loopback as two separate tracks (Windows). | `record::tests::finish_dual_returns_two_aligned_tracks` |
| D2 | state | While not on Windows, the dual source shall be unavailable (`E_DUAL_UNSUPPORTED`). | `record::tests::loopback_and_mix_are_unsupported_off_windows` |
| D3 | ubiquitous | The system shall transcribe each track separately and merge them into one chronological transcript; mic lines are labeled `[自分]`, system lines `[相手]` (≤1 speaker / no diarization) or `[相手N]` (≥2 speakers). | `dual_transcript::tests::merge_*` / `lib::tests::stop_recording_dual_merges_tracks` |
| D4 | ubiquitous | Labels shall follow the UI language (passed from the frontend; default Japanese). | `dual_transcript::tests::labels_use_given_strings` |
| D5 | event | When a mic segment overlaps (±1.0 s) a system segment and their normalized text is similar (bigram Dice ≥ 0.6, or containment ≥ 0.8 for mic texts ≥ 8 chars), the system shall drop the mic segment and keep the system one. | `dual_transcript::tests::dedupe_*` |
| D6 | unwanted | If the texts are dissimilar, or they do not overlap in time, or the mic segment is the longer one containing extra speech, then the system shall keep both. | `dual_transcript::tests::dedupe_keeps_*` |
| D7 | unwanted | If a track is effectively silent (peak < -50 dBFS), then the system shall not transcribe it (no hallucinated lines, no cloud request). | `dual_transcript::tests::silent_track_detection` / `lib::tests::stop_recording_dual_skips_silent_track` |
| D8 | state | With dual, the system shall diarize only the system track, and only while "話者を区別する" is on; while it is off, no diarization runs (no model download) and all system lines are `[相手]` (Decider 2026-12-30). Diarization unavailable → single `[相手]`. | `dual_transcript::tests::combine_without_diarization_labels_all_system_speech_as_one_other` / `combine_with_diarization_assigns_system_speakers` / `combine_does_not_diarize_when_system_has_no_speech` / `merge_labels_multiple_remote_speakers` |
| D9 | ubiquitous | While dual is selected, the UI shall recommend headphones. | `src/lib/RecordingMonitor.svelte.test.ts` |
| D10 | ubiquitous | When audio saving is on, dual shall save two files `rec-<ts>-mic.*` and `rec-<ts>-system.*`. | `lib::tests::stop_recording_dual_merges_tracks` |
| D11 | ubiquitous | The cost hint shall state that dual with cloud STT sends two requests (up to 2× cost). | i18n キー `settings.stt_dual_cost_note`（カタログ整合テスト） |
| D12 | ubiquitous | `[相手N]` labels shall be offered in the existing speaker-rename UI (same as `[話者N]`). | `src/lib/speakers.test.ts` detectAllSpeakers / `App.svelte.test.ts` 別トラック録音 |
| D13 | ubiquitous | The labels passed on stop shall be the UI-language strings. | `App.svelte.test.ts` 停止時に UI 言語の話者ラベルを渡す |
| D14 | ubiquitous | Stopping shall signal all sources before joining, so both tracks end at the same time. | 実機スモーク `record::tests::real_device_smoke_dual`（手動・#[ignore]） |
| D15 | ubiquitous | Both tracks (16 kHz and saved original) shall start at recording start and have the same length; an empty track (no loopback packets because nothing played) shall become silence and be saved as 16 kHz mono silence (never an empty file). | `record::tests::finish_dual_returns_two_aligned_tracks` / `finish_dual_fills_empty_track_with_silence` |
| D16 | unwanted | If one track's transcription fails and the other succeeds, then the system shall produce the transcript from the successful track and show a warning naming the failed side with its cause (`job-warning`, `E_DUAL_MIC_FAILED` / `E_DUAL_SYSTEM_FAILED`, ja/en/es/zh) (Decider 2026-12-30). | `dual_transcript::tests::combine_keeps_mic_result_when_system_fails` / `combine_keeps_system_result_when_mic_fails` / `lib::tests::dual_warning_names_the_failed_side` / `App.svelte.test.ts` 片方のトラックだけ失敗 |
| D17 | unwanted | If no track succeeds (both fail, or one fails and the other was silent and not sent), then the job shall fail with the (mic-side first) error. | `dual_transcript::tests::combine_fails_only_when_no_track_succeeds` |

## BDD 例

```gherkin
Feature: 別トラック同時録音

  Scenario: 自分と相手を区別して 1 本に統合する (D1, D3)
    Given 録音ソースに「マイク＋システム音（別トラック）」を選択
    And マイクで「今日はよろしくお願いします」と話し、2 秒後に相手が「こちらこそ」と話す
    When 録音→停止する
    Then トランスクリプトは時系列で "[自分] 今日はよろしくお願いします" → "[相手] こちらこそ" の順になる

  Scenario: スピーカーのエコーを除く (D5)
    Given 相手の「資料を共有しますね」がスピーカーから出てマイクにも入った
    When 録音→停止する
    Then "[相手] 資料を共有しますね" だけが残り、同じ内容の "[自分]" 行は出ない

  Scenario: 録音中に出力を切り替えても続く (C1, C3, C4)
    Given 「マイク＋システム音（別トラック）」で録音中
    When Windows の既定の出力をスピーカーからヘッドホンへ切り替える
    Then 監視表示のシステム音が「再接続中」→「OK（新しいデバイス名）」になる
    And 停止後、切替後に再生された相手の声も文字起こしされ、時刻がずれない

Feature: ライブ監視

  Scenario: ミュートに気づける (B3, B4)
    Given 録音中にマイクがミュートされている
    When 8 秒経つ
    Then マイクの状態が「信号なし」の警告になる
```

## 範囲

- `dual` のマイクは OS 既定（既定の変更に追従）、システム音は設定で選んだ出力（未指定=既定に追従）。任意マイク×任意出力の組合せ選択は mix と同じく後続（段階）。
- Linux の `dual` / `mix` は ADR-0013 の Linux ループバック確定後（段階）。
