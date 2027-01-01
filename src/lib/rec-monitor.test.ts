import { describe, it, expect } from "vitest";
import {
  METER_FLOOR_DB,
  levelPercent,
  isWarning,
  monitorWarnings,
  type SourceMonitor,
} from "./rec-monitor";

const src = (over: Partial<SourceMonitor> = {}): SourceMonitor => ({
  role: "mic",
  device: "Mic",
  status: "ok",
  rmsDb: -30,
  peakDb: -20,
  ...over,
});

describe("levelPercent（dBFS → メーター幅）", () => {
  it("床以下は 0、0 dBFS 以上は 100", () => {
    expect(levelPercent(METER_FLOOR_DB)).toBe(0);
    expect(levelPercent(-100)).toBe(0);
    expect(levelPercent(0)).toBe(100);
    expect(levelPercent(6)).toBe(100);
  });
  it("床と 0 の間は線形", () => {
    expect(levelPercent(METER_FLOOR_DB / 2)).toBe(50);
  });
  it("NaN は 0", () => {
    expect(levelPercent(Number.NaN)).toBe(0);
  });
});

describe("isWarning（警告として目立たせる状態）", () => {
  it("ok 以外は警告", () => {
    expect(isWarning("ok")).toBe(false);
    expect(isWarning("silent")).toBe(true);
    expect(isWarning("reconnecting")).toBe(true);
    expect(isWarning("lost")).toBe(true);
  });
});

describe("monitorWarnings（警告の i18n キーとソース役割）", () => {
  it("警告のあるソースだけを順に返す", () => {
    const out = monitorWarnings([
      src({ role: "mic", status: "ok" }),
      src({ role: "system", status: "silent" }),
    ]);
    expect(out).toEqual([{ role: "system", key: "monitor.warn_silent" }]);
  });
  it("lost / reconnecting は専用キー", () => {
    const out = monitorWarnings([
      src({ role: "mic", status: "lost" }),
      src({ role: "system", status: "reconnecting" }),
    ]);
    expect(out.map((w) => w.key)).toEqual(["monitor.warn_lost", "monitor.warn_reconnecting"]);
  });
  it("空なら空", () => {
    expect(monitorWarnings([])).toEqual([]);
  });
});
