// 録音中のライブ監視（ADR-0038 決定3）の純ロジック。
// バックエンドが約100msごとに `rec-monitor` イベントで送る各ソースのレベル・デバイス名・状態を
// 表示用に変換する（メーター幅・警告の判定）。

/** ソースの状態（バックエンド capture::monitor と一致）。 */
export type SourceStatus = "ok" | "silent" | "reconnecting" | "lost";

/** ソースの役割（マイク=自分 / システム音=相手）。 */
export type SourceRole = "mic" | "system";

/** 1 ソース分の監視値（`rec-monitor` の sources 要素）。 */
export interface SourceMonitor {
  role: SourceRole;
  device: string;
  status: SourceStatus;
  rmsDb: number;
  peakDb: number;
}

/** `rec-monitor` イベントのペイロード。 */
export interface MonitorSnapshot {
  sources: SourceMonitor[];
}

/** メーターの下端（dBFS）。これ以下は 0%。話し声は概ね -40〜-10 dBFS に収まる。 */
export const METER_FLOOR_DB = -60;

/**
 * dBFS をメーター幅（0〜100%）へ写す（線形 dB 目盛り）。
 * @param db dBFS（0 が最大）。
 * @returns 0〜100 の整数ではない百分率。
 */
export function levelPercent(db: number): number {
  if (Number.isNaN(db)) return 0;
  const p = ((db - METER_FLOOR_DB) / -METER_FLOOR_DB) * 100;
  return Math.min(100, Math.max(0, p));
}

/**
 * 警告として目立たせる状態か（ok 以外）。
 * @param status ソースの状態。
 * @returns 警告なら true。
 */
export function isWarning(status: SourceStatus): boolean {
  return status !== "ok";
}

/** 警告 1 件（どのソースの・どの文言か）。 */
export interface MonitorWarning {
  role: SourceRole;
  key: string;
}

/**
 * 警告のあるソースについて、表示する文言の i18n キーを返す。
 * @param sources 監視値。
 * @returns 警告（ソース順）。
 */
export function monitorWarnings(sources: SourceMonitor[]): MonitorWarning[] {
  return sources
    .filter((s) => isWarning(s.status))
    .map((s) => ({ role: s.role, key: `monitor.warn_${s.status}` }));
}
