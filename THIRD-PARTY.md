# Third-party software

dotvoice itself is MIT-licensed (`LICENSE`). The release binaries also contain
other people's code, listed here with their licenses.

## dotvoice (`dotvoice-armv7`)

Rust crates from `dotvoice/Cargo.lock`, linked statically. Most are
MIT OR Apache-2.0; the others:

| Crates | License |
|---|---|
| symphonia (MP3, AAC, Vorbis decoding for radio) | MPL-2.0, unmodified; source on crates.io |
| ICU4X crates (icu_*, zerovec, yoke, tinystr, …) | Unicode-3.0 |
| webpki-root-certs, webpki-roots (Mozilla CA list) | CDLA-Permissive-2.0 |
| ring, rustls-webpki, untrusted, audiopus | ISC |
| aws-lc-rs, aws-lc-sys | ISC, Apache-2.0, MIT, BSD-3-Clause (OpenSSL-derived parts) |
| ryu | Apache-2.0 OR BSL-1.0 |

Each crate's license text is in its source package on crates.io. List them all:
`cargo metadata --format-version 1 | jq -r '.packages[] | "\(.name) \(.version) \(.license)"'`.

Opus (libopus, BSD-3-Clause, Xiph.Org Foundation and contributors) is built from the
source shipped in `audiopus_sys`.

## dropbear (`dropbear-armv7`)

Dropbear SSH 2026.94 by Matt Johnston, MIT-style license (file `LICENSE` in the
source). Built by `tools/build-dropbear-arm.sh` from the release tarball.

## shairport-sync (`shairport-sync-armv7`)

Built by `tools/build-airplay-arm.sh` from pinned sources:

| Component | License |
|---|---|
| Shairport Sync 4.3.7 (Mike Brady, James Laird) | MIT-style (`COPYING`), with alac.c (BSD), tinysvcmdns (BSD-3-Clause), tinyhttp (MIT) |
| Mbed TLS 3.6.8 | Apache-2.0 |
| popt 1.19 | MIT |
| libconfig 1.7.3 | LGPL-2.1-or-later |

libconfig is linked statically. Its source and the script that builds and links it
are public (`tools/build-airplay-arm.sh`), so you can rebuild shairport-sync with a
modified libconfig: `tools/build-release.sh all`.

## Not included

- emOS and the EchoMuse firmware (https://github.com/wilbowes/EchoMuse) are installed
  on the Echo by the EchoMuse controller, not by this project.
- Wake word models (openWakeWord, CC BY-NC-SA 4.0 for the stock models) are
  downloaded to the Echo by EchoMuse.

## Station logos

`dotvoice/web/logos/` holds logos of radio stations from the built-in list. They are
trademarks of their owners and are used only to show which station is which.

## Check phrase

`dotvoice/data/check-phrase.wav` ("Hi, this is a connection check.") was generated with
ElevenLabs text-to-speech (premade voice "Sarah", paid plan) for this project. The
voice check on the speaker's page sends it to the engine as if it came from the
microphone.
