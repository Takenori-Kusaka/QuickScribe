// @vitest-environment jsdom
// 録音中のライブ監視表示（ADR-0038 決定3 / 仕様 B4・D9）のコンポーネントテスト。
import { describe, it, expect, beforeAll } from "vitest";
import { render, screen } from "@testing-library/svelte";
import { locale } from "svelte-i18n";
import "./i18n";
import RecordingMonitor from "./RecordingMonitor.svelte";
import type { SourceMonitor } from "./rec-monitor";

beforeAll(() => {
  locale.set("ja");
});

const mic: SourceMonitor = {
  role: "mic",
  device: "USB Mic",
  status: "ok",
  rmsDb: -30,
  peakDb: -15,
};
const sys: SourceMonitor = {
  role: "system",
  device: "Speakers",
  status: "ok",
  rmsDb: -100,
  peakDb: -100,
};

describe("RecordingMonitor", () => {
  it("ソースごとにメーター・デバイス名・状態を表示する", () => {
    render(RecordingMonitor, { sources: [mic, sys], dual: false });
    const meters = screen.getAllByRole("meter");
    expect(meters).toHaveLength(2);
    expect(meters[0]).toHaveAttribute("aria-valuenow", "75");
    expect(meters[1]).toHaveAttribute("aria-valuenow", "0");
    expect(screen.getByText("USB Mic")).toBeInTheDocument();
    expect(screen.getByText("Speakers")).toBeInTheDocument();
    expect(screen.getByText("マイク")).toBeInTheDocument();
    expect(screen.getByText("システム音")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("silent / reconnecting / lost は警告を出す", () => {
    render(RecordingMonitor, {
      sources: [
        { ...mic, status: "silent" },
        { ...sys, status: "reconnecting" },
      ],
      dual: false,
    });
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("信号がありません");
    expect(alert).toHaveTextContent("再接続");
  });

  it("lost は接続確認を促す", () => {
    render(RecordingMonitor, { sources: [{ ...sys, status: "lost" }], dual: false });
    expect(screen.getByRole("alert")).toHaveTextContent("見つかりません");
  });

  it("別トラック録音ではヘッドホンを推奨する", () => {
    render(RecordingMonitor, { sources: [mic, sys], dual: true });
    expect(screen.getByText(/ヘッドホン/)).toBeInTheDocument();
  });

  it("別トラック以外ではヘッドホン推奨を出さない", () => {
    render(RecordingMonitor, { sources: [mic], dual: false });
    expect(screen.queryByText(/ヘッドホン/)).not.toBeInTheDocument();
  });

  it("最初の監視値が届くまでは確認中を表示する", () => {
    render(RecordingMonitor, { sources: [], dual: false });
    expect(screen.getByText(/確認しています/)).toBeInTheDocument();
  });
});
