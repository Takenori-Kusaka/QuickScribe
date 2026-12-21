# ADR-0037: STT選択肢の精選（5軸・パレート）

- Status: Accepted（Deciders 承認 2026-12-20）
- Date: 2026-12-20
- Deciders: Takenori Kusaka
- 関連: [ADR-0016 クラウドSTT](0016-cloud-stt-providers.md)（一部 Superseded）/ [ADR-0036 Gemini Transcribe](0036-gemini-transcribe-cloud-stt.md) / [ADR-0022 モデルカタログ精選](0022-model-catalog-curation.md) / [ADR-0025 日本語既定モデル](0025-japanese-default-model-revision.md) / [ADR-0006 スコープ規律](0006-scope-completeness-policy.md) / [ADR-0017 設定スキーマ](0017-schema-versioning-and-migration.md)
- 根拠: [Gemini Transcribe 技術検証](../research/gemini-transcribe-evaluation.md)・各社一次情報（価格/データ方針/モデル、2026-12-19 時点）
- 対象: #798（stacked PR）

## 背景

ADR-0016 で Groq / OpenAI / Deepgram / Azure を、ADR-0036 で Gemini Transcribe をクラウドSTTに加えた。選択肢が増えるほど「どれを選べばよいか」が分からず、簡便さ（コア設計課題「リッチすぎると簡便でなくなる」）を損なう。Deciders は、利用者にとって意味のある 5 軸で比較し、**上位互換（他の選択肢がすべての軸で同等以上）がある選択肢は省く**方針を指示した。

## 5 軸と比較（2026-12-19 時点）

軸: ① 音声が端末外へ出るか ② 外部サービスを使うか ③ 日本語精度 ④ 音声1時間あたり費用（処理時間ではない）⑤ GPU の要否。

| 選択肢 | ① 端末外 | ② 外部 | ③ 日本語精度 | ④ $/音声h | ⑤ GPU |
|---|---|---|---|---|---|
| **ローカル large-v3-turbo** | なし | なし | FLEURS ja CER 6.6%（自前） | 0 | 任意（速度のみ） |
| ローカル tiny / base | なし | なし | turbo より明確に劣る（自前音読 CER 56.9% / 44.0%） | 0 | 任意 |
| **Gemini Transcribe 1** | あり（無料枠は学習・人手レビュー） | あり | **FLEURS ja CER 4.1%（自前・最良）** | ≈0.19–0.21（無料枠 0） | 不要 |
| Groq whisper-large-v3-turbo | あり | あり | ローカル turbo と同一重み（≈同等） | 0.04 | 不要 |
| OpenAI gpt-4o-transcribe | あり | あり | 日本語未公表（英語 AA では Gemini 未満）・**Deprecated** | 0.36 | 不要 |
| Deepgram nova-3 | あり（**既定で学習**、opt-out 可） | あり | 日本語未公表（英語 AA では Gemini 未満） | 0.258 | 不要 |
| Azure fast（標準） | あり | あり | 日本語未公表（英語 AA では Gemini 未満） | 0.36 | 不要 |
| Azure MAI-Transcribe-2 | あり | あり | 日本語未公表（英語 AA では Gemini 超） | 0.10（2026-12-31 までのプロモ） | 不要 |

GPU（⑤）は whisper の全モデルで「速度のみ」に効き精度は変わらないため、ローカルの選択肢を GPU 有無で分けない。

## 決定

1. **クラウドSTTは Gemini Transcribe のみ残し、Groq / OpenAI / Deepgram / Azure（標準）を撤去する。**
   - Groq: ローカル turbo と同一モデルで ①②④ が劣り ③⑤ が同等 → ローカルに支配される（唯一の利点は GPU の無い PC での速度＝5 軸外）。
   - OpenAI / Deepgram / Azure 標準: Gemini より高額で、日本語精度の公表値が無く英語ベンチでは Gemini 未満。OpenAI は提供元が Deprecated、Deepgram は既定で学習利用 → Gemini に支配されると判断。
2. **Azure MAI-Transcribe-2 は今は採用しない。** 日本語精度が未公表で、プロモ終了後の価格も不明。Deciders は 2026-12-21 に実測も見送ると決定した（再検討の条件は後述）。
3. **ローカルモデルは、日本語では large-v3-turbo のみ表示する。** tiny/base/small/medium は日本語で turbo に支配される。他言語は ADR-0022 のカタログを変えない。
4. **設定画面に 5 軸の目安を 2 行の小表で示す**（端末外送信・外部サービス・日本語の誤り率・音声1時間あたり費用・GPU）。精度は自前計測（読み上げ）である旨、費用は音声の長さあたりである旨を注記する。
5. **既存設定の移行**: 撤去済みプロバイダを保存していた利用者はローカルへ戻し（端末外送信をしない安全側）、一度だけ通知する。Rust 側も撤去名を `Local` へ解釈する。撤去済みプロバイダの鍵は keyring から一度だけ削除する（空文字保存＝削除の既存機構）。

## スコープ変更の扱い（ADR-0006）

本決定は機能の撤去を含むスコープ変更であり、Deciders の明示承認（2026-12-20）と本 ADR をもって行う。撤去は「重い・難しい」ためではなく、5 軸で上位互換が存在するためである。

## 結果・トレードオフ

- **Pro**: 選択が 2 択になり迷わない。端末外送信の経路が 1 社に減る（プライバシー面の説明・監査が簡潔）。保守対象の HTTP 経路が減る。
- **Con**: GPU の無い PC で速く・安く処理したい利用者（Groq / base）の選択肢が無くなる。日本語で Gemini を上回るクラウドが将来出ても、実測するまで提示できない。
- **未確認のまま判断した点**: OpenAI / Deepgram / Azure の日本語精度。英語ベンチと価格・データ方針からの推定である。

## 考えが変わる条件

- Azure MAI-Transcribe-2（または他社の新モデル）が日本語の自前計測（FLEURS ja N=100 のペア比較）で Gemini と同等以上かつ安価 → 追加、または Gemini と入れ替え。
- 速度（軸外）が利用継続の主要因と判明（例: GPU の無い PC で turbo の待ち時間が離脱要因）→ 速度軸を加えて再評価（Groq/base の復帰を含む）。
- Gemini API の価格・データ方針が変わった → 表の値と推奨を更新。
- 日本語以外の言語で turbo が他モデルを支配すると実測できた → 他言語のカタログも同様に精選。
