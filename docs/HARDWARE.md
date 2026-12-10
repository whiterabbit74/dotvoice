# Hardware: Echo Dot 2

[Русская версия](HARDWARE.ru.md)

What the Echo Dot 2 has inside and why dotvoice is built the way it is. The Russian version
also compares it with the Yandex Station Lite, where a ChatGPT WebRTC call was first shown
running on a speaker this small.

## The Echo Dot 2 (`biscuit`)

| | |
|---|---|
| SoC | MediaTek MT8163 [1][2] |
| CPU | 4× Cortex-A53, 1.3 GHz. Usually one core is online (MediaTek hotplug); EchoMuse keeps at least two [3] |
| Linux kernel | 3.18: 64-bit on FireOS 5, 32-bit on FireOS 6 [4] |
| Userspace | 32-bit Android (bionic); emOS: its own init + busybox [4] |
| RAM | 512 MB LPDDR3 [1][2]; about 293 MB free with the EchoMuse server running (RSS 37 MB) [3] |
| Flash | 4 GB eMMC [1][2]; `/data` 1010 MB, 221–374 MB free on EchoMuse's devices [3] |
| Wi-Fi/BT | MediaTek MT6625 [1] |
| Sound | TLV320AIC32x4 DAC, 4× TLV320ADC3101 ADC (8 channels), a hardware loopback for echo cancellation [1][3] |
| Microphone for the assistant | the EchoMuse firmware: mic array, echo cancellation, the stream to the controller |

## Why the build is armv7

- The target is `armv7-unknown-linux-musleabihf`, a static binary. The Echo has two Linux
  kernels (64-bit on FireOS 5, 32-bit on FireOS 6) and a 32-bit binary runs on both. The
  EchoMuse server is built the same way (`armv7a-linux-androideabi22`). An `aarch64` build
  would run only on FireOS 5.
- The release profile uses LTO, one codegen unit and strip (`dotvoice/Cargo.toml`,
  `[profile.release]`). The code stays compatible with Cortex-A7.
- `RUSTFLAGS_ARM='-C target-cpu=cortex-a53'` gives a slightly smaller binary that runs only
  on the A53 (qemu `-cpu cortex-a7` fails with `Illegal instruction`), so it is not the
  default. Whether the MT8163 has the ARMv8 crypto extensions is unknown; the build doesn't
  rely on them.

## What to expect from `dotvoice edge` with a voice call

| Resource | Expected | Basis |
|---|---|---|
| RAM | dotvoice a few MB to tens of MB, plus 37 MB for the EchoMuse server; most of the RAM stays free | measured on the Echo: dotvoice 3–7 MB RSS; qemu: up to 34 MB with radio |
| CPU | 10–25% of one A53 core for a call (Opus, SRTP/DTLS, resampling) on top of 18–20% for the EchoMuse microphone path; on-device wake word about 36% more | EchoMuse's measurements [3][5]; the call is an estimate |
| Cores | EchoMuse keeps 2 cores online; above 80% load hotplug brings up the 3rd and 4th | [3] |
| Flash | 15 MB dotvoice + 0.8 MB shairport-sync + config + `state_dir` under 1 MB | measured |
| Network | MT6625 Wi-Fi 2.4/5 GHz; EchoMuse saw dips down to 11 Mbit/s, plenty for voice | [3] |

The CPU is the same class as other speakers that run a ChatGPT WebRTC call, and the Echo has
more RAM and flash than most. The weak spots are in software: core hotplug, the garbage
collector of the Go-based EchoMuse server next to dotvoice, and EchoMuse's tight 160 ms budget
for the microphone path [3]. dotvoice is Rust without a garbage collector but shares the same
cores. If sound stutters, look at `top` during a call and at `underrun` in the EchoMuse log.

## Sources

1. EDN Asia, Echo Dot 2 teardown: https://www.ednasia.com/?p=8119
2. TechInsights, Echo Dot 2: https://www.techinsights.com/ja/node/28352
3. EchoMuse `JOURNAL.md`: "the Dot has four cores", the `[mem]` lines (rss 37MB / 293MB
   free), `/data 1010 648 346`; `device/cmd/server.go` (`num_base_perf_serv`); `SETUP.md`
   (MT8163 + TLV320AIC32x4). https://github.com/wilbowes/EchoMuse
4. EchoMuse `emos/README.md`: FireOS 5 (64-bit) and FireOS 6 (32-bit) kernels, `init` and
   `init32`.
5. EchoMuse `device/internal/wakeword/ort/ort.go` (36.2% of one core for the on-device wake
   word).
