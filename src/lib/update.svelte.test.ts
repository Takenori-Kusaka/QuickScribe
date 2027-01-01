import { describe, it, expect, vi, beforeEach } from "vitest";
import { flushSync } from "svelte";

const checkMock = vi.fn();
const relaunchMock = vi.fn();
vi.mock("@tauri-apps/plugin-updater", () => ({ check: (...a: unknown[]) => checkMock(...a) }));
vi.mock("@tauri-apps/plugin-process", () => ({
  relaunch: (...a: unknown[]) => relaunchMock(...a),
}));

import { createUpdater } from "./update.svelte";

// key をそのまま返す翻訳器（メッセージ内容は関心外）。
const t = (key: string) => key;

beforeEach(() => {
  checkMock.mockReset();
  relaunchMock.mockReset();
});

describe("createUpdater", () => {
  it("初期状態は idle", () => {
    const u = createUpdater(t);
    expect(u.updateState).toBe("idle");
    expect(u.updateMsg).toBe("");
  });

  it("更新なし(manual)は最新メッセージを出す", async () => {
    checkMock.mockResolvedValueOnce(null);
    const u = createUpdater(t);
    await u.checkForUpdate(true);
    flushSync();
    expect(u.updateMsg).toBe("update.latest");
    expect(u.updateState).toBe("idle");
  });

  it("更新なし(自動)はメッセージを出さない", async () => {
    checkMock.mockResolvedValueOnce(null);
    const u = createUpdater(t);
    await u.checkForUpdate(false);
    flushSync();
    expect(u.updateMsg).toBe("");
  });

  it("更新ありは確認待ち(available)になり、同意前にはダウンロードもインストールもしない", async () => {
    const downloadAndInstall = vi.fn();
    checkMock.mockResolvedValueOnce({ version: "1.2.3", downloadAndInstall });
    const u = createUpdater(t);
    await u.checkForUpdate();
    flushSync();
    expect(u.updateVersion).toBe("1.2.3");
    expect(u.updateState).toBe("available");
    expect(downloadAndInstall).not.toHaveBeenCalled();
  });

  it("install は DL 進捗→ready、version を保つ", async () => {
    const update = {
      version: "1.2.3",
      downloadAndInstall: async (cb: (e: unknown) => void) => {
        cb({ event: "Started", data: { contentLength: 100 } });
        cb({ event: "Progress", data: { chunkLength: 50 } });
      },
    };
    checkMock.mockResolvedValueOnce(update);
    const u = createUpdater(t);
    await u.checkForUpdate();
    await u.install();
    flushSync();
    expect(u.updateVersion).toBe("1.2.3");
    expect(u.updatePct).toBe(50);
    expect(u.updateState).toBe("ready");
  });

  it("contentLength 不明・未知イベントでも進捗 0% のまま ready になる", async () => {
    const update = {
      version: "2.0.0",
      downloadAndInstall: async (cb: (e: unknown) => void) => {
        cb({ event: "Started", data: {} }); // contentLength なし → total 0
        cb({ event: "Progress", data: { chunkLength: 10 } }); // total 0 → pct 0
        cb({ event: "Finished" }); // Started/Progress 以外は無視
      },
    };
    checkMock.mockResolvedValueOnce(update);
    const u = createUpdater(t);
    await u.checkForUpdate();
    await u.install();
    flushSync();
    expect(u.updatePct).toBe(0);
    expect(u.updateState).toBe("ready");
  });

  it("install 失敗は available に戻り install_failed を出す", async () => {
    const update = {
      version: "1.2.3",
      downloadAndInstall: async () => {
        throw new Error("sig");
      },
    };
    checkMock.mockResolvedValueOnce(update);
    const u = createUpdater(t);
    await u.checkForUpdate();
    await u.install();
    flushSync();
    expect(u.updateState).toBe("available");
    expect(u.updateMsg).toBe("update.install_failed");
  });

  it("install は確認待ちでないときは何もしない", async () => {
    const u = createUpdater(t);
    await u.install();
    flushSync();
    expect(u.updateState).toBe("idle");
  });

  it("dismiss は確認を閉じ、インストールしない", async () => {
    const downloadAndInstall = vi.fn();
    checkMock.mockResolvedValueOnce({ version: "1.2.3", downloadAndInstall });
    const u = createUpdater(t);
    await u.checkForUpdate();
    u.dismiss();
    flushSync();
    expect(u.updateState).toBe("idle");
    expect(downloadAndInstall).not.toHaveBeenCalled();
  });

  it("失敗(自動)はメッセージを出さない", async () => {
    checkMock.mockRejectedValueOnce(new Error("net"));
    const u = createUpdater(t);
    await u.checkForUpdate(false);
    flushSync();
    expect(u.updateMsg).toBe("");
    expect(u.updateState).toBe("idle");
  });

  it("失敗(manual)は check_failed を出す", async () => {
    checkMock.mockRejectedValueOnce(new Error("net"));
    const u = createUpdater(t);
    await u.checkForUpdate(true);
    flushSync();
    expect(u.updateMsg).toBe("update.check_failed");
  });

  it("restartNow は relaunch を呼ぶ", async () => {
    relaunchMock.mockResolvedValueOnce(undefined);
    const u = createUpdater(t);
    await u.restartNow();
    expect(relaunchMock).toHaveBeenCalledTimes(1);
  });
});
