# Accuracy notes

## Test recording

A 67.7 s synthetic product meeting with three speakers, generated with three different
[Piper](https://github.com/rhasspy/piper) TTS voices and mixed to 16 kHz mono with natural pauses.
It contains numbers, a version string ("2.4"), money ("$15,000"), a date and short turns ("Sure.",
"Thanks."). TTS audio is cleaner than a real call, so the absolute numbers are optimistic; the
comparison between models and settings is what matters.

Measured with `openmind-cli transcribe meeting.wav --format json` on 4 CPU cores (x86-64, no GPU).
WER is computed after lower-casing, removing punctuation and spelling out numbers. Speaker
attribution is the share of reference words given the right speaker under the best label mapping.

| Final model | WER | Speaker attribution | Speed |
| --- | --- | --- | --- |
| Parakeet TDT 0.6B v2, int8 | **1.19 %** | 92.8 % | 4.1× real time (2.4 s model load) |
| Whisper large-v3-turbo, q5_0, beam 5 | 1.79 % | 91.5 % | 0.5× real time |

## Diarization threshold

Clustering threshold sweep (Parakeet v2 transcript, WeSpeaker ResNet34 embeddings):

| Threshold | Speakers found (true: 3) |
| --- | --- |
| 0.5 | 4 (one voice split in two) |
| 0.6 | 3 |
| 0.7 (default) | 3 |
| 0.8 | 3 |

0.7 leaves margin on both sides. If a real meeting splits one person into two, raise the value in
**Settings → Transcription → Speaker separation**, or set the number of speakers.

## Live transcript

Replaying the same file through the live pipeline at 2× speed: finals arrive 0.6–2.9 s after an
utterance ends, and every utterance, including one-word replies, is captured. The live
transcript is replaced by the final pass when the meeting ends.

## Fixes found by this test

- Parakeet emits a bare space token before some words and no space before `$`; words were being
  glued together ("shipversion2.4", "extra$15,000"). Fixed in `stt::tokens_to_words`.
- A diarization threshold of 0.5 over-split speakers; the default is now 0.7.
- The live VAD clipped very short utterances; the threshold is lower (0.4) and finals are padded
  with audio from before the VAD trigger.
