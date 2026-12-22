"""Wake word report from the speaker's logs (pulled by pull.sh).

    python report.py [DIR] [--days N] [--score MODEL.onnx [--thr 0.9]]

DIR defaults to $WAKE_DATA/live. Each wake from wakes.jsonl is matched with the
phrases the journal recorded right after it:
  words     something was recognized: a real wake (or a false one the user
            talked over; check the text)
  no words  the recognizer heard nothing or the phrase was too short: most
            likely a false wake
  no turn   no journal entry (an engine without the journal, or the call
            failed)
With the dot2 firmware and [edge] wake_clips, wake-audio/ holds 2.5 s around
each wake ("clip" lines in wakes.jsonl) and each near miss ("near": a score
from 0.3 up to the threshold that never crossed). label.py marks them; the
labels are in labels.json.
--score re-runs a wake model over every phrase in audio/ (the owner's own
speech after the wake word, so the wake word itself is not in it) and lists
the phrases that would trigger it: a model for this speaker should give none.
It also scores every labelled clip: wakes it would miss, and others it would
wake on.
Each clip also gets its burst, in dB: the loudest 80 ms frame over the room (the
20th percentile frame), and after the slash the third loudest. A real word is a
burst of speech; clicks and hum that reach the model are quiet. Only shown, the
speaker does not use it (С8 in docs/plan-prompt-wake.md).
"""
import array
import datetime as dt
import json
import math
import os
import sys
import wave
from collections import Counter

args = sys.argv[1:]
def opt(name, default=None):
    if name in args:
        i = args.index(name)
        v = args[i + 1]
        del args[i:i + 2]
        return v
    return default

days = float(opt("--days", "0"))
model = opt("--score")
thr = float(opt("--thr", "0.9"))
D = args[0] if args else os.path.join(
    os.environ.get("WAKE_DATA", os.path.expanduser("~/Work/dot2-wake-data")), "live")

def load(name):
    try:
        with open(os.path.join(D, name), encoding="utf-8") as f:
            return [json.loads(l) for l in f if l.strip()]
    except FileNotFoundError:
        return []

wakes, journal = load("wakes.jsonl"), load("journal.jsonl")
if days:
    since = (dt.datetime.now().timestamp() - days * 86400) * 1000
    wakes = [w for w in wakes if w["at"] >= since]
    journal = [e for e in journal if e["at"] >= since]
clips = [w for w in wakes if w.get("action") == "clip"]
nears = [w for w in wakes if w.get("action") == "near"]
wakes = [w for w in wakes if w.get("action") not in ("clip", "near")]
try:
    labels = json.load(open(os.path.join(D, "labels.json"), encoding="utf-8"))
except FileNotFoundError:
    labels = {}

# A wake's clip is sent after the call, timed from the same scored frame.
CLIP_MS = 1500
def clip_of(w):
    c = min(clips, key=lambda c: abs(c["at"] - w["at"]), default=None)
    return c["clip"] if c and abs(c["at"] - w["at"]) <= CLIP_MS else ""

FRAME = 1280  # 80 ms at 16 kHz
def burst(name):
    """(peak, third loudest) frame over the room in dB, or None without the clip."""
    try:
        w = wave.open(os.path.join(D, "wake-audio", name))
    except (FileNotFoundError, wave.Error, EOFError):
        return None
    a = array.array("h", w.readframes(w.getnframes()))
    if sys.byteorder == "big":
        a.byteswap()
    r = sorted(math.sqrt(sum(x * x for x in a[i:i + FRAME]) / FRAME)
               for i in range(0, len(a) - FRAME + 1, FRAME))
    if len(r) < 5:
        return None
    k = 0.2 * (len(r) - 1)
    floor = max(r[int(k)] + (r[int(k) + 1] - r[int(k)]) * (k - int(k)), 1.0)
    return 20 * math.log10(max(r[-1], 1.0) / floor), 20 * math.log10(max(r[-3], 1.0) / floor)

def db(name):
    b = burst(name) if name else None
    return f"{b[0]:4.1f}/{b[1]:4.1f} dB" if b else ""

def t(ms):
    return dt.datetime.fromtimestamp(ms / 1000).strftime("%m-%d %H:%M:%S")

# A call's first phrase ends a few seconds after the wake; follow-ups come later.
WINDOW_MS = 20_000
rows = []
for w in wakes:
    first = next((e for e in journal if w["at"] <= e["at"] <= w["at"] + WINDOW_MS), None)
    if w.get("action") != "call":
        kind = w.get("action", "?")
    elif first is None:
        kind = "no turn"
    elif first.get("route") in ("empty", "short") or not first.get("heard"):
        kind = "no words"
    else:
        kind = "words"
    rows.append((w, kind, first, clip_of(w)))

print(f"wakes: {len(wakes)}, phrases in the journal: {len(journal)}"
      + (f" (last {days:g} days)" if days else ""))
for m, n in Counter(w.get("model", "?") for w in wakes).most_common():
    print(f"  model {m}: {n}")
