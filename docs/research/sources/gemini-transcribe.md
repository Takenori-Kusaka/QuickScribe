# Gemini Transcribe 1 — primary-source excerpts

Access date for all sources: 2026-12-16. Excerpts are verbatim (whitespace normalised). Items not confirmed by a primary source are marked 未確認.

---

## S1. Audio transcription guide (Gemini API docs)
URL: https://ai.google.dev/gemini-api/docs/generate-content/transcribe (also /docs/transcribe)

> The Gemini API converts speech in audio files into text using Gemini Transcribe 1 (`gemini-transcribe-1`). It transcribes recordings up to 8 hours long across up to 93 languages with word-level timestamps, speaker diarization (up to 8 speakers), custom vocabulary (up to 1,000 terms), and Smart transcription with voice editing.

REST quickstart (verbatim):
```bash
# First upload the file via the Files API, then pass its URI:
curl -X POST "https://generativelanguage.googleapis.com/v1beta/models/gemini-transcribe-1:generateContent" \
  -H "x-goog-api-key: $GEMINI_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{ "contents": [ { "parts": [ { "fileData": { "fileUri": "YOUR_FILE_URI", "mimeType": "audio/mp3" } } ] } ] }'
```

Overview bullets:
> * Smart transcription: Removes filler words and applies structured formatting.
> * Formatting and normalization: Applies capitalization, punctuation, and inverse text normalization (such as converting "twenty six million dollars" to "$26M").
> * Silence filtering: Ignores background silence and transcribes speech faithfully.
> For general audio reasoning or question answering over audio content, use Audio understanding.

Language hint:
> By default, the model detects the spoken language automatically. ... To use automatic detection, omit `language_codes` or provide an empty list
> If you know the language in advance, specify BCP-47 language codes in `language_codes` to improve transcription accuracy
REST: `"generationConfig": { "audioTranscriptionConfig": { "languageCodes": ["es-ES"] } }`
Supported languages table includes: `Japanese | ja-JP`

Custom vocabulary:
> Pass up to 1,000 uncommon terms, acronyms, brand names, or proper nouns in `custom_vocabulary` to improve recognition accuracy
REST: `"generationConfig": { "audioTranscriptionConfig": { "customVocabulary": ["Gemini", "Kubernetes", "BigQuery"] } }`

Diarization:
> Speaker diarization identifies different voices and tags each segment with a speaker label such as `spk:0` or `spk:1`. Gemini Transcribe 1 supports up to 8 speakers on recordings up to 15 minutes.
REST: `"audioTranscriptionConfig": { "diarization": true }`

Word timestamps:
> Enable timestamps by setting `word_timestamp` to `True`
REST: `"audioTranscriptionConfig": { "wordTimestamp": true }`

Transcription modes (CRITICAL for nuance retention):
> Gemini Transcribe 1 supports two transcription modes via the `mode` parameter:
> * **`VERBATIM` (default)**: Returns a literal transcript of spoken audio. Required when using timestamps or speaker diarization.
> * **`SMART` (Smart transcription)**: Optimizes the transcript for reading by applying post-processing:
>   * **Disfluency removal**: Strips conversational filler words, stuttering, and false starts.
>   * **Inline self-corrections**: Resolves spoken corrections directly ...
>   * **Automatic structured formatting** ... **Grammatical cleanup** ... **Voice editing (enabled by default)** ...
Example table:
> "Um, so for the meeting, I think we should, uh, invite Alice and, wait no, Bob and Carol." → VERBATIM: "Um so for the meeting I think we should uh invite Alice and wait no Bob and Carol." → SMART: "For the meeting, I think we should invite Bob and Carol."
> Smart transcription (`mode: "SMART"`) is incompatible with `word_timestamp` and `diarization`.

