# hanzo-voice

Hears and speaks on the device. Text goes in to be spoken, text comes out as heard.

- `session::Voice` is the whole thing: `start(Settings)`, `stop`, `hold`, `say`, `hush`, `ask`, `busy`,
  `names`, `terms`, `state`; events on a channel. `Partial` and `Early` are heard so far, `Said` is
  final and goes to `Pilot::ask`.
- A request that stops where no sentence does (`words::unfinished`) waits 700 ms after its turn for
  the rest, 8 s at most, and is joined to it. Letting the key go never waits.
- `terms` are the words on screen (60 at most), favoured ahead of `names`.
- `Partial` comes about once a second, only after words were made faster than they were said. It runs
  on its own thread and pool, so a finished turn never queues behind it.
- `Settings.corrections` and the built-in arXiv one (`words::correct`) are applied to what is told,
  never to what is to be typed.
- A reply is spoken in the language it is written in. Where the speech model fails, the system's
  voice says the rest (`system`: `say`, System.Speech, `spd-say`). A lost speaker is replaced.
- `session::Core` is everything but the devices and models threads, so it runs on recorded sound.
- While the microphone is open, everything the computer plays is the echo reference (`sound::played`);
  where the system refuses that, the reply alone is.
- `mute` keeps the microphone closed; replies are still spoken.
- Any words may be spoken over a reply: the canceller takes the reply out of the microphone, and a
  turn whose words are the reply's own is dropped. A yes heard over a reply is not taken. In wake
  mode, without the phrase or the key, a question takes only stop, yes and no. After a request in
  wake mode another needs no phrase for `Settings.stay` (`STAYS`: 0, 10, 30 s); after the phrase
  alone, for 8 s. `Settings.alone` lets the name wake without "Hey".
- Mandarin and Korean are refused (`Language::available`): `hear::Whisper` and the voices are there,
  but the words are wrong too often and late. Only Korean determinism and the Chinese voice are
  tested; nothing tests what either recognizer writes.
- `sound` carries a computer's own sound and microphone to a person and their voice back: `Tap`,
  `Out`, `unpack`. `feed` gives voice another computer's microphone.
- A yes or no is an answer or nothing. Whether a spoken yes may allow a step is the caller's
  `aloud`, which it takes from the pilot's rules. The pilot has no such rule yet, so pass `false`
  for every step it calls Final.
- The program that holds voice grabs the hold key and calls `hold`; this crate grabs no keys.
  On macOS it also needs `NSMicrophoneUsageDescription`.
- Settings.models holds the folders `parakeet whisper supertonic3 kokoro vad kws`.

## Measuring

`examples/measure.rs`, from audio files only: `make`, `hear <lang> <tune|held>`, `ends [held]`,
`wake`, `idle`, `barge`, `mics`. Tune on `tune`, never on `held`.

## Measured

DGX GB10 (arm64 Linux, load about 28), synthetic speech, held voices, 10 requests a language,
`RTEN_NUM_THREADS=4`. Live devices, Windows and macOS were never run.

| | en | zh | fr | ko | pl | es |
|---|---|---|---|---|---|---|
| words wrong, clean | 0.016 | 0.097 | 0.046 | 0.538 | 0.120 | 0.061 |
| words wrong, hiss 10 dB | 0.016 | 0.204 | 0.062 | 0.519 | 0.140 | 0.061 |
| end to text ms, median / p95 | 390/449 | 1215/3254 | 313/354 | 1465/3695 | 432/462 | 364/450 |

Open: talk in the room (10 dB under) keeps a turn open until 30 s. The canceller still lets a
louder echo (0.3 gain) start a turn. Wake: 14 to 20 of 20; 6 false wakes in 1.08 h, all "Hey
Hansel". Idle 1.2% of a core quiet, 10% with talk.

Qwen3-ASR-0.6B in hanzo-engine (F16, CPU): en 0.000, zh 0.022 wrong, median about 2 s, peak
3.16 GB; BF16 is refused on CPU. It is the better recogniser for Mandarin and too slow without a
KV cache.

## Models

Speech models run on `rten` (Rust, ONNX), not in hanzo-engine: the engine has no Parakeet, voice
activity, keyword or int8 ONNX support. `kokoro/espeak-ng-data` and `lid/` are present and unused.
Upstream names are read from the files' own metadata and folder contents; the copies under
`/data/models/speech` are the ones hanzoai/speech serves.

