// @vitest-environment jsdom
import { describe, it, expect, beforeEach } from "vitest";
import {
  readSettings,
  writeSettings,
  SETTINGS_VERSION,
  type AppSettings,
} from "./settings-persist";

beforeEach(() => localStorage.clear());

describe("readSettings", () => {
  it("空の localStorage では既定値を返す（ローカルファースト / ADR-0021）", () => {
    const s = readSettings("en");
    expect(s.provider).toBe("ollama");
    expect(s.recordMode).toBe("toggle");
    expect(s.includeTimestamps).toBe(true);
    expect(s.keepText).toBe(true);
    expect(s.saveAudio).toBe(true);
    expect(s.audioFormat).toBe("opus");
    expect(s.outputFormat).toBe("txt");
    expect(s.whisperModel).toBe("base");
    expect(s.awsRegion).toBe("us-east-1");
    expect(s.awsAuthMode).toBe("sigv4");
    expect(s.taskbarWidget).toBe(true);
    expect(s.inputDeviceKind).toBe("input");
    expect(s.nudgeEnabled).toBe(false); // 習慣ナッジは opt-in（既定OFF / #58）
    expect(s.sttDiarize).toBe(false); // 話者特定は opt-in（既定OFF / ADR-0031）
    expect(s.customStyles).toEqual([]);
    // 出力言語の既定は引数（起動時UI言語）。
    expect(s.outputLang).toBe("en");
  });

  it("保存値を読み、settingsVersion を記録する", () => {
    localStorage.setItem("provider", "anthropic");
    localStorage.setItem("saveAudio", "false");
    localStorage.setItem("saveDir", "/x");
    const s = readSettings("ja");
    expect(s.provider).toBe("anthropic");
    expect(s.saveAudio).toBe(false);
    expect(s.saveDir).toBe("/x");
    expect(localStorage.getItem("settingsVersion")).toBe(String(SETTINGS_VERSION));
  });

  it("破損した enum 値は既定へクランプする", () => {
    localStorage.setItem("provider", "bogus");
    localStorage.setItem("audioFormat", "flac");
    localStorage.setItem("outputFormat", "xml");
    localStorage.setItem("awsAuthMode", "weird");
    const s = readSettings("ja");
    // 破損 provider はローカルファースト(ollama)へ寄せる（ADR-0021）。
    expect(s.provider).toBe("ollama");
    expect(s.audioFormat).toBe("opus");
    expect(s.outputFormat).toBe("txt");
    expect(s.awsAuthMode).toBe("sigv4");
  });

  it("whisperModel の既定は日本語UIで large-v3-turbo、他は base（ADR-0025）", () => {
    expect(readSettings("ja").whisperModel).toBe("large-v3-turbo");
    expect(readSettings("en").whisperModel).toBe("base");
  });

  it("撤去済みSTTプロバイダ(ADR-0037)の保存値はローカルへ戻す", () => {
    for (const p of ["groq", "openai", "deepgram", "azure"]) {
      localStorage.setItem("sttProvider", p);
      expect(readSettings("ja").sttProvider).toBe("local");
    }
  });

  it("offlineMode=true はクラウド設定を無視しローカルへ固定する", () => {
    localStorage.setItem("offlineMode", "true");
    localStorage.setItem("provider", "openai");
    localStorage.setItem("sttProvider", "gemini");
    const s = readSettings("ja");
    expect(s.offlineMode).toBe(true);
    expect(s.provider).toBe("ollama");
    expect(s.sttProvider).toBe("local");
  });

  it("offlineMode=true でも provider が既にローカルならそのまま", () => {
    localStorage.setItem("offlineMode", "true");
    localStorage.setItem("provider", "ollama");
    const s = readSettings("ja");
    expect(s.offlineMode).toBe(true);
    expect(s.provider).toBe("ollama");
    expect(s.sttProvider).toBe("local");
  });

  it("customStyles を読み、破損 JSON は空配列", () => {
    localStorage.setItem(
      "customStyles",
      JSON.stringify([{ id: "a", label: "L", instruction: "I" }]),
    );
    expect(readSettings("ja").customStyles).toEqual([{ id: "a", label: "L", instruction: "I" }]);
    localStorage.setItem("customStyles", "{壊れ");
    expect(readSettings("ja").customStyles).toEqual([]);
  });

  it("未知の refineStyle は structured へフォールバック", () => {
    localStorage.setItem("refineStyle", "nonexistent");
    expect(readSettings("ja").refineStyle).toBe("structured");
  });
});

describe("writeSettings", () => {
  const base: AppSettings = {
    provider: "anthropic",
    sttUseGpu: true,
    sttDiarize: true,
    resolvedModel: {
      gemini: "",
      anthropic: "",
      openai: "",
      ollama: "",
      bedrock: "",
      "claude-aws": "",
    },
    recordShortcut: "X",
    recordMode: "momentary",
    includeTimestamps: false,
    autoPipeline: true,
    keepText: false,
    saveAudio: true,
    audioFormat: "wav",
    saveDir: "/d",
    outputFormat: "md",
    refineStyle: "verbatim",
    translateOutput: true,
    outputLang: "es",
    openaiBaseUrl: "http://localhost:4000",
    sttProvider: "gemini",
    offlineMode: false,
    sttModel: "m",
    whisperModel: "large-v3-turbo",
    customStyles: [],
    awsRegion: "eu-west-1",
    awsWorkspaceId: "w",
    awsAuthMode: "apikey",
    bedrockModel: "b",
    taskbarWidget: false,
    inputDevice: "dev",
    inputDeviceKind: "loopback",
    nudgeEnabled: true,
    proxyMode: "manual",
    proxyUrl: "http://proxy.test:8080",
    insecureTls: true,
  };

  it("フォーム項目を localStorage へ書き戻す", () => {
    writeSettings(base);
    expect(localStorage.getItem("provider")).toBe("anthropic");
    expect(localStorage.getItem("audioFormat")).toBe("wav");
    expect(localStorage.getItem("recordMode")).toBe("momentary");
    expect(localStorage.getItem("taskbarWidget")).toBe("false");
    expect(localStorage.getItem("outputLang")).toBe("es");
    expect(localStorage.getItem("openaiBaseUrl")).toBe("http://localhost:4000");
    expect(localStorage.getItem("nudgeEnabled")).toBe("true");
    expect(localStorage.getItem("sttDiarize")).toBe("true");
    expect(localStorage.getItem("proxyMode")).toBe("manual");
    expect(localStorage.getItem("proxyUrl")).toBe("http://proxy.test:8080");
    expect(localStorage.getItem("insecureTls")).toBe("true");
  });

  it("write→read のラウンドトリップで主要値が保たれる", () => {
    writeSettings(base);
    const s = readSettings("ja");
    expect(s.provider).toBe("anthropic");
    expect(s.recordMode).toBe("momentary");
    expect(s.audioFormat).toBe("wav");
    expect(s.outputFormat).toBe("md");
    expect(s.sttProvider).toBe("gemini");
    expect(s.awsAuthMode).toBe("apikey");
    expect(s.taskbarWidget).toBe(false);
    expect(s.sttDiarize).toBe(true);
    expect(s.proxyMode).toBe("manual");
    expect(s.proxyUrl).toBe("http://proxy.test:8080");
    expect(s.insecureTls).toBe(true);
  });
});
