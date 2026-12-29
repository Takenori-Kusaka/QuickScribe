#!/usr/bin/env python3
# Gemini Transcribe 1 (gemini-transcribe-1) で manifest の音声を文字起こしし、
# <hyp-dir>/<音声ファイル名>.txt に仮説を書く（report_cer.py / compare_cer.py と同じ形式）。
# 評価専用の補助ツール。アプリ本体は依存しない。標準ライブラリのみ（依存を増やさない）。
#
# API キーは環境変数 GEMINI_API_KEY か --key-file から読む（リポジトリ・ログへは出さない）。
# 注意: 無料枠(Unpaid Services)は入力が学習・人手レビューに使われうる。私的な音声は課金有効
#       プロジェクトのキーでのみ送ること（Gemini API Additional Terms）。
import argparse
import base64
import json
import os
import sys
import time
import urllib.error
import urllib.request

API_BASE = "https://generativelanguage.googleapis.com/v1beta"
DEFAULT_MODEL = "gemini-transcribe-1"

MIME_BY_EXT = {
    ".wav": "audio/wav",
    ".mp3": "audio/mp3",
    ".flac": "audio/flac",
    ".ogg": "audio/ogg",
    ".opus": "audio/ogg",
    ".m4a": "audio/m4a",
    ".aac": "audio/aac",
    ".webm": "audio/webm",
}


def mime_for(path: str) -> str:
    return MIME_BY_EXT.get(os.path.splitext(path)[1].lower(), "audio/wav")


def build_request(audio: bytes, mime: str, language: str = "ja-JP", mode: str = "VERBATIM",
                  diarization: bool = False, word_timestamp: bool = False) -> dict:
    """generateContent のリクエスト本文を組み立てる（音声は inlineData で同梱）。"""
    cfg = {"mode": mode}
    if language:
        cfg["languageCodes"] = [language]
    if diarization:
        cfg["diarization"] = True
    if word_timestamp:
        cfg["wordTimestamp"] = True
    return {
        "contents": [
            {"role": "user", "parts": [
                {"inlineData": {"mimeType": mime, "data": base64.b64encode(audio).decode("ascii")}}
            ]}
        ],
        "generationConfig": {"audioTranscriptionConfig": cfg},
    }


def extract_text(resp: dict) -> str:
    """応答から本文を取り出す。parts は区切り無しで並ぶため、part ごとに改行で連結する。

    audioTranscription.text を優先し、無ければ通常の text part を使う。
    """
    out = []
    for cand in resp.get("candidates", [])[:1]:
        for part in cand.get("content", {}).get("parts", []):
            at = part.get("audioTranscription")
            if isinstance(at, dict) and at.get("text"):
                out.append(at["text"])
            elif part.get("text"):
                out.append(part["text"])
    return "\n".join(t.strip() for t in out if t.strip())


def post(url: str, key: str, body: dict, timeout: int = 900, retries: int = 4) -> dict:
    data = json.dumps(body).encode("utf-8")
    delay = 5.0
    for attempt in range(retries + 1):
        req = urllib.request.Request(
            url, data=data,
            headers={"x-goog-api-key": key, "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            msg = e.read().decode("utf-8", "replace")[:500]
            # 429/5xx は再試行。402(クレジット枯渇)/4xx は即失敗。
            if e.code in (429, 500, 502, 503, 504) and attempt < retries:
                time.sleep(delay)
                delay *= 2
                continue
            raise RuntimeError(f"HTTP {e.code}: {msg}") from None
        except (urllib.error.URLError, TimeoutError) as e:
            if attempt < retries:
                time.sleep(delay)
                delay *= 2
                continue
            raise RuntimeError(f"network: {e}") from None
    raise RuntimeError("unreachable")


def read_key(key_file):
    if os.environ.get("GEMINI_API_KEY"):
        return os.environ["GEMINI_API_KEY"].strip()
    if key_file:
        with open(os.path.expanduser(key_file), encoding="utf-8") as f:
            return f.read().strip()
    raise SystemExit("GEMINI_API_KEY か --key-file が必要。")


def main() -> int:
    ap = argparse.ArgumentParser(description="Transcribe a manifest with Gemini Transcribe.")
    ap.add_argument("--manifest", required=True, help="行=「音声ファイル名<TAB>参照文」(参照文は空でも可)")
    ap.add_argument("--audio-dir", default=None, help="音声の置き場（既定: manifest と同じディレクトリ）")
    ap.add_argument("--hyp-dir", required=True)
    ap.add_argument("--raw-dir", default=None, help="応答JSONの保存先（任意・時刻/話者の確認用）")
    ap.add_argument("--model", default=DEFAULT_MODEL)
    ap.add_argument("--language", default="ja-JP", help="空文字で自動判定")
    ap.add_argument("--mode", default="VERBATIM", choices=["VERBATIM", "SMART"])
    ap.add_argument("--diarization", action="store_true")
    ap.add_argument("--word-timestamp", action="store_true")
    ap.add_argument("--key-file", default="~/.qs-eval/gemini.key")
    ap.add_argument("--interval", type=float, default=2.5, help="リクエスト間隔秒（無料枠 30RPM 対策）")
    ap.add_argument("--force", action="store_true", help="既存の仮説も再取得する")
    args = ap.parse_args()

    key = read_key(args.key_file)
    audio_dir = args.audio_dir or os.path.dirname(os.path.abspath(args.manifest))
    os.makedirs(args.hyp_dir, exist_ok=True)
    if args.raw_dir:
        os.makedirs(args.raw_dir, exist_ok=True)
    url = f"{API_BASE}/models/{args.model}:generateContent"

    files = []
    with open(args.manifest, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if line:
                files.append(line.split("\t", 1)[0])

    timings = []
    failed = 0
    for i, fn in enumerate(files, 1):
        hyp_path = os.path.join(args.hyp_dir, fn + ".txt")
        if os.path.exists(hyp_path) and not args.force:
            continue
        path = os.path.join(audio_dir, fn)
        with open(path, "rb") as af:
            audio = af.read()
        body = build_request(audio, mime_for(path), args.language, args.mode,
                             args.diarization, args.word_timestamp)
        t0 = time.time()
        try:
            resp = post(url, key, body)
        except RuntimeError as e:
            failed += 1
            print(f"[{i}/{len(files)}] {fn}: FAILED {e}", file=sys.stderr)
            if "HTTP 402" in str(e) or "HTTP 403" in str(e) or "HTTP 401" in str(e):
                return 2
            continue
        dt = time.time() - t0
        timings.append(dt)
        with open(hyp_path, "w", encoding="utf-8") as hf:
            hf.write(extract_text(resp))
        if args.raw_dir:
            with open(os.path.join(args.raw_dir, fn + ".json"), "w", encoding="utf-8") as rf:
                json.dump(resp, rf, ensure_ascii=False, indent=1)
        print(f"[{i}/{len(files)}] {fn}: {dt:.1f}s")
        time.sleep(args.interval)

    if timings:
        print(f"done: n={len(timings)} failed={failed} mean_latency={sum(timings)/len(timings):.2f}s")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
