#!/usr/bin/env python3
# 2 システムの仮説を同一発話でペア比較する（ADR-0024: matched-pairs）。
# 各システムの CER＋95%CI に加え、差（B−A）のペア・ブートストラップ95%CI を出す。
# 差の CI が 0 を跨ぐなら「差なし」と判定する。
import argparse
import os
import random
from typing import List, Sequence, Tuple

from cer import bootstrap_ci, micro_cer, utterance_stats
from normalize_ja import normalize


def load_pairs(manifest: str, hyp_dir: str, use_neologdn: bool = True):
    pairs, names = [], []
    with open(manifest, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if not line or "\t" not in line:
                continue
            fn, ref = line.split("\t", 1)
            p = os.path.join(hyp_dir, fn + ".txt")
            hyp = open(p, encoding="utf-8").read() if os.path.exists(p) else None
            names.append(fn)
            pairs.append((normalize(ref, use_neologdn=use_neologdn),
                          None if hyp is None else normalize(hyp, use_neologdn=use_neologdn)))
    return names, pairs


def paired_diff_ci(sa: Sequence[Tuple[int, int]], sb: Sequence[Tuple[int, int]],
                   iters: int = 2000, seed: int = 1234):
    """発話単位で同じ添字をリサンプルし、micro CER の差 (B−A) の点推定と 95%CI を返す。"""
    assert len(sa) == len(sb) and sa
    rng = random.Random(seed)
    n = len(sa)
    point = micro_cer(sb) - micro_cer(sa)
    diffs: List[float] = []
    for _ in range(iters):
        idx = [rng.randrange(n) for _ in range(n)]
        diffs.append(micro_cer([sb[i] for i in idx]) - micro_cer([sa[i] for i in idx]))
    diffs.sort()
    return point, diffs[int(0.025 * iters)], diffs[int(0.975 * iters) - 1]


def verdict(lo: float, hi: float, name_a: str, name_b: str) -> str:
    if hi < 0:
        return f"{name_b} が有意に良い"
    if lo > 0:
        return f"{name_a} が有意に良い"
    return "差なし（95%CI が 0 を跨ぐ）"


def main() -> int:
    ap = argparse.ArgumentParser(description="Paired CER comparison of two systems.")
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--hyp-a", required=True)
    ap.add_argument("--hyp-b", required=True)
    ap.add_argument("--name-a", default="A")
    ap.add_argument("--name-b", default="B")
    ap.add_argument("--label", default="corpus")
    ap.add_argument("--no-neologdn", action="store_true")
    ap.add_argument("--report", default=None)
    args = ap.parse_args()

    use_neo = not args.no_neologdn
    _, pa = load_pairs(args.manifest, args.hyp_a, use_neo)
    _, pb = load_pairs(args.manifest, args.hyp_b, use_neo)
    # 両系に仮説がある発話だけで比較（欠損は件数を報告）。
    keep = [i for i in range(len(pa)) if pa[i][1] is not None and pb[i][1] is not None]
    missing = len(pa) - len(keep)
    sa = utterance_stats([pa[i] for i in keep])
    sb = utterance_stats([pb[i] for i in keep])
    ca = bootstrap_ci(sa, iters=1000, seed=1234)
    cb = bootstrap_ci(sb, iters=1000, seed=1234)
    d, lo, hi = paired_diff_ci(sa, sb)
    v = verdict(lo, hi, args.name_a, args.name_b)
    lines = [
        f"\n### {args.label}（N={len(keep)}, 欠損={missing}）\n",
        "| システム | CER | 95%CI |", "|---|---|---|",
        f"| {args.name_a} | {ca[0]*100:.2f}% | [{ca[1]*100:.2f}, {ca[2]*100:.2f}] |",
        f"| {args.name_b} | {cb[0]*100:.2f}% | [{cb[1]*100:.2f}, {cb[2]*100:.2f}] |",
        f"\n差（{args.name_b} − {args.name_a}）= {d*100:+.2f}pt, 95%CI [{lo*100:+.2f}, {hi*100:+.2f}] → **{v}**\n",
    ]
    text = "\n".join(lines)
    print(text)
    if args.report:
        with open(args.report, "a", encoding="utf-8") as r:
            r.write(text + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
