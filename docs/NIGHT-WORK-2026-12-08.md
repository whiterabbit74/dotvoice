# Night work 2026-12-08 (no audio tests; user asleep)

Order: 1) review recent commits, fix bugs; 2) plan-echo-noise.md; 3) AUDIT-ON-DEVICE.md;
4) separate Music page (Spotify search, play track, history), radio stays radio;
5) deploy after each step (tools/build-arm.sh in docker, scp -O to echo); 6) UX/UI polish passes.

## Progress
- Added by user: radio favorites
- step1: fixed stale test (111cbd2). clippy: only style warnings.
- echo plan: stages 1,3-6 done already. Left: raw-frame capture button (stage 2), realtime engines ignore Command::Speaker (S4-02), night window after question.
- audit P0 checklist: resample u64 (done), libpulse.c (no build script -> NOT DONE), gemini key in URL S5-01/S4-03, SSRF S3-03/S6-01, check_voice spin S5-02, logout S8-01, clock 2010 S7-01.
- P1: S3-01 (check), S3-02 SSE utf8, S7-02 intents.
- deploy1 done 09:54Z (commit after 4d9e956). NOTE: restart stopped user's sea-noise sleep sound (started 09:17Z, sleep 45min set 09:41Z). Deploy script now refuses restart while media plays.
- music page + radio favorites + fsync: 6bd0288, ea388d3, fdafe7e. Deploy 2 build ready 10:28Z, restart skipped: sea noise playing (sleep timer till ~11:18Z).
- echo in realtime engines (MicGate, −20 dB under 3× echo): f801e30.
- audit: /api/* no-store+nosniff 4e4802b; memory forget ≥3 chars, save only on change, notes-not-instructions; timers cancel_all no-op save 03a17cf.
- deploy 3 (deploy-wait.sh): builds, waits for media idle, then restarts.