Response parsing:
> Each response `Part` populates both `part.text` and `part.audio_transcription.text` regardless of whether `word_timestamp` or `diarization` is enabled. Because multi-speaker diarized and code-switched responses span multiple `parts` with no trailing whitespace between turns (`response.text` concatenates turns directly without spaces), iterate over all `parts` ...
REST response example:
```json
{ "candidates": [ { "content": { "parts": [ { "audioTranscription": {
  "text": "Hello world", "speakerLabel": "spk:0", "languageCode": "en",
  "words": [ { "word": "Hello", "startOffset": "0.100s", "endOffset": "0.400s" },
             { "word": "world", "startOffset": "0.500s", "endOffset": "0.800s" } ] } } ],
  "role": "model" }, "finishReason": "STOP" } ] }
```

Supported formats:
> * WAV - `audio/wav` * MP3 - `audio/mp3` * AIFF - `audio/aiff` * AAC - `audio/aac` * OGG - `audio/ogg` * FLAC - `audio/flac` * MPEG - `audio/mpeg` * M4A - `audio/m4a` * L16 (little-endian PCM) - `audio/l16` (or `audio/l16;rate=<Hz>`; expects `s16le` samples) * Opus - `audio/opus` * WebM - `audio/webm`

Input methods:
> **Choose the right file input method:** Upload local recordings with `client.files.upload`, or skip the upload step by passing external HTTP or signed URLs (up to 15 MB), registered Google Cloud Storage URIs (up to 2 GB), or inline base64 audio.

Parameter reference:
> | `language_codes` | Array of strings | BCP-47 language codes ... If omitted or empty (`[]`), the model automatically detects the language and handles code-switching. |
> | `custom_vocabulary` | Array of strings | Up to 1,000 custom terms ... |
> | `word_timestamp` | Boolean | ... |
> | `diarization` | Boolean | Set to `True` to identify and label up to 8 distinct speakers on audio up to 15 minutes. |
> | `mode` | String | Transcription mode. Supported values: `"VERBATIM"` (default) and `"SMART"` ... |
> | `source_text` | String | (Smart mode only) ... up to 64 KiB ... |

---

## S2. Model page — Gemini Transcribe 1
URL: https://ai.google.dev/gemini-api/docs/models/gemini-transcribe-1 (.md)

> Model code `gemini-transcribe-1`
> Inputs Audio (up to 8 hours) Output Text, Word annotations (timestamps and speaker labels)
> Input token limit 1,048,576 Output token limit 262,144 Audio duration limit Up to 8 hours per request for transcription and word-level timestamps. Up to 15 minutes per request when speaker diarization is enabled.
> Capabilities: Audio transcription Supported / Speaker diarization Supported / Word-level timestamps Supported / Custom vocabulary Supported / Smart transcription Supported / Code execution, Context caching, File search, Function calling, Grounding with Google Search, Image generation, Live API, Thinking: Not supported
> Consumption options: Batch API / Flex inference / Priority inference: Not supported
> Stable: `gemini-transcribe-1` ; Latest update December 2026

Pricing (Standard):
> Input price | Free of charge | $1.25 or $0.0019/min* (audio)
> Output price | Free of charge | $7.50 or $0.0013/min* (text)
> Used to improve our products | Yes | No
> * Estimated pricing is based on 25 audio tokens per second for input and 175 text tokens per minute for output, for an effective blended rate of approximately $0.0032 per min ($0.19 per hour) for Gemini Transcribe 1.

Feature table:
> | Word-level timestamps | Up to 8 hours | Requires `verbatim` mode (`VERBATIM` in `generateContent`). |
> | Speaker diarization | Up to 8 speakers | Supported on recordings up to 15 minutes. Requires `verbatim` mode. |
> | Custom vocabulary | Up to 1,000 terms | ... Works with diarization and word-level timestamps. |

Migration:
> Gemini Transcribe 1 is a drop-in upgrade from `gemini-3.5-transcribe` using the same request schema

---

## S3. Rate limits
URL: https://ai.google.dev/gemini-api/docs/rate-limits (.md)

