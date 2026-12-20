# ADR-0036: Gemini Transcribe をクラウドSTTに追加（ADR-0016 Phase C）

- Status: Accepted（Deciders 承認 2026-12-19）
- Date: 2026-12-19
- Deciders: Takenori Kusaka
- 関連: [ADR-0016 クラウドSTT](0016-cloud-stt-providers.md) / [ADR-0021 ローカル既定](0021-local-first-defaults.md) / [ADR-0024 評価基盤](0024-evaluation-redesign-cer-and-nuance.md) / [ADR-0006 スコープ規律](0006-scope-completeness-policy.md) / [ADR-0019 プライバシー可視化](0019-privacy-indicator-and-offline-mode.md)
- 根拠: [Gemini Transcribe 技術検証](../research/gemini-transcribe-evaluation.md)・一次情報 [sources/gemini-transcribe.md](../research/sources/gemini-transcribe.md)
- 対象: #798（評価）/ #799（評価で判明したローカルの欠落・別対応）

## 背景

2026-12-10 に Google が文字起こし専用モデル `gemini-transcribe-1` を公開した。技術検証（同一音声のペア比較・人手聴取）の結果:

- FLEURS ja の CER 6.56%→**4.11%**（有意）、Common Voice ja は差なし。
- **自発発話（=本プロダクトの主用途）でローカル large-v3-turbo は本文を約3割欠落**し、Gemini は欠落しない（Deciders が聴取で確認）。
- `mode=VERBATIM` で日本語フィラー（えっと/あのう/ま）を保持する。
- 31 分を一括送信して 17 秒・末尾欠落なし。費用は実測 約 $0.21/音声時間。

コア価値「ニュアンスを残した思考整理」は素材の網羅性に依存する。欠落の無い高精度 STT を選べることは差別化（ニュアンス保持）に直結する。

## 決定

1. **`gemini` を STT プロバイダに追加する**（`SttProvider::Gemini` / `GeminiSttEngine`）。既定はローカルのまま（ADR-0021）。クラウドは明示選択時のみ・BYO 鍵（keyring `sttKey:gemini`）。
2. **`mode=VERBATIM` に固定する**。`SMART` はフィラー・言い淀み・言い直しを削除し、整形前の素材からニュアンスを失わせるため使わない（整形は QuickScribe の整形層が担う）。
3. **音声は Ogg Opus 24kbps を inlineData で送る**（`audio_save::encode_opus_bytes` を録音保存と共用）。WAV 比 約 1/10 で、inline 上限 100MB に対し約 6 時間まで一括送信できる（モデル上限 8 時間）。超過時は送信せず `E_CLOUD_STT_TOO_LARGE`。ADR-0016 の残課題「長尺(>~13分)の分割」は Gemini では不要になる。
4. **言語**は `languageCodes`（`ja`→`ja-JP`、他は素通し・未指定は自動判定）。**タイムスタンプ**要求時は `wordTimestamp=true` とし、単語時刻から文末単位で `[HH:MM:SS]` 行を組み立てる（ローカル `-t` と同じ体裁）。
5. **無料枠の警告を設定 UI に常時表示する**。Gemini API Additional Terms により無料枠（課金未設定）は入力が製品改善・人手レビューに使われる。日記音声は課金有効プロジェクトのキーに限るよう明示する（ADR-0016 の「各社は既定で学習利用しない」は Gemini 無料枠には当てはまらない）。

## 段階（ADR-0006: 最終スコープ不変・削らず順序付け）

- **Phase C-1（本ADRで実装）**: エンジン・VERBATIM 固定・Opus inline・言語・タイムスタンプ・無料枠警告・i18n 4 言語。
- **Phase C-2（後続）**: `customVocabulary`（用語補正辞書 #599 の語を最大 1000 語渡す。固有名詞「SaaS」等の誤りを解消）／`diarization`（話者特定 ON 時に 15 分以下で有効化し、ローカル sherpa を経由しない）／6 時間超の Files API 経路。
- **選択肢の精選（[ADR-0037](0037-stt-option-curation.md)）**: Deciders 指示により、STT 選択肢を「外部流出・外部サービス利用・精度・音声1時間あたり費用・GPU要否」の 5 軸で比較し、上位互換のある選択肢を省く。費用目安を UI に表示する。

## 結果・トレードオフ

- **Pro**: 主用途（自発発話）での欠落解消・フィラー保持・長尺一括・既存 Gemini 整形と同じ鍵/エンドポイント体系で実装が小さい。
- **Con/リスク**: 端末外送信（既定OFFで緩和）。無料枠の学習利用（警告で緩和）。LLM 系の**近義語置換**（例: 批判→非難）が少数ある → 評価基盤で監視する。モデル更新で挙動が変わりうる（モデル ID を固定し、変更はリリース毎に評価）。

## 考えが変わる条件

- VERBATIM で日本語フィラーが削除されるよう挙動が変わった → 採用見直し。
- 近義語置換が整形のニュアンス保持評価（ADR-0024 第三スライス）で有意な害と判明 → 既定推奨から外す。
- #799 の修正でローカルの欠落が解消し、精度差が CI 内に収まった → 推奨の位置付けを再評価（選択肢自体は残す）。
- Gemini API の無料枠・有料枠のデータ方針が変わった（point-in-time 2026-12）→ 警告文と推奨を更新。
