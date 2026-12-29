# Gemini Transcribe 1 技術検証 — ローカル large-v3-turbo との比較評価

- 実施日: 2026-12-16〜19
- 契機: Google「Gemini Transcribe 1 / Live 1」発表（2026-12-10, ITmedia NEWS 2026-12-11）
- 関連: [ADR-0016 クラウドSTT](../adr/0016-cloud-stt-providers.md) / [ADR-0024 評価基盤](../adr/0024-evaluation-redesign-cer-and-nuance.md) / [ADR-0025 日本語既定モデル](../adr/0025-japanese-default-model-revision.md) / [ADR-0021 ローカル既定](../adr/0021-local-first-defaults.md)
- 一次情報: [sources/gemini-transcribe.md](sources/gemini-transcribe.md)
- ツール: `scripts/asr_eval/transcribe_gemini.py` / `scripts/asr_eval/compare_cer.py`

## 問い（ADR-0007）

- **ジョブ**: 独白ジャーナルを録ったとき、言いよどみや脱線まで含めて「自分が実際に言ったこと」を取りこぼさず残したい。整形の知性はその素材の上でしか働かない。
- **意思決定**: Gemini Transcribe 1 をクラウドSTT選択肢に加える価値があるか（既定ローカルは変えない前提）。
- **反証条件**: 日本語で large-v3-turbo と差が無い／フィラーを削除する／長尺で欠落する／内容を捏造する、のいずれかなら導入価値は低い。

## 比較対象と条件

| 系 | 実体 |
|---|---|
| ローカル（現行推奨） | インストール済みアプリ v1.14 の CLI `quickscribe --transcribe <f> --model large-v3-turbo`（ggml q5_0・実アプリと同一パイプライン: チャンク分割/`no_context`/Vulkan GPU） |
| Gemini Transcribe 1 | `gemini-transcribe-1` / `generateContent` / `audioTranscriptionConfig{mode: VERBATIM, languageCodes: [ja-JP]}` / 音声は inlineData / **課金有効プロジェクト（学習利用なし）** |

ベースラインの妥当性: 同一 100+100 発話を CI（Linux CPU・`transcribe_integration`）でも実行し、CV 10.6% / FLEURS 6.7% とローカルCLI（10.4% / 6.6%）が一致することを確認（perf run 49673850201）。

## 結果 1 — 公開コーパス（読み上げ・ペア比較）

正規化は ADR-0024 のパイプライン（neologdn→NFKC→約物/空白除去、数字/かな吸収なし）。差はペア・ブートストラップ 95%CI。

| コーパス (N) | large-v3-turbo | Gemini Transcribe 1 | 差 (Gemini−local) 95%CI | 判定 |
|---|---|---|---|---|
| FLEURS ja test (100) | 6.56% | **4.11%** | −2.45pt [−3.53, −1.42] | **Gemini 有意に良い** |
| Common Voice ja test (100) | 10.39% | 9.30% | −1.09pt [−2.67, +0.53] | 差なし |

観察:
- ローカルの大誤り: 固有名詞・語彙の取り違え（例「シェンゲン圏」→「宣言権」、「ホテルの部屋」→「オテロのエア」、外来語のカナ化）。
- Gemini の「悪化」側の大半は**表記ゆれ**（かぶって/被って、おととい/一昨日、分かりました）で実害は小さい。
- ただし Gemini には**近義語への置換**が少数ある（行政府→米政府、批判→非難、発揮する→行使す）。LLM系特有の言い換えで、ニュアンス保持の観点では監視対象。

公表値との整合: Google 公表の FLEURS ja-JP CER 3.02%（正規化方法未開示）に対し、本評価 4.11%（N=100）。

## 結果 2 — 自発発話（実ジャーナル録音 3 本: 約 8 / 10 / 31 分）

参照文が無いため、(a) フィラー保持数、(b) フィラー除去後本文の相互包含率（`difflib` 一致文字数）、(c) 人手聴取で判定した。

| 録音 | フィラー数 local→Gemini | 本文文字数 local→Gemini | local が Gemini 本文を含む率 | Gemini が local 本文を含む率 |
|---|---|---|---|---|
| 約 8 分 | 4 → 15 | 1635 → 2148 | 70.2% | 92.2% |
| 約 10 分 | 1 → 13 | 2749 → 3634 | 72.1% | 95.3% |
| 約 31 分 | 13 → 64 | 8893 → 12321 | （未算出） | （未算出） |

- **人手聴取（Deciders, 31 分録音の 10:00–11:00）**: Gemini にのみ現れた文は**実際に発話されていた**。「右（Gemini）の方が圧倒的にちゃんと文字起こしできていた」。→ ローカルは自発発話の**本文を約 3 割落としている**（捏造ではなく欠落）。
- 固有語: 「SaaS」と発話 → local「図」/ Gemini「サズ」。どちらも誤りだが Gemini の方が近い（`customVocabulary` で解消見込み）。
- **フィラー**: VERBATIM で日本語の「えっと」「あのう」「ま」が保持される。コア価値（ニュアンス保持）と整合。

## 結果 3 — 長尺・話者分離・速度

| 項目 | 結果 |
|---|---|
| 31 分を inline 一括送信 | 成功（opus 5.8MB）。応答 **17.4 秒**（ローカル GPU 96 秒） |
| 末尾欠落 | なし。単語タイムスタンプ最終 1877.96s / 音声長 1878.99s |
| 話者分離（10 分・独白） | `spk:0` の 1 話者と正しく判定 |
| 短発話レイテンシ | 平均 0.8 秒/発話 |
| 費用 | 本評価全体で約 1 時間分 ≒ $0.2 |

## 結論

- **精度**: 読み上げで同等〜有意に良く、**自発発話（=本プロダクトの主用途）では本文欠落が無い点で決定的に優位**。
- **ニュアンス**: VERBATIM でフィラー保持。近義語置換は少数あり監視が必要。
- **長尺**: ADR-0016 の残課題（25MB/約13分上限の分割）を一括送信で解消できる。
- **プライバシー制約**: 無料枠（Unpaid Services）は入力が学習・人手レビューに使われる（Gemini API Additional Terms）。日記音声は**課金有効キー限定**で扱う必要がある。

## 派生した独立課題

- **ローカル large-v3-turbo が自発発話の約 3 割を欠落させる**。Gemini 導入と無関係に、既定（ローカル）経路のコア価値を損なう品質問題。原因候補: `no_context(true)`・チャンク境界・無音/低確信区間の skip（no_speech/logprob 閾値）。別 issue で調査する。
- ADR-0024 の評価セットは読み上げ中心で、この欠落を検出できていなかった。**自発発話の欠落率指標**（参照付き少量セット）が必要。
