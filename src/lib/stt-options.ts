// STT 選択肢の精選（ADR-0037）: 5 軸の目安・撤去済みプロバイダの移行・日本語のローカルモデル絞り込み。
// 「リッチすぎると簡便でなくなる」ため、軸の値は目安（i18n 済みの短い表記）に留める。
import { STT_PROVIDERS, type SttProvider } from "./constants";

/** ADR-0037 で撤去したクラウドSTT（上位互換あり）。保存値の移行と鍵の掃除にだけ使う。 */
export const REMOVED_STT_PROVIDERS = ["groq", "openai", "deepgram", "azure"] as const;

/** 選択肢ごとの 5 軸の目安。値は i18n キー（settings.stt_axes.*）か数値。 */
export interface SttAxes {
  /** 音声が端末外へ出るか。 */
  offDevice: boolean;
  /** 外部サービスを使うか。 */
  external: boolean;
  /** 日本語 CER(%)。自前計測（FLEURS ja・読み上げ・N=100 / docs/research/gemini-transcribe-evaluation.md）。 */
  cerJa: number;
  /** 音声1時間あたり費用の i18n キー（処理時間ではない）。 */
  costKey: string;
  /** GPU の要否の i18n キー。 */
  gpuKey: string;
}

export const STT_AXES: Record<SttProvider, SttAxes> = {
  local: {
    offDevice: false,
    external: false,
    cerJa: 6.6,
    costKey: "settings.stt_axes.cost_free",
    gpuKey: "settings.stt_axes.gpu_optional",
  },
  gemini: {
    offDevice: true,
    external: true,
    cerJa: 4.1,
    costKey: "settings.stt_axes.cost_gemini",
    gpuKey: "settings.stt_axes.gpu_none",
  },
};

/**
 * 保存済みの STT プロバイダが撤去済みならその名前を返す（一度だけの通知用）。
 * @param saved localStorage の sttProvider 値（未保存は null）。
 * @returns 撤去済みプロバイダ名、該当しなければ null。
 */
export function removedSttProvider(saved: string | null): string | null {
  if (!saved) return null;
  const v = saved.trim().toLowerCase();
  if ((STT_PROVIDERS as string[]).includes(v)) return null;
  return (REMOVED_STT_PROVIDERS as readonly string[]).includes(v) ? v : null;
}

/** 日本語で表示するローカルモデル（ADR-0037: 他の 4 軸が同じで精度が上回る turbo に絞る）。 */
export const JA_LOCAL_MODELS = ["large-v3-turbo"];

/**
 * 言語に応じて表示するローカル whisper モデルを絞り込む。日本語は turbo のみ、他言語は ADR-0022 の
 * カタログのまま。カタログに turbo が無い場合は絞り込まない（空の選択肢を作らない）。
 * @param models バックエンドのモデル一覧。
 * @param lang 言語コード（例 "ja"）。
 */
export function visibleWhisperModels<T extends { id: string }>(models: T[], lang: string): T[] {
  if (lang !== "ja") return models;
  const only = models.filter((m) => JA_LOCAL_MODELS.includes(m.id));
  return only.length > 0 ? only : models;
}
