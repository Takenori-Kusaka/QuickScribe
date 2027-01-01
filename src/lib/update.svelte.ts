// 自動アップデート（起動時に非同期チェック→利用者の同意後にDL・インストール→再起動 / #392）。
// 同意なしにインストールしない: Windows ではインストール時にアプリが終了するため、
// 録音中や検証用ビルドを勝手に置き換えないよう、必ず確認を挟む。
// Svelte5 runes モジュール。UI から独立した更新ドメインの状態と操作を集約する。
import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { errorText, type Translator } from "./errors";

export type UpdateState = "idle" | "available" | "downloading" | "ready";

/** 更新ドメインの状態モジュールを生成する。翻訳関数 `t`（svelte-i18n の $_）を注入する。 */
export function createUpdater(t: Translator) {
  let updateState = $state<UpdateState>("idle");
  let updateVersion = $state<string>("");
  let updatePct = $state<number>(0);
  let updateMsg = $state<string>("");
  let pending: Update | null = null;

  /** 更新を確認し、あれば確認待ち(available)にする。manual=true のときだけ結果メッセージを表示する。 */
  async function checkForUpdate(manual = false) {
    try {
      updateMsg = manual ? t("update.checking") : "";
      const update = await check();
      if (!update) {
        updateMsg = manual ? t("update.latest") : "";
        return;
      }
      updateMsg = "";
      pending = update;
      updateVersion = update.version;
      updateState = "available";
    } catch (e) {
      console.error("update check failed", e);
      updateMsg = manual ? t("update.check_failed", { values: { detail: errorText(e, t) } }) : "";
    }
  }

  /** 利用者の同意を受けてダウンロード・インストールする（確認待ちでなければ何もしない）。 */
  async function install() {
    const update = pending;
    if (!update || updateState !== "available") return;
    updateMsg = "";
    updateState = "downloading";
    updatePct = 0;
    let downloaded = 0;
    let total = 0;
    try {
      await update.downloadAndInstall((event) => {
        if (event.event === "Started") {
          total = event.data.contentLength ?? 0;
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
          updatePct = total > 0 ? Math.round((downloaded / total) * 100) : 0;
        }
      });
      updateState = "ready";
    } catch (e) {
      console.error("update install failed", e);
      updateState = "available";
      updateMsg = t("update.install_failed", { values: { detail: errorText(e, t) } });
    }
  }

  /** 確認を閉じる（今回は更新しない。次回起動時に再度確認する）。 */
  function dismiss() {
    if (updateState !== "available") return;
    pending = null;
    updateState = "idle";
    updateMsg = "";
  }

  async function restartNow() {
    await relaunch();
  }

  return {
    get updateState() {
      return updateState;
    },
    get updateVersion() {
      return updateVersion;
    },
    get updatePct() {
      return updatePct;
    },
    get updateMsg() {
      return updateMsg;
    },
    checkForUpdate,
    install,
    dismiss,
    restartNow,
  };
}
