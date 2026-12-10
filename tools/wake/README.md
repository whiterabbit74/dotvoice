# Training a wake word model on your own voice

[Русская версия](README.ru.md)

Most people don't need this: the speaker comes with stock openWakeWord models (`hey_jarvis_v0.1`,
`alexa_v0.1`, `hey_mycroft_v0.1`, `hey_rhasspy_v0.1`), set by `[edge] wake_model`. Train your
own only if the stock word keeps missing your voice on your speaker.

These are the scripts the author used for "Hey Jarvis" on one Echo Dot 2. They are research
scripts, not a finished tool: they expect the data layout below and you will likely edit
them for your own recordings.

## Two ways

- `verifier.py` (recommended): keeps the stock `hey_jarvis` model and adds a small check of
  your voice on top of it (the openWakeWord custom-verifier recipe: StandardScaler +
  LogisticRegression on 16×96 embedding windows). The check runs only when the stock model
  scores at least the first argument; 0.1 is openWakeWord's default. Too low a value turns
  the check into plain voice recognition, and it wakes up to your ordinary speech.

      python verifier.py 0.1 0.001      # writes hey_jarvis_dot2v.onnx into WAKE_DATA

- `train.py`: retrains the whole classifier (same input `x.1` [1,16,96], output `53` [1,1],
  opset 13 as the stock model). It is easy to overfit: with 10 minutes of negatives it woke
  up to music and to the speaker's own voice.

      python build.py           # ds.npz from the recordings
      python train.py           # train and compare with the stock model on the second run
      python train.py export    # the same, then export hey_jarvis_dot2.onnx into WAKE_DATA

Both compare the new model with the stock one on a held-out recording and print hits and
false wakes. Needs numpy, onnx, onnxruntime, torch (and scikit-learn for the verifier).

## Data

Everything lives outside the repository, in `WAKE_DATA` (default `~/Work/dot2-wake-data`):

| Path | What |
|---|---|
| `models/` | openWakeWord's `melspectrogram.onnx`, `embedding_model.onnx`, `hey_jarvis_v0.1.onnx` |
| `run1.raw`, `run2.raw` | recordings from the Echo's 9 microphone channels (int24), the wake word said many times; `run2` is held out for checking |
| `syn/*.pcm` | synthetic positives, 16 kHz s16le; use a free TTS such as Piper or macOS `say` |
| `neg/*.wav`, `neg2/*.wav` | negatives: radio, music with vocals, TV, ordinary talk |
| `ttsneg/`, `tts2/` | the speaker's own answers, so it doesn't wake itself |

## On the speaker

1. Copy the model: `scp -O NAME.onnx root@ECHO_IP:/data/local/share/echomuse/oww/`
   (or keep it in `deploy/local/wake/` for `tools/provision.sh`).
2. In the config: `[edge] wake_model = "NAME"`, then `tools/push-echo-config.sh`.
3. Keep the previous config to roll back: `push-echo-config.sh` leaves a `.prev` copy.

Don't fix misses by lowering the threshold much: it is what keeps the speaker from waking up
to the radio and the TV. Move it only with a margin checked on held-out recordings with zero
false wakes.
