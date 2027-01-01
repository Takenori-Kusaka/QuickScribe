<script lang="ts">
  // 録音中のライブ監視（ADR-0038 決定3）。ソースごとにレベルメーター・デバイス名・状態を出し、
  // 信号なし/再接続中/見失いは警告として目立たせる。「本当に録れているか」をその場で確かめられる
  // ようにし、テスト録音を不要にする。別トラック録音ではヘッドホンを推奨する（エコー対策）。
  import { _ } from "svelte-i18n";
  import { levelPercent, monitorWarnings, type SourceMonitor } from "./rec-monitor";

  let { sources, dual }: { sources: SourceMonitor[]; dual: boolean } = $props();

  const warnings = $derived(monitorWarnings(sources));
</script>

<section class="rec-monitor" aria-label={$_("monitor.title")} data-testid="rec-monitor">
  {#if sources.length === 0}
    <p class="waiting">{$_("monitor.waiting")}</p>
  {:else}
    {#each sources as s (s.role)}
      <div class="source" class:warn={s.status !== "ok"}>
        <span class="role">{$_(`monitor.role_${s.role}`)}</span>
        <div
          class="meter"
          role="meter"
          aria-label={$_(`monitor.role_${s.role}`)}
          aria-valuemin="0"
          aria-valuemax="100"
          aria-valuenow={Math.round(levelPercent(s.peakDb))}
        >
          <div class="rms" style:width="{levelPercent(s.rmsDb)}%"></div>
          <div class="peak" style:left="{levelPercent(s.peakDb)}%"></div>
        </div>
        <span class="status status-{s.status}">{$_(`monitor.status_${s.status}`)}</span>
        <span class="device" title={s.device}>{s.device}</span>
      </div>
    {/each}
  {/if}
  {#if warnings.length > 0}
    <div class="warnings" role="alert">
      {#each warnings as w (w.role)}
        <p>{$_(w.key, { values: { source: $_(`monitor.role_${w.role}`) } })}</p>
      {/each}
    </div>
  {/if}
  {#if dual}
    <p class="hint">{$_("monitor.headphones_hint")}</p>
  {/if}
</section>

<style>
  .rec-monitor {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
    margin: 0.5rem 0;
    padding: 0.5rem 0.75rem;
    border: 1px solid color-mix(in srgb, currentColor 15%, transparent);
    border-radius: 8px;
    font-size: 0.85rem;
  }
  .source {
    display: grid;
    grid-template-columns: 6.5em 1fr auto;
    grid-template-areas:
      "role meter status"
      "device device device";
    align-items: center;
    column-gap: 0.5rem;
  }
  .role {
    grid-area: role;
    font-weight: 600;
  }
  .meter {
    grid-area: meter;
    position: relative;
    height: 0.6rem;
    border-radius: 3px;
    background: color-mix(in srgb, currentColor 10%, transparent);
    overflow: hidden;
  }
  .rms {
    height: 100%;
    background: seagreen;
    transition: width 90ms linear;
  }
  .peak {
    position: absolute;
    top: 0;
    width: 2px;
    height: 100%;
    background: color-mix(in srgb, seagreen 60%, black);
  }
  .status {
    grid-area: status;
    font-size: 0.8rem;
  }
  .status-silent,
  .status-reconnecting {
    color: color-mix(in srgb, darkorange 78%, black);
  }
  .status-lost {
    color: color-mix(in srgb, crimson 75%, black);
  }
  .device {
    grid-area: device;
    opacity: 0.7;
    font-size: 0.78rem;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .warnings {
    padding: 0.3rem 0.5rem;
    border-radius: 6px;
    background: color-mix(in srgb, darkorange 16%, transparent);
    color: color-mix(in srgb, darkorange 78%, black);
  }
  .warnings p,
  .hint,
  .waiting {
    margin: 0;
  }
  .hint,
  .waiting {
    opacity: 0.8;
    font-size: 0.8rem;
  }
</style>