> ### Gemini Transcribe 1 rate limits
> The following standard interactive rate limits apply to `gemini-transcribe-1` on the Interactions API and `generateContent` API:
> Usage tier | RPM | TPM | RPD
> Free | 30 | 100,000 | 300
> Tier 1 | 150 | 1,000,000 | 1,500
> Tier 2 | 1,000 | 2,000,000 | Unlimited
> Tier 3 | 4,000 | 5,000,000 | Unlimited
> Gemini Transcribe 1 doesn't support the Batch API, Flex inference, or Priority inference.
> Rate limits are applied per project, not per API key. Requests per day (RPD) quotas reset at midnight Pacific time.

---

## S4. File input methods / Files API
URL: https://ai.google.dev/gemini-api/docs/file-input-methods
> | Inline data | Quick testing, small files, real-time applications. | 100 MB per request or payload (50 MB for PDFs) | None (sent with every request) |
> | File API upload | Large files, files used multiple times. | 2 GB per file, up to 20GB per project | 48 Hours |
> | External URLs | ... | 15 MB per file | None (fetched per request) |

URL: https://ai.google.dev/gemini-api/docs/files (.md)
> Files are automatically deleted after 48 hours. You can also manually delete an uploaded file
> lets you store up to 20 GB of files per project, with a per-file maximum size of 2 GB. Files are stored for 48 hours.

---

## S5. Gemini API Additional Terms of Service
URL: https://ai.google.dev/gemini-api/terms (.md)

> Use of Google AI Studio and Gemini API is for developers building with Google AI models for professional or business purposes, not for consumer use.
> You may only access the Services (or make API Clients available to users) within an available region. **You may use only Paid Services when making API Clients available to users in the European Economic Area, Switzerland, or the United Kingdom.**

Unpaid Services:
> When you use Unpaid Services, including, for example, Google AI Studio and the unpaid quota on Gemini API, Google uses the content you submit to the Services and any generated responses to provide, improve, and develop Google products and services and machine learning technologies, including Google's enterprise features, products, and services, consistent with our Privacy Policy.
> To help with quality and improve our products, human reviewers may read, annotate, and process your API input and output. Google takes steps to protect your privacy as part of this process. This includes disconnecting this data from your Google Account, API key, and Cloud project before reviewers see or annotate it. **Do not submit sensitive, confidential, or personal information to the Unpaid Services.**
> If you're in the European Economic Area, Switzerland, or the United Kingdom, the terms under "How Google uses Your Data" in "Paid Services" apply to all Services, including Google AI Studio and unpaid quota in the Gemini API, even though they are offered free of charge.

Paid Services:
> Your access to Gemini API is a "Paid Service" only when accessing the API through a Cloud Project associated with an active billing account.
> When you use Paid Services, including, for example, the paid quota of the Gemini API, Google doesn't use your prompts (including associated system instructions, cached content, and files such as images, videos, or documents) or responses to improve our products, and will process your prompts and responses in accordance with the Data Processing Addendum for Products Where Google is a Data Processor.
> For Paid Services, Google logs prompts and responses for a limited period of time, solely for detecting and preventing violations of the Prohibited Use Policy to maintain the safety and security of the Services, and any required legal or regulatory disclosures. This data may be stored transiently or cached in any country in which Google or its agents maintain facilities.

(Exact retention period for paid-tier abuse logs: 未確認 — the terms say only "a limited period of time".)

---

## S6. Available regions
URL: https://ai.google.dev/gemini-api/docs/available-regions
> The Gemini API and Google AI Studio are available in the following countries and territories. ... Japan ...
(Japan is listed. No separate free-tier region list found; Japan is not in the EEA/CH/UK carve-out, so free-tier data-use terms apply in Japan.)

---

