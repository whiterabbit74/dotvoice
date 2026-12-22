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

## Checking a model on real use

The speaker keeps a log of every wake in `wakes.jsonl` in its state folder: the score, the
threshold, the room noise, whether the word came over the speaker's own sound and what the
speaker did with it. With the `pipeline` engine the journal also keeps every phrase after a
wake: what was recognized, the route, the reply and the audio (`[journal] keep_audio`).

    tools/wake/pull.sh                       # copy what is new to $WAKE_DATA/live, print the report

The report matches each wake with the first phrase after it. "words" is a real wake (or a
false one you talked over: check the text), "no words" is most likely a false wake. The copy
on the computer only grows, so the history outlives the caps on the speaker.

To re-check a model against everything you said to the speaker (that audio starts after the
wake word, so a good model gives no triggers on it):

    uv run --with numpy --with onnxruntime --with onnx \
      python tools/wake/report.py --score tools/wake/hey_jarvis_dot2v1.onnx --thr 0.9

The audio after the wake word does not contain the word itself: the Echo detects it and
starts the stream after it. Recordings of the word come from `raw9.py` captures, or from
wake clips.

### Wake clips

With the dot2 patch to the EchoMuse firmware (v2.20.0 plus wake clips, not published yet) and
`[edge] wake_clips = 1000` the speaker also keeps the audio the wake model heard, in
`wake-audio/<time>.wav`: 2 s before the scored frame and 0.5 s after it, the same processed
16 kHz stream the model scores. A clip is kept for every wake that starts a call and for
every near miss: a score from 0.3 up to the threshold that never crossed, at most one per
3 s, not while the speaker is listening to a phrase. The value is how many clips to keep
(about 80 KB each); 0 records nothing. The firmware sends a clip only after the call, so it
does not hold up the phrase.

    tools/wake/pull.sh                       # also copies wake-audio/
    python3 tools/wake/label.py              # label the clips by ear: y / n

`label.py` labels a wake whose call recognized words as "wake" by itself and plays every
other clip (afplay): `y` if the wake word was said, `n` if not. The labels go to
`labels.json`. Then `report.py --score MODEL.onnx` also shows the labelled wakes the model
would miss and the other clips it would wake on: a new model must catch the first and
stay silent on the second before it goes on the speaker.

The report also gives each clip its burst: how far its loudest 80 ms rises over the room, in
dB (after the slash, the third loudest). The wake word said to the speaker is a burst of
speech; clicks and hum that the model scores are quiet. With the dot2 firmware's `[edge.device_config] wakeBurstDb` (dB, 0 = off) the speaker
uses it too: a crossing whose third loudest frame of the 2 s before the scored frame is
under that over the room does not open a turn, and its clip comes in as a near miss scored
over the threshold. On the author's speaker 30 real wakes were 19–32 dB, a click that woke
it 4.9; it runs at 12.

`verifier.py` trains on the labelled clips too: the windows around the scored frame of each
wake are positives, every window of the other clips is a negative. Every fourth clip is held
out and shown in its check (`клипы: найдено …, сработала на …`).

The held-out clips also give 20 changed copies each (`WAKE_AUG`, 0 = off): faster or slower,
with room echo, quieter or louder, over the room background, shifted a little. The check
shows them as `варианты: найдено …, сработала на …`: a model that wakes on the copies of a
near miss would wake on that sound in another room or at another volume.

Knobs, all environment variables:

- `WAKE_AUG_POS`, `WAKE_AUG_NEG` — copies of each training clip added to the training (default
  0). Tried on 12.12.2026: more wakes found, but more false wakes on the copies of near misses,
  so it stays off.
- `WAKE_HARD_W` — weight of the speaker's own near misses among the negatives (default 1).
- `WAKE_OUT` — where to write the model (default `$WAKE_DATA/hey_jarvis_dot2v.onnx`; the
  `.pkl` goes next to it).
- `WAKE_CURRENT` — the model on the speaker, shown as `на колонке` for comparison (default
  `tools/wake/hey_jarvis_dot2v2.onnx`).
