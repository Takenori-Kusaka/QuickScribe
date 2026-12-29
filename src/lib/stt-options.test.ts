import { describe, expect, it } from "vitest";
import {
  REMOVED_STT_PROVIDERS,
  STT_AXES,
  removedSttProvider,
  visibleWhisperModels,
} from "./stt-options";
import { STT_PROVIDERS } from "./constants";

describe("stt-options (ADR-0037)", () => {
  it("選択肢はローカルと Gemini の 2 つだけ", () => {
    expect(STT_PROVIDERS).toEqual(["local", "gemini"]);
  });

  it("撤去済みプロバイダの保存値を検出する（大文字小文字・空白を許容）", () => {
    for (const p of REMOVED_STT_PROVIDERS) expect(removedSttProvider(p)).toBe(p);
    expect(removedSttProvider(" Azure ")).toBe("azure");
    expect(removedSttProvider("local")).toBeNull();
    expect(removedSttProvider("gemini")).toBeNull();
    expect(removedSttProvider(null)).toBeNull();
    expect(removedSttProvider("unknown")).toBeNull();
  });

  it("5 軸: ローカルは端末内・外部なし・無料、Gemini は端末外・外部あり", () => {
    expect(STT_AXES.local).toMatchObject({ offDevice: false, external: false });
    expect(STT_AXES.gemini).toMatchObject({ offDevice: true, external: true });
    expect(STT_AXES.gemini.cerJa).toBeLessThan(STT_AXES.local.cerJa);
  });

  it("日本語ではローカルモデルを large-v3-turbo のみに絞る", () => {
    const models = [{ id: "tiny" }, { id: "base" }, { id: "large-v3-turbo" }];
    expect(visibleWhisperModels(models, "ja").map((m) => m.id)).toEqual(["large-v3-turbo"]);
    expect(visibleWhisperModels(models, "en")).toEqual(models);
  });

  it("turbo がカタログに無ければ絞り込まない（空の選択肢を作らない）", () => {
    const models = [{ id: "base" }];
    expect(visibleWhisperModels(models, "ja")).toEqual(models);
  });
});