## S7. Google blog announcement (2026-12-10)
URL: https://blog.google/innovation-and-ai/models-and-research/gemini-models/gemini-transcribe-1?hl=en
> On Artificial Analysis, Gemini Transcribe Live 1 reaches a 2.6% streaming WER (#3 overall) and Gemini Transcribe 1 achieves 2.2% on non-streaming WER, down from 2.6%.
> On FLEURS, both models deliver consistently low word error rates across 25 major languages, with 19 below 5% WER/CER.
> Gemini Transcribe 1 can handle continuous audio up to 8 hours long without losing track of the recording, processing pre-recorded audio ~30% faster than Gemini 3.5 Transcribe.

FLEURS chart image (transcribed by reading the image):
https://storage.googleapis.com/gweb-uniblog-publish-prod/images/gemini-transcribe__benchmark__FL.height-605.format-webp.webp
> ja-JP (Japanese) (CER) | Live 1 (Streaming): 3.42 | Transcribe 1 (Batch): 3.02
> zh-CN (Mandarin) (CER) | 7.01 | 6.80 ; ko-KR (Korean) (CER) | 4.25 | 4.33 ; en-US (English) | 2.99 | 2.71
> Methodology: https://deepmind.google/models/evals-methodology/gemini-transcribe-1/

---

## S8. DeepMind eval methodology
URL: https://deepmind.google/models/evals-methodology/gemini-transcribe-1/
> We benchmarked our internal systems, including Chirp-3 and the Gemini 3.5 Transcribe and Gemini 3.5 Transcribe Live models against competitors' default APIs. Evaluations were conducted locally across both streaming and non-streaming modes.
> FLEURS: This multilingual speech dataset is used as a critical benchmark to evaluate the automatic speech recognition (ASR) capabilities of flagship systems across top locales.
(Text normalisation used for ja CER, and competitor ja numbers: 未確認 — not on the page.)

---

## S9. Artificial Analysis STT methodology & leaderboard
URL: https://artificialanalysis.ai/methodology/speech-to-text
> Current evaluation: ~8 hours of audio across AA-AgentTalk, VoxPopuli-Cleaned-AA, and Earnings22-Cleaned-AA ... weighted average of 50% AA-AgentTalk, 25% VoxPopuli, 25% Earnings22
> VoxPopuli-Cleaned-AA: European parliamentary proceedings. Subset: English
> Before comparison, both the reference (ground truth) and the model transcription hypothesis are normalized using OpenAI's Whisper normalizer: Lowercase all text; remove bracketed text and filler words ("uh", "um") ...
> When models allow prompts, we provide: "Transcribe the audio verbatim, outputting only spoken words in sequence."

URL: https://artificialanalysis.ai/speech-to-text/models/gemini (and /whisper), values as listed 2026-12-16:
> Gemini Transcribe 1 | 2.18% | speed factor ~145 | $3.20 per 1,000 min
> Gemini 3.5 Transcribe | 2.60% | 116.6 | $5.00
> Grok Voice Transcribe 2.0 | 2.29% ; GPT Transcribe, OpenAI | 3.31% ; GPT-4o Transcribe | 3.96% ; GPT-4o Mini Transcribe | 4.47%
> Whisper Large v3 Turbo | 4.6% ; Whisper Large v3 (fal.ai) | 4.1% ; Nova-3 (Deepgram) | 5.2% ; Scribe v2 (ElevenLabs) | 2.2% ; MAI-Transcribe-2 | 2.0%

---

## Secondary (not primary; for context only)
- ITmedia https://www.itmedia.co.jp/news/article/2612/11/2000003953/ — 「Artificial Analysisのベンチマークでは、Gemini Transcribe 1の単語誤り率（WER）は従来モデルの2.6％から2.2％に改善した。」
- Third-party claim (empiriolabs etc.) of "Interactions API" usage and OpenAI-compatible endpoints — the official rate-limit page confirms gemini-transcribe-1 works on both Interactions API and generateContent; OpenAI-compat endpoint support for this model: 未確認.
