# transcribe_gemini / compare_cer の単体テスト（ネットワーク不要・plain assert）。
import base64

from compare_cer import paired_diff_ci, verdict
from transcribe_gemini import build_request, extract_text, mime_for


def test_build_request_verbatim_ja_inline():
    body = build_request(b"RIFF", "audio/wav")
    part = body["contents"][0]["parts"][0]["inlineData"]
    assert part["mimeType"] == "audio/wav"
    assert base64.b64decode(part["data"]) == b"RIFF"
    cfg = body["generationConfig"]["audioTranscriptionConfig"]
    # 既定は逐語(フィラー保持)・日本語指定。話者/時刻は明示時のみ。
    assert cfg == {"mode": "VERBATIM", "languageCodes": ["ja-JP"]}


def test_build_request_options():
    cfg = build_request(b"", "audio/wav", language="", diarization=True, word_timestamp=True)[
        "generationConfig"]["audioTranscriptionConfig"]
    assert "languageCodes" not in cfg and cfg["diarization"] and cfg["wordTimestamp"]


def test_extract_text_joins_parts_with_separator():
    resp = {"candidates": [{"content": {"parts": [
        {"audioTranscription": {"text": "えーと、今日は", "speakerLabel": "spk:0"}},
        {"audioTranscription": {"text": "晴れでした。"}},
        {"text": "  "},
    ]}}]}
    # 区切り無し連結による語の癒着を避ける。
    assert extract_text(resp) == "えーと、今日は\n晴れでした。"


def test_extract_text_empty():
    assert extract_text({}) == ""


def test_mime_for():
    assert mime_for("a.WAV") == "audio/wav" and mime_for("b.opus") == "audio/ogg"


def test_paired_diff_identical_is_no_difference():
    s = [(1, 10), (0, 8), (2, 12)]
    d, lo, hi = paired_diff_ci(s, s, iters=200)
    assert d == 0 and lo == 0 and hi == 0
    assert verdict(lo, hi, "A", "B").startswith("差なし")


def test_paired_diff_b_better():
    a = [(3, 10)] * 20
    b = [(0, 10)] * 20
    d, lo, hi = paired_diff_ci(a, b, iters=200)
    assert d < 0 and hi < 0
    assert verdict(lo, hi, "A", "B") == "B が有意に良い"


if __name__ == "__main__":
    fns = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    for fn in fns:
        fn()
        print(f"ok  {fn.__name__}")
    print(f"\n{len(fns)} passed")