c = Counter(k for _, k, _, _ in rows)
for k in ("words", "no words", "no turn", "in_call", "hangup", "night", "assistant_off", "ring_dismissed"):
    if c[k]:
        sc = sorted(w["score"] for w, kk, _, _ in rows if kk == k)
        print(f"  {k:<15}{c[k]:>4}   score min {sc[0]:.3f}  median {sc[len(sc) // 2]:.3f}")
if nears:
    sc = sorted(w["score"] for w in nears)
    own = sum(1 for w in nears if w.get("barge"))
    print(f"  {'near misses':<15}{len(nears):>4}   score median {sc[len(sc) // 2]:.3f}"
          f"  max {sc[-1]:.3f}  over own sound {own}")
if clips or nears:
    lc = Counter(labels.values())
    print(f"  clips: {len(clips)} of wakes, {len(nears)} of near misses;"
          f" labelled wake {lc['wake']}, not {lc['not']}, unlabelled"
          f" {len(clips) + len(nears) - len(labels)}")
    by = {}
    for n, lab in labels.items():
        b = burst(n)
        if b:
            by.setdefault(lab, []).append(b)
    for lab in ("wake", "not"):
        v = sorted(by.get(lab, []))
        if v:
            th = sorted(x[1] for x in v)
            print(f"  burst of {lab:<5}{len(v):>4}   peak min {v[0][0]:.1f}  median"
                  f" {v[len(v) // 2][0]:.1f}  max {v[-1][0]:.1f} dB;"
                  f" third loudest {th[0]:.1f}..{th[-1]:.1f}")
    if by.get("wake") and by.get("not"):
        q = min(x[0] for x in by["wake"])
        print(f"  others as loud as the quietest wake ({q:.1f} dB):"
              f" {sum(x[0] >= q for x in by['not'])} of {len(by['not'])}")

if rows:
    print("\nlast wakes (time, score/threshold, over own sound, room noise, result):")
    for w, k, e, c in rows[-25:]:
        what = e.get("heard", "") if e else ""
        if e and e.get("route") in ("empty", "short"):
            what = f"({e.get('route')}, {e.get('audio_ms', 0)} ms)"
        c = f"  [{c} {db(c)}]" if c else ""
        print(f"  {t(w['at'])}  {w['score']:.3f}/{w['threshold']:.2f}"
              f"  {'barge' if w.get('barge') else '     '}  {w.get('floor', 0):.4f}  {k:<9} {what[:50]}{c}")

if nears:
    print("\nlast near misses (time, peak, over own sound, clip, burst, label):")
    for w in nears[-10:]:
        print(f"  {t(w['at'])}  {w['score']:.3f}  {'barge' if w.get('barge') else '     '}"
              f"  {w['clip']}  {db(w['clip'])}  {labels.get(w['clip'], '')}")

nowords = [e for e in journal if e.get("route") in ("empty", "short")]
print(f"\nphrases with no words (a false wake, or silence after a reply): {len(nowords)}")
for e in nowords[-10:]:
    a = f"audio/{e['id']}.wav" if e.get("audio") else ""
    print(f"  {t(e['at'])}  {e.get('route')}  {e.get('audio_ms', 0)} ms  {a}")

if model:
    import glob
    import numpy as np
    import onnxruntime as ort
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from feat import embs, windows
    s = ort.InferenceSession(model)
    inp = s.get_inputs()[0].name
    files = sorted(glob.glob(os.path.join(D, "audio", "*.wav")))
    hit = []
    for p in files:
        w = wave.open(p)
        a = np.frombuffer(w.readframes(w.getnframes()), np.int16)
        E, _ = embs(a)
        X = windows(E).astype(np.float32)
        if not len(X):
            continue
        top = max(float(np.asarray(s.run(None, {inp: x[None]})[0]).ravel()[0]) for x in X)
        if top >= thr:
            hit.append((os.path.basename(p), top))
    print(f"\n{os.path.basename(model)} at {thr}: {len(hit)} of {len(files)} phrases would trigger")
    for n, top in hit[:20]:
        e = next((e for e in journal if f"{e['id']}.wav" == n), {})
        print(f"  {n}  {top:.3f}  {e.get('heard', '')[:60]}")

    def top_of(p):
        w = wave.open(p)
        a = np.frombuffer(w.readframes(w.getnframes()), np.int16)
        X = windows(embs(a)[0]).astype(np.float32)
        return max((float(np.asarray(s.run(None, {inp: x[None]})[0]).ravel()[0]) for x in X),
                   default=0.0)
    got = {"wake": [], "not": []}
    for n, lab in sorted(labels.items()):
        p = os.path.join(D, "wake-audio", n)
        if lab in got and os.path.exists(p):
            got[lab].append((n, top_of(p)))
    miss = [(n, v) for n, v in got["wake"] if v < thr]
    fals = [(n, v) for n, v in got["not"] if v >= thr]
    print(f"labelled clips: {len(got['wake']) - len(miss)} of {len(got['wake'])} wakes caught,"
          f" {len(fals)} of {len(got['not'])} others would wake it")
    for n, v in (miss + fals)[:20]:
        print(f"  {n}  {v:.3f}  {labels[n]}")
