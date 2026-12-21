# S2.4 クラウドSTT（Phase A: Groq/OpenAI） — requirements

> Status: Draft (2026-06-27) / 対象 Issue: #25（Epic E2）/ [ADR-0016](../../adr/0016-cloud-stt-providers.md)
> 一次情報: [cloud-stt-providers.md](../../research/sources/cloud-stt-providers.md)。記法: 軽量BDD＋EARS。

## ユビキタス言語
- **クラウドSTT**: 音声を端末外のAPIへ送って文字起こしする選択肢。既定はローカル whisper（プライバシー）。
- **OpenAI互換エンジン**: Groq/OpenAI を同一multipart形状で扱う `OpenAiCompatibleSttEngine`。

## 受入基準（EARS）
- **R1（state・既定）**: While the STT provider is unset/local, the system shall transcribe with local whisper（音声は端末外に出ない）。
- **R2（event）**: When the user selects Groq/OpenAI and provides an API key, the system shall send WAV(16k mono PCM16) to that provider and use the `.text` response.
- **R3（unwanted）**: If the API key is empty, then the system shall return a clear error（送信しない）。
- **R4（ubiquitous・コスト回避）**: While using a cloud provider, the system shall not download the local whisper model（不要なDLをしない）。
- **R5（ubiquitous・透明性）**: The settings UI shall warn that cloud STT sends audio off-device and link/мention provider data policy.
- **R6（unwanted）**: If the provider returns an HTTP error, then the system shall surface the status and a short detail.

## BDD 例
```gherkin
Scenario: ローカル既定 (R1)
  Given STTプロバイダ未設定
  When 録音→停止
  Then ローカルwhisperで文字起こしされ、音声は外部送信されない

Scenario: Groqで文字起こし (R2,R4)
  Given Groqを選びAPIキーを入力
  When 録音→停止
  Then 16k mono WAVがGroqへ送られ .text が文字起こし結果になる（whisperモデルDLは発生しない）
```

## テストリスト（実装済み・stt.rs）
- [x] `engine_for` 全域性（local/groq/openai/未知）
- [x] `is_cloud_provider` 分類（実装済みのみ true、未実装はfalse=ローカル扱い）
- [x] `encode_wav_16k_mono` が RIFF/WAVE ヘッダ＋PCM16 長さ
- [ ] 実機: 実キーでGroq/OpenAIに送って日本語が返る（CIでは鍵なし＝不可、手動）

## Phase B（実装済み）: Deepgram / Azure
- Deepgram: `POST v1/listen?model=nova-3&language=ja&smart_format=true&mip_opt_out=true`・`Token`認証・生WAV本文・`results.channels[0].alternatives[0].transcript`。
- Azure: `transcribe?api-version=2025-10-15`・`Ocp-Apim-Subscription-Key`・multipart(audio＋definition `{"locales":["ja-JP"]}`)・`combinedPhrases[0].text`。リソース名を設定UIで入力。
- 共通: `read_json_response` でHTTPエラーを状態＋短い詳細にして surface（R6）。

## 範囲（ADR-0006: 段階）
- Phase A: Groq + OpenAI（OpenAI互換1パス）。Phase B: Deepgram + Azure。**S2.4の主要スコープ完了。**
- 長尺(>~13分=25MB超 ※Groq/OpenAI)のOpus/分割は後続（Deepgram 2GB/Azure 500MBは余裕）。

## Phase C（ADR-0036）: Gemini Transcribe
- **R7（event）**: When the user selects Gemini and provides an API key, the system shall send the audio as Ogg Opus (24kbps) inlineData to `models/gemini-transcribe-1:generateContent` with `audioTranscriptionConfig.mode=VERBATIM` and use `parts[].audioTranscription.text`.
- **R8（ubiquitous・ニュアンス保持）**: The system shall never request `SMART` mode（フィラー・言い淀みを削除させない）。
- **R9（unwanted）**: If the base64 audio exceeds 100MB, then the system shall not send it and return `E_CLOUD_STT_TOO_LARGE`.
- **R10（event）**: When timestamps are requested, the system shall request `wordTimestamp` and emit `[HH:MM:SS]` lines split at sentence ends.
- **R11（ubiquitous・透明性）**: While Gemini is selected, the settings UI shall warn that the free tier may use submitted audio for product improvement and human review.

テスト（stt.rs）: `base64_matches_rfc4648_vectors` / `gemini_request_is_verbatim_with_bcp47_language` / `gemini_request_auto_language_and_timestamps` / `gemini_response_joins_parts_with_newline` / `gemini_response_timestamps_split_by_sentence` / `gemini_engine_http_paths`（モック）/ `gemini_engine_live`（手動・実キー, 2026-12-19 疎通確認済み）。

## 選択肢の精選（ADR-0037）
- **R12（ubiquitous）**: The STT provider options shall be exactly local and Gemini（Groq/OpenAI/Deepgram/Azure は撤去）。
- **R13（unwanted・移行）**: If the saved STT provider is a removed one, then the system shall switch it to local, persist local, and show a one-time dismissible notice naming the removed provider.
- **R14（unwanted・後方互換）**: If the backend receives a removed provider name, then it shall transcribe locally（端末外へ送信しない）。
- **R15（event・鍵の掃除）**: When the app first loads secrets after this change, the system shall delete keyring entries `sttKey:{groq,openai,deepgram,azure}` once.
- **R16（ubiquitous・透明性）**: The transcription settings shall show, for each option, estimates of: leaves device / external service / Japanese error rate (own measurement) / cost per audio hour / GPU.
- **R17（state）**: While the UI language is Japanese, the local model list shall show only large-v3-turbo（他言語は ADR-0022 のカタログのまま）。

テスト: `stt-options.test.ts`（R12/R13/R16/R17）・`settings-persist.test.ts`（撤去名→local）・`App.svelte.test.ts`（通知・閉じる・鍵削除1回・比較表・turbo のみ）・`stt.rs`（撤去名→Local、`is_cloud_provider` false）・`lib.rs` 貫通テストは Gemini モックへ移行。