| File | Source | Licence | Bytes | SHA-256 |
|---|---|---|---|---|
| parakeet/encoder.int8.onnx | nvidia/parakeet-tdt-0.6b-v3, sherpa-onnx int8 | CC-BY-4.0 | 652184281 | acfc2b4456377e15d04f0243af540b7fe7c992f8d898d751cf134c3a55fd2247 |
| parakeet/decoder.int8.onnx | nvidia/parakeet-tdt-0.6b-v3, sherpa-onnx int8 | CC-BY-4.0 | 11845275 | 179e50c43d1a9de79c8a24149a2f9bac6eb5981823f2a2ed88d655b24248db4e |
| parakeet/joiner.int8.onnx | nvidia/parakeet-tdt-0.6b-v3, sherpa-onnx int8 | CC-BY-4.0 | 6355277 | 3164c13fc2821009440d20fcb5fdc78bff28b4db2f8d0f0b329101719c0948b3 |
| parakeet/tokens.txt | nvidia/parakeet-tdt-0.6b-v3, sherpa-onnx int8 | CC-BY-4.0 | 93939 | d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d |
| whisper/encoder.int8.onnx | openai/whisper-large-v3-turbo, sherpa-onnx int8 | MIT | 674716368 | c26034a9d14939da7bb867f5a0c6e1dbc5496c1c961373aee3ec7e815d3a85c9 |
| whisper/decoder.int8.onnx | openai/whisper-large-v3-turbo, sherpa-onnx int8 | MIT | 361152887 | 0f5e075e6d6a4ea709e62b3664ded0b65ed0ce0359b1d83c1eafa3834e73648a |
| whisper/tokens.txt | openai/whisper-large-v3-turbo, sherpa-onnx int8 | MIT | 816730 | b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126 |
| vad/silero_vad.onnx | snakers4/silero-vad v4, k2-fsa export | MIT | 643854 | 9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6 |
| supertonic3/duration_predictor.int8.onnx | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 3700147 | c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db |
| supertonic3/text_encoder.int8.onnx | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 36416150 | c7befd5ea8c3119769e8a6c1486c4edc6a3bc8365c67621c881bbb774b9902ff |
| supertonic3/vector_estimator.int8.onnx | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 78400833 | 20cd86fa5c6effedfda0e7cffe5b0569ca401c440a0c3a1d72bf39286c0db3fd |
| supertonic3/vocoder.int8.onnx | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 25991073 | e923d60f53f95eb1ce235f1dc33ec56d9c057823c96fa6f8acf98f32b0da6152 |
| supertonic3/voice.bin | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 517168 | 67d5209b0ee8ce6c74105ffbe12fe6a7628aea3b4ba2fcb308a4a67938a93ce8 |
| supertonic3/unicode_indexer.bin | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 262144 | 8402ca48e5189a8950138580b0fff64db6f072f24ac07cd54ba8b2fbb9883b30 |
| supertonic3/tts.json | Supertone/supertonic-3, sherpa-onnx int8 | OpenRAIL-M | 8253 | 42078d3aef1cd43ab43021f3c54f47d2d75ceb4e75f627f118890128b06a0d09 |
| kokoro/model.onnx | hexgrad/Kokoro-82M v1.0, k2-fsa export | Apache-2.0 | 325560556 | b40f62b166ac8164b0627ef48a0b358eda0985e272fb03ef5252e7206305da11 |
| kokoro/voices.bin | hexgrad/Kokoro-82M v1.0, k2-fsa export | Apache-2.0 | 28200960 | 1c5a5b983d3d50d8586d437a51f3faa2da7919ce76a013c081e65671a3447c29 |
| kokoro/tokens.txt | hexgrad/Kokoro-82M v1.0, k2-fsa export | Apache-2.0 | 687 | 6ebb6bb288f20f3ae8d004d3c2ca27697da27c037d75e81a60e2a6a663f95425 |
| kokoro/lexicon-zh.txt | hexgrad/Kokoro-82M v1.0, k2-fsa export | Apache-2.0 | 2365182 | 902bc2d20ac7c449c5ecbbbb23c89d12119c03ed5b8ed27f114f0260c9e35229 |
| kws/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx | k2-fsa sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01 | Apache-2.0 | 4807159 | 1e721676515bcd42a186979733981213c66c80db680e1cc582dfedf3be76e678 |
| kws/decoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx | k2-fsa sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01 | Apache-2.0 | 277985 | e40ff43297abe815e8898494c17e71bba2152d9d40fa3eb803f75d0f7533329a |
| kws/joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx | k2-fsa sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01 | Apache-2.0 | 163380 | eae9da0c7e1e6c6a3f4cc42d167899c388f6c6701b94cb96320e4f55df79624c |
| kws/tokens.txt | k2-fsa sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01 | Apache-2.0 | 5006 | fd2ded4050a55d2b1578870ba8697d02371980217806b7558bd0a5cc60f3ba53 |

`kws/` comes from
https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2
(17626723 bytes).

Measured only, not used: Qwen/Qwen3-ASR-0.6B (Apache-2.0) at revision
`5eb144179a02acc5e5ba31e748d22b0cf3e303b0`, in `/data/models/qwen3-asr-0.6b`
(`/data/models/speech` is not writable by the building user).

| File | Bytes | SHA-256 |
|---|---|---|
| chat_template.json | 1161 | 75a8cfca24f00de72d796fbfed6858fc9614ef3dabd8696684cc3bc03a9c58ff |
| config.json | 6193 | 76d3ae4601ce939830b2517f4a6cadb86cc51316c3900af6b020b051c21a478c |
| generation_config.json | 142 | 1da527824d81e07118facff437e03f2e24a23311e3bdeb2368973fe77e5f275c |
| merges.txt | 1671853 | 8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5 |
| model.safetensors | 1876091704 | 79d6cbd4c98c7bbffe9db2edac07f56cd6637d0d5944b27f6c2b8353840323ea |
| preprocessor_config.json | 330 | 45e120a4eda2c20c5d7f2ea9354e63536bf35e27aa573fb7cdf78017b378770d |
| README.md | 57456 | 5058416891bc47a2051557765997e8c42f8eb78a0e33c3e775bd17d4b0ba4d50 |
| tokenizer_config.json | 12487 | 4942d005604266809309cabc9f4e9cb89ce855d59b14681fdc0e1cc62ea26c4c |
| vocab.json | 2776833 | ca10d7e9fb3ed18575dd1e277a2579c16d108e32f27439684afa0e10b1440910 |
